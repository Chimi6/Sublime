#!/usr/bin/env python3
"""Generates tests/fixtures/orientation/: one small image per Exif
orientation (1 to 8) in each format whose reader turns or keeps it, so
tests/orientation.rs can check what a conversion, a resize and the probe
make of each. Standard library only; no image tool is needed.

Every image is the same 48 by 32 picture as stored: six 16-pixel blocks,
three across and two down, each a corner of the RGB cube, so a turned or
mirrored copy shows where each block went even after JPEG or a resize:

    red     green   blue
    yellow  cyan    magenta

Written (N from 1 to 8):

- orientation-N.png: an eXIf chunk saying N before the image data.
- orientation-6-after-idat.png: eXIf saying 6 after the image data,
  where browsers do not read it.
- orientation-N.webp: lossless (VP8L) in the extended form, with an EXIF
  chunk saying N (which browsers do not apply).
- orientation-N.tif: uncompressed RGB with the Orientation tag N.

    python3 scripts/gen-orientation-fixtures.py
"""
import os
import struct
import zlib

WIDTH = 48
HEIGHT = 32
BLOCK = 16
COLORS = [
    [(255, 0, 0), (0, 255, 0), (0, 0, 255)],
    [(255, 255, 0), (0, 255, 255), (255, 0, 255)],
]


def pixel(x, y):
    return COLORS[y // BLOCK][x // BLOCK]


def exif(orientation):
    """A big-endian TIFF structure whose one entry is the orientation."""
    return (b"MM\0*" + struct.pack(">I", 8) + struct.pack(">H", 1)
            + struct.pack(">HHIHH", 274, 3, 1, orientation, 0)
            + struct.pack(">I", 0))


def png_chunk(kind, data):
    crc = zlib.crc32(kind + data) & 0xFFFFFFFF
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", crc)


def png(orientation, after_idat=False):
    header = struct.pack(">IIBBBBB", WIDTH, HEIGHT, 8, 2, 0, 0, 0)
    raw = bytearray()
    for y in range(HEIGHT):
        raw.append(0)
        for x in range(WIDTH):
            raw.extend(pixel(x, y))
    data = png_chunk(b"IDAT", zlib.compress(bytes(raw), 9))
    tag = png_chunk(b"eXIf", exif(orientation))
    body = data + tag if after_idat else tag + data
    return (b"\x89PNG\r\n\x1a\n" + png_chunk(b"IHDR", header) + body
            + png_chunk(b"IEND", b""))


class Bits:
    """VP8L's bit writer: least significant bit first."""

    def __init__(self):
        self.value = 0
        self.count = 0

    def put(self, value, bits):
        self.value |= value << self.count
        self.count += bits

    def bytes(self):
        return self.value.to_bytes((self.count + 7) // 8, "little")


def simple_code(bits, symbols):
    """A simple prefix code of one or two 8-bit symbols."""
    bits.put(1, 1)
    bits.put(len(symbols) - 1, 1)
    bits.put(1, 1)
    for symbol in symbols:
        bits.put(symbol, 8)


def vp8l():
    """The picture as VP8L: no transforms and no colour cache; every
    channel takes 0 or 255 only, so each is a one-bit code (alpha, always
    255, and distance, never used, take no bits)."""
    bits = Bits()
    bits.put(0x2F, 8)
    bits.put(WIDTH - 1, 14)
    bits.put(HEIGHT - 1, 14)
    bits.put(0, 1)
    bits.put(0, 3)
    bits.put(0, 1)  # no transform
    bits.put(0, 1)  # no colour cache
    bits.put(0, 1)  # no meta prefix codes
    simple_code(bits, [0, 255])  # green
    simple_code(bits, [0, 255])  # red
    simple_code(bits, [0, 255])  # blue
    simple_code(bits, [255])  # alpha
    simple_code(bits, [0])  # distance
    for y in range(HEIGHT):
        for x in range(WIDTH):
            red, green, blue = pixel(x, y)
            bits.put(green >> 7, 1)
            bits.put(red >> 7, 1)
            bits.put(blue >> 7, 1)
    return bits.bytes()


def riff_chunk(kind, data):
    padding = b"\0" if len(data) % 2 else b""
    return kind + struct.pack("<I", len(data)) + data + padding


def webp(orientation):
    exif_flag = 0x08
    canvas = (WIDTH - 1).to_bytes(3, "little") + (HEIGHT - 1).to_bytes(3, "little")
    vp8x = bytes([exif_flag, 0, 0, 0]) + canvas
    body = (b"WEBP" + riff_chunk(b"VP8X", vp8x) + riff_chunk(b"VP8L", vp8l())
            + riff_chunk(b"EXIF", exif(orientation)))
    return b"RIFF" + struct.pack("<I", len(body)) + body


def tiff(orientation):
    pixels = bytearray()
    for y in range(HEIGHT):
        for x in range(WIDTH):
            pixels.extend(pixel(x, y))
    entries = [
        (256, 3, 1, WIDTH),
        (257, 3, 1, HEIGHT),
        (258, 3, 1, 8),  # one count for three samples, as many writers do
        (259, 3, 1, 1),
        (262, 3, 1, 2),
        (273, 4, 1, 0),  # the strip's offset, filled in below
        (274, 3, 1, orientation),
        (277, 3, 1, 3),
        (278, 3, 1, HEIGHT),
        (279, 4, 1, len(pixels)),
    ]
    directory_size = 2 + 12 * len(entries) + 4
    strip = 8 + directory_size
    out = bytearray(b"II*\0" + struct.pack("<I", 8))
    out += struct.pack("<H", len(entries))
    for tag, kind, count, value in entries:
        if tag == 273:
            value = strip
        if kind == 3:
            out += struct.pack("<HHIHH", tag, kind, count, value, 0)
        else:
            out += struct.pack("<HHII", tag, kind, count, value)
    out += struct.pack("<I", 0)
    out += pixels
    return bytes(out)


def main():
    root = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
    folder = os.path.join(root, "tests", "fixtures", "orientation")
    os.makedirs(folder, exist_ok=True)

    def write(name, data):
        with open(os.path.join(folder, name), "wb") as file:
            file.write(data)

    for orientation in range(1, 9):
        write(f"orientation-{orientation}.png", png(orientation))
        write(f"orientation-{orientation}.webp", webp(orientation))
        write(f"orientation-{orientation}.tif", tiff(orientation))
    write("orientation-6-after-idat.png", png(6, after_idat=True))


if __name__ == "__main__":
    main()
