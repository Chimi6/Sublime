#!/usr/bin/env python3
"""Writes tests/fixtures/animation/: small GIFs, APNGs and WebPs made here
byte by byte, one for each disposal and blend mode and for the oddities in
DOCS/formats/gif.md, and beside each an `.expected` file: its size, how often
it plays, and a line a frame with its delay in milliseconds and the CRC-32
of its composed RGBA pixels (transparent ones as zeros).

The frames are composed by Pillow and by ffmpeg, never by Sublime, and the two
must agree to the bit, but for the files ONLY lists, where one of them is known
to be wrong and the other was held against Chrome's ImageDecoder by hand.
ffmpeg reads no animated WebP: Pillow (libwebp) alone says what those are.

    python3 scripts/gen-animation-fixtures.py
"""
import io
import os
import struct
import subprocess
import tempfile
import zlib

import numpy
from PIL import Image, ImageSequence

OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "tests", "fixtures", "animation")
W, H = 20, 16

# ---- GIF ----


def lzw(indexes, size, end=True):
    """A plain encoder: a clear code, codes growing to 12 bits, clear when full."""
    clear = 1 << size
    bits, count, out = 0, 0, bytearray()

    def put(code, width):
        nonlocal bits, count
        bits |= code << count
        count += width
        while count >= 8:
            out.append(bits & 255)
            bits >>= 8
            count -= 8

    table, following, width = {}, clear + 2, size + 1
    put(clear, width)
    prefix = None
    for index in indexes:
        if prefix is None:
            prefix = index
            continue
        if (prefix, index) in table:
            prefix = table[prefix, index]
            continue
        put(prefix, width)
        table[prefix, index] = following
        if following == 1 << width and width < 12:
            width += 1
        following += 1
        prefix = index
        if following == 4096:
            put(prefix, width)
            put(clear, width)
            table, following, width, prefix = {}, clear + 2, size + 1, None
    if prefix is not None:
        put(prefix, width)
        if following == 1 << width and width < 12:
            width += 1
    if end:
        put(clear + 1, width)
    if count:
        out.append(bits & 255)
    blocks = b"".join(bytes([len(out[at:at + 255])]) + bytes(out[at:at + 255]) for at in range(0, len(out), 255))
    return bytes([size]) + blocks + b"\0"


def interlace(rows):
    height = len(rows)
    order = [y for start, step in ((0, 8), (4, 8), (2, 4), (1, 2)) for y in range(start, height, step)]
    return [rows[y] for y in order]


COLORS = [(0, 0, 0), (230, 40, 40), (40, 200, 60), (50, 80, 220), (240, 220, 60), (255, 255, 255), (120, 120, 120), (20, 160, 170)]


def palette(colors):
    return b"".join(bytes(color) for color in colors)


def gif_frame(x, y, width, height, pixel, delay=10, disposal=0, transparent=None, local=None, laced=False, cut=None):
    rows = [[pixel(column, row) for column in range(width)] for row in range(height)]
    if laced:
        rows = interlace(rows)
    indexes = [index for row in rows for index in row]
    if cut:
        indexes = indexes[:cut]
    flags = (disposal << 2) | (transparent is not None)
    out = b"\x21\xf9\x04" + struct.pack("<BHB", flags, delay, transparent or 0) + b"\0"
    packed = (0x82 if local else 0) | (0x40 if laced else 0)
    out += b"\x2c" + struct.pack("<HHHHB", x, y, width, height, packed)
    if local:
        out += palette(local)
    return out + lzw(indexes, 3)


def gif(frames, loop=0, width=W, height=H, extra=b"", trailer=b"\x3b", shared=True):
    out = b"GIF89a" + struct.pack("<HHBBB", width, height, 0xF2 if shared else 0x70, 0, 0)
    out += palette(COLORS) if shared else b""
    if loop is not None:
        out += b"\x21\xff\x0bNETSCAPE2.0\x03\x01" + struct.pack("<H", loop) + b"\0"
    return out + extra + b"".join(frames) + trailer


def checks(x, y):
    return 1 + (x // 3 + y // 3) % 3


def blob(color, hole=7):
    """A square with its corners and its middle left out."""
    def pixel(x, y):
        corner = (x in (0, 7)) and (y in (0, 7))
        middle = 3 <= x <= 4 and 3 <= y <= 4
        return hole if corner or middle else color
    return pixel


def moving(disposal):
    """A picture and a blob that crosses it, each disposed of as told."""
    frames = [gif_frame(0, 0, W, H, checks, 7, 1)]
    for step in range(5):
        frames.append(gif_frame(step * 3, step * 2, 8, 8, blob(4 + step % 3), 5 + step, disposal, 7))
    return frames


OTHER = [(10 * index, 255 - 30 * index, 90) for index in range(8)]

GIFS = {
    "keep": gif(moving(1)),
    "unspecified": gif(moving(0)),
    "background": gif(moving(2), loop=3),
    "previous": gif(moving(3), loop=None),
    "mixed": gif([gif_frame(2, 1, 16, 14, checks, 3, 2, 1)] + [
        gif_frame(step, 8 - step, 8, 8, blob(step + 1), 4, 1 + step % 3, 7) for step in range(7)
    ]),
    "previous-first": gif([gif_frame(3, 3, 10, 9, checks, 9, 3, 2), gif_frame(0, 0, 8, 8, blob(4), 9, 1, 7)]),
    "interlaced": gif([gif_frame(0, 0, W, H, lambda x, y: (x + y) % 7, laced=True),
                       gif_frame(5, 2, 9, 13, lambda x, y: y % 8, laced=True, transparent=3),
                       gif_frame(1, 1, 3, 3, lambda x, y: x + y, laced=True)]),
    "local-palettes": gif([gif_frame(0, 0, W, H, checks, local=OTHER), gif_frame(4, 4, 8, 8, blob(4), transparent=7),
                           gif_frame(8, 2, 8, 8, blob(2), transparent=7, local=OTHER[::-1])]),
    "delays": gif([gif_frame(0, 0, W, H, checks, 0), gif_frame(0, 0, 2, 2, checks, 1), gif_frame(2, 2, 2, 2, checks, 2),
                   gif_frame(4, 4, 2, 2, checks, 65535)]),
    "edge": gif([gif_frame(0, 0, W, H, checks), gif_frame(15, 11, 8, 8, blob(4), 10, 2, 7), gif_frame(0, 0, 8, 8, blob(5), 10, 1, 7)]),
    "wider-first": gif([gif_frame(0, 0, W + 2, H + 3, checks), gif_frame(0, 0, 8, 8, blob(5), 10, 1, 7)]),
    "notes": gif([gif_frame(0, 0, W, H, checks)], extra=b"\x21\xfe\x05hello\0" + b"\x21\xff\x0bSUBLIMETEST\x03abc\0"),
    "no-trailer": gif([gif_frame(0, 0, W, H, checks), gif_frame(5, 5, 8, 8, blob(5), 10, 1, 7)], trailer=b""),
    "short-data": gif([gif_frame(0, 0, W, H, checks), gif_frame(0, 0, W, H, lambda x, y: 5, cut=120), gif_frame(5, 5, 8, 8, blob(3), 10, 1, 7)]),
}

# ---- APNG ----


def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))


def lay(rows, bits):
    """Rows of raw bytes with a filter byte each, one filter after another."""
    out = bytearray()
    unit = max(1, bits // 8)
    above = None
    for number, row in enumerate(rows):
        kind = number % 3 if above else 0
        out.append(kind)
        for at, byte in enumerate(row):
            left = row[at - unit] if at >= unit else 0
            out.append((byte - (0, left, above[at] if above else 0)[kind]) & 255)
        above = row
    return zlib.compress(bytes(out), 9)


PASSES = ((0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2))


def png_data(width, height, pixel, laced, bits):
    if not laced:
        return lay([b"".join(pixel(x, y) for x in range(width)) for y in range(height)], bits)
    raw = bytearray()
    for left, top, across, down in PASSES:
        for y in range(top, height, down):
            row = b"".join(pixel(x, y) for x in range(left, width, across))
            if row:
                raw += b"\0" + row
    return zlib.compress(bytes(raw), 9)


def apng(frames, color=6, depth=8, plays=0, hidden=None, laced=False, before=b"", count=None):
    """`frames`: (x, y, width, height, pixel, (numerator, denominator), dispose, blend)."""
    bits = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}[color] * depth
    out = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", W, H, depth, color, 0, 0, laced))
    out += chunk(b"acTL", struct.pack(">II", count or len(frames), plays)) + before
    number = 0
    if hidden:
        out += chunk(b"IDAT", png_data(W, H, hidden, laced, bits))
    for index, (x, y, width, height, pixel, (top, bottom), dispose, blend) in enumerate(frames):
        out += chunk(b"fcTL", struct.pack(">IIIIIHHBB", number, width, height, x, y, top, bottom, dispose, blend))
        number += 1
        data = png_data(width, height, pixel, laced, bits)
        if index == 0 and not hidden:
            out += chunk(b"IDAT", data)
            continue
        # In two chunks, as a writer may.
        for part in (data[:len(data) // 2], data[len(data) // 2:]):
            out += chunk(b"fdAT", struct.pack(">I", number) + part)
            number += 1
    return out + chunk(b"IEND", b"")


def solid(x, y):
    return bytes((x * 12, y * 15, 90 + (x + y) % 2 * 60, 255))


def ring(red, green, blue):
    def pixel(x, y):
        return bytes((red, green, blue, 255)) if (x - 4) ** 2 + (y - 4) ** 2 in range(4, 17) else bytes(4)
    return pixel


def glass(red, green, blue):
    return lambda x, y: bytes((red, green, blue, x * 28 + y * 3))


def crossing(dispose, blend, make=ring):
    frames = [(0, 0, W, H, solid, (7, 100), 0, 0)]
    for step in range(5):
        frames.append((step * 3, step * 2, 8, 8, make(250 - step * 40, 30, step * 50), (1, 10 + step), dispose, blend))
    return frames


def gray16(x, y):
    return struct.pack(">HH", (x * 3000 + y * 17) & 0xFFFF, 0xFFFF if (x + y) % 3 else 0)


APNGS = {f"dispose{dispose}-blend{blend}": apng(crossing(dispose, blend)) for dispose in range(3) for blend in range(2)}
APNGS |= {f"glass-dispose{dispose}": apng(crossing(dispose, 1, glass)) for dispose in range(3)}
APNGS |= {
    "hidden-default": apng(crossing(0, 1), hidden=lambda x, y: bytes((255, 0, 255, 255)), plays=4),
    "previous-first": apng([(0, 0, W, H, ring(9, 200, 9), (0, 0), 2, 0), (4, 4, 8, 8, ring(200, 9, 9), (3, 0), 1, 1), (0, 0, 8, 8, ring(1, 2, 200), (1, 30), 0, 1)]),
    "interlaced": apng([(0, 0, W, H, solid, (1, 25), 0, 0), (3, 5, 9, 7, glass(200, 10, 90), (1, 25), 1, 0), (0, 0, 1, 1, ring(1, 1, 1), (1, 25), 0, 1)], laced=True),
    "palette": apng([(0, 0, W, H, lambda x, y: bytes([checks(x, y)]), (1, 5), 0, 0), (4, 4, 8, 8, lambda x, y: bytes([blob(4)(x, y)]), (1, 5), 1, 1), (6, 1, 8, 8, lambda x, y: bytes([blob(2)(x, y)]), (1, 5), 0, 1)],
                    color=3, before=chunk(b"PLTE", palette(COLORS)) + chunk(b"tRNS", b"\xff" * 7 + b"\0")),
    "gray16": apng([(0, 0, W, H, gray16, (1, 5), 0, 0), (2, 2, 10, 10, gray16, (1, 5), 0, 1)], color=4, depth=16),
}

# ---- WebP ----


def webp(frames, plays=0):
    """`frames`: (x, y, width, height, pixel, ms, clears, blends)."""
    def riff(kind, data):
        return kind + struct.pack("<I", len(data)) + data + b"\0" * (len(data) % 2)

    def three(value):
        return struct.pack("<I", value)[:3]
    out = riff(b"VP8X", b"\x12\0\0\0" + three(W - 1) + three(H - 1)) + riff(b"ANIM", struct.pack("<IH", 0, plays))
    for number, (x, y, width, height, pixel, delay, clears, blends) in enumerate(frames):
        image = Image.frombytes("RGBA", (width, height), b"".join(pixel(column, row) for row in range(height) for column in range(width)))
        held = io.BytesIO()
        # Every other frame is lossy with an alpha chunk of its own.
        image.save(held, "WEBP", lossless=number % 2 == 0, quality=80, exact=True)
        data = held.getvalue()[12:]
        if data[:4] == b"VP8X":
            data = data[18:]
        head = three(x // 2) + three(y // 2) + three(width - 1) + three(height - 1) + three(delay)
        out += riff(b"ANMF", head + bytes([(not blends) * 2 + clears]) + data)
    return b"RIFF" + struct.pack("<I", len(out) + 4) + b"WEBP" + out


def crossing_webp(clears, blends, make):
    frames = [(0, 0, W, H, solid, 70, False, True)]
    return frames + [(step * 2, step * 2, 8, 8, make(250 - step * 40, 30, step * 50), 100 + step, clears, blends) for step in range(5)]


WEBPS = {f"clears{clears:d}-blends{blends:d}": webp(crossing_webp(clears, blends, glass), 2) for clears in (False, True) for blends in (False, True)}

# ---- Expected ----

# Read by Pillow alone or by ffmpeg alone, and why.
ONLY = {
    "apng/gray16": "pillow", # ffmpeg stops at its second frame.
    "apng/palette": "ffmpeg", # Pillow loses the palette's transparency at the third frame.
    "gif/background": "ffmpeg", # Pillow fills with the background colour, browsers with nothing.
    "gif/edge": "ffmpeg", # Pillow does not dispose of a frame cut by the edge as browsers do.
    "gif/wider-first": "pillow", # ffmpeg keeps the screen's size.
    "gif/short-data": "ffmpeg", # Pillow refuses it.
    "apng/interlaced": "ffmpeg", # Pillow fails on it.
    "apng/hidden-default": "ffmpeg", # Pillow counts the still image as a frame.
    "apng/glass-dispose0": "ffmpeg", # Pillow pastes these with a mask, which is not the specification's blend.
    "apng/glass-dispose1": "ffmpeg",
    "apng/glass-dispose2": "ffmpeg",
}


def by_pillow(path):
    image = Image.open(path)
    return numpy.stack([numpy.array(frame.convert("RGBA")) for frame in ImageSequence.Iterator(image)])


def by_ffmpeg(path, width, height):
    flags = ["-ignore_loop", "1"] if path.endswith(".gif") else []
    made = subprocess.run(["ffmpeg", "-v", "error", "-nostdin", *flags, "-i", path, "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", "rgba", "-"], capture_output=True).stdout
    return numpy.frombuffer(made, numpy.uint8).reshape(-1, height, width, 4)


def timing(data):
    """How often the file plays and each frame's delay, from its own bytes."""
    if data[:3] == b"GIF":
        at = data.find(b"NETSCAPE2.0")
        loop = struct.unpack("<H", data[at + 13:at + 15])[0] if at > 0 else None
        plays = 1 if loop is None else loop and loop + 1
        delays, at = [], data.find(b"\x21\xf9\x04")
        while at > 0:
            delays.append(struct.unpack("<H", data[at + 4:at + 6])[0] * 10)
            at = data.find(b"\x21\xf9\x04", at + 8)
        return plays, delays
    plays, delays, at, is_png = 1, [], 8 if data[:4] != b"RIFF" else 12, data[:4] != b"RIFF"
    while at < len(data):
        if is_png:
            length, kind = struct.unpack(">I4s", data[at:at + 8])
        else:
            kind, length = struct.unpack("<4sI", data[at:at + 8])
        held = data[at + 8:at + 8 + length]
        if kind == b"acTL":
            plays = struct.unpack(">I", held[4:])[0]
        elif kind == b"fcTL":
            top, bottom = struct.unpack(">HH", held[20:24])
            delays.append(top * 1000 / (bottom or 100))
        elif kind == b"ANIM":
            plays = struct.unpack("<H", held[4:6])[0]
        elif kind == b"ANMF":
            delays.append(struct.unpack("<I", held[12:15] + b"\0")[0])
        at += length + (12 if is_png else 8 + length % 2)
    return plays, delays


def clean(frames):
    frames = frames.copy()
    frames[frames[..., 3] == 0] = 0
    return frames


def main():
    os.makedirs(OUT, exist_ok=True)
    for extension, files in (("gif", GIFS), ("apng", APNGS), ("webp", WEBPS)):
        for name, data in files.items():
            path = os.path.join(OUT, f"{name}.{extension}")
            with open(path, "wb") as file:
                file.write(data)
            only = ONLY.get(f"{extension}/{name}")
            composed = {}
            if only != "ffmpeg":
                composed["pillow"] = clean(by_pillow(path))
            if only != "pillow" and extension != "webp":
                composed["ffmpeg"] = clean(by_ffmpeg(path, W, H))
            views = list(composed.values())
            if len(views) == 2 and not numpy.array_equal(*views):
                raise SystemExit(f"{name}.{extension}: Pillow and ffmpeg do not agree")
            plays, delays = timing(data)
            count, height, width, _ = views[0].shape
            assert len(delays) == count, (name, delays, count)
            with open(f"{path}.expected", "w", encoding="ascii") as file:
                file.write(f"{width} {height} {plays}\n")
                for delay, frame in zip(delays, views[0]):
                    file.write(f"{delay:.3f} {zlib.crc32(frame.tobytes()):08x}\n")
            print(f"{name}.{extension}: {len(data)} bytes, {count} frames, by {' and '.join(composed)}")


if __name__ == "__main__":
    main()
