#!/usr/bin/env python3
"""Makes the hostile audio inputs in tests/fixtures/hostile (the `audio-*`
files) and prints the lines for its cases.txt. Each is a few hundred bytes
that declare far more than they hold, or what no file may hold; every one
must end in a clean refusal or a valid output, in the binary and in the
WebAssembly module. Run from the repository root after
scripts/gen-audio-fixtures.sh (two cases are made from its fixtures)."""
import struct
from pathlib import Path

out = Path("tests/fixtures/hostile")
cases = []


def case(name, data, target, expect):
    (out / name).write_bytes(data)
    cases.append(f"{name} {target} {expect}")


def chunk(identifier, body, size=None):
    size = len(body) if size is None else size
    return identifier + struct.pack("<I", size) + body + (b"\0" if len(body) & 1 else b"")


def wav(chunks, magic=b"RIFF", size=None):
    body = b"WAVE" + b"".join(chunks)
    return magic + struct.pack("<I", len(body) if size is None else size) + body


def fmt(tag=1, channels=2, rate=44100, bits=16):
    align = channels * ((bits + 7) // 8)
    return chunk(b"fmt ", struct.pack("<HHIIHH", tag, channels, rate, (rate * align) & 0xFFFFFFFF, align & 0xFFFF, bits))


samples = bytes(range(64))

# WAV: shapes no stream has, and sizes the file does not back.
case("audio-wav-no-channels.wav", wav([fmt(channels=0), chunk(b"data", samples)]), "flac", "error")
case("audio-wav-no-rate.wav", wav([fmt(rate=0), chunk(b"data", samples)]), "aiff", "error")
case("audio-wav-65535-channels.wav", wav([fmt(channels=65535), chunk(b"data", samples)]), "flac", "error")
case("audio-wav-255-channels.wav", wav([fmt(tag=3, channels=255, bits=64), chunk(b"data", bytes(255 * 8))]), "flac", "error")
case("audio-wav-data-4gib.wav", wav([fmt(), chunk(b"data", samples, size=0xFFFFFFF0)]), "aiff", "ok")
case("audio-wav-list-2gib.wav", wav([fmt(), chunk(b"LIST", b"INFO", size=0x7FFFFFFF)]), "flac", "error")
case("audio-wav-id3-lies.wav", wav([fmt(), chunk(b"id3 ", b"ID3\x04\x00\x00\x7f\x7f\x7f\x7fTIT2\x7f\x7f\x7f\x7f\x00\x00"), chunk(b"data", samples)]), "flac", "ok")
ds64 = chunk(b"ds64", struct.pack("<QQQI", 1 << 62, 1 << 62, 1 << 60, 0))
case("audio-wav-rf64-exabytes.wav", wav([ds64, fmt(), chunk(b"data", samples, size=0xFFFFFFFF)], magic=b"RF64", size=0xFFFFFFFF), "aiff", "ok")
case("audio-wav-compressed.wav", wav([fmt(tag=2), chunk(b"data", samples)]), "flac", "error")
case("audio-wav-two-formats.wav", wav([fmt(), fmt(), chunk(b"data", samples)]), "flac", "error")
case("audio-wav-no-data.wav", wav([fmt()]), "flac", "error")

# AIFF.
def aiff(chunks, kind=b"AIFF"):
    body = kind + b"".join(chunks)
    return b"FORM" + struct.pack(">I", len(body)) + body


def big(identifier, body, size=None):
    size = len(body) if size is None else size
    return identifier + struct.pack(">I", size) + body + (b"\0" if len(body) & 1 else b"")


RATE = bytes([0x40, 0x0E, 0xAC, 0x44, 0, 0, 0, 0, 0, 0])


def comm(channels=2, frames=16, bits=16, rate=RATE):
    return big(b"COMM", struct.pack(">hIh", channels, frames, bits) + rate)


sound = big(b"SSND", bytes(8) + samples)
case("audio-aiff-frames-lie.aiff", aiff([comm(frames=0xFFFFFFFF), sound]), "wav", "ok")
case("audio-aiff-no-channels.aiff", aiff([comm(channels=0), sound]), "flac", "error")
case("audio-aiff-rate-infinite.aiff", aiff([comm(rate=bytes([0x7F, 0xFF, 0x80, 0, 0, 0, 0, 0, 0, 0])), sound]), "wav", "error")
case("audio-aiff-rate-zero.aiff", aiff([comm(rate=bytes(10)), sound]), "wav", "error")
case("audio-aiff-bits-999.aiff", aiff([comm(bits=999), sound]), "wav", "error")
case("audio-aiff-sound-offset-lies.aiff", aiff([comm(), big(b"SSND", struct.pack(">II", 0xFFFFFF00, 0) + samples)]), "flac", "ok")
case("audio-aiff-id3-4gib.aiff", aiff([comm(), big(b"ID3 ", b"ID3", size=0xFFFFFFF0), sound]), "flac", "error")

# FLAC.
def crc8(data):
    crc = 0
    for byte in data:
        crc ^= byte
        for _ in range(8):
            crc = ((crc << 1) ^ 0x07) & 0xFF if crc & 0x80 else (crc << 1) & 0xFF
    return crc


def streaminfo(channels=2, bits=16, rate=44100, total=0, block=4096):
    packed = (rate << 44) | ((channels - 1) << 41) | ((bits - 1) << 36) | total
    return struct.pack(">HH", block, block) + bytes(6) + struct.pack(">Q", packed) + bytes(16)


def block(kind, body, last=False, size=None):
    size = len(body) if size is None else size
    return bytes([kind | (0x80 if last else 0)]) + struct.pack(">I", size)[1:] + body


def frame_header(size_code=7, assignment=7, bits_code=7, size=65535):
    head = bytes([0xFF, 0xF8, (size_code << 4) | 9, (assignment << 4) | (bits_code << 1), 0])
    if size_code == 7:
        head += struct.pack(">H", size - 1)
    return head + bytes([crc8(head)])


flac = b"fLaC"
info_last = block(0, streaminfo(), last=True)
case("audio-flac-frame-never-comes.flac", flac + block(0, streaminfo(channels=8, bits=32), last=True) + frame_header() + bytes(40), "wav", "error")
case("audio-flac-megabyte-of-zeros.flac", flac + info_last + frame_header(size_code=12, assignment=1, bits_code=4) + bytes(1 << 20), "wav", "error")
case("audio-flac-block-16mib.flac", flac + block(0, streaminfo()) + block(4, b"", last=True, size=0xFFFFFF), "wav", "error")
case("audio-flac-picture-lies.flac", flac + block(0, streaminfo()) + block(6, struct.pack(">II", 3, 0xFFFFFFFF) + b"image/png", last=True), "wav", "ok")
comments = struct.pack("<I", 3) + b"abc" + struct.pack("<I", 0xFFFFFFFF) + struct.pack("<I", 7) + b"TITLE=x"
level5 = Path("tests/fixtures/flac/level5.flac").read_bytes()
audio_start = 4 + 4 + 34
# The fixture's own blocks after the description are replaced by a tag
# block that declares four thousand million tags.
at = 4
while True:
    last = level5[at] & 0x80
    at += 4 + int.from_bytes(level5[at + 1:at + 4], "big")
    if last:
        break
frames = level5[at:]
description = level5[4:audio_start]
case("audio-flac-4e9-tags.flac", flac + bytes([description[0] & 0x7F]) + description[1:] + block(4, comments, last=True) + frames, "wav", "ok")
damaged = bytearray(level5)
damaged[at + 200] ^= 0x10
case("audio-flac-frame-damaged.flac", bytes(damaged), "wav", "error")
unsigned = bytearray(level5)
unsigned[4 + 4 + 18] ^= 0xFF
case("audio-flac-signature-wrong.flac", bytes(unsigned), "wav", "ok")
case("audio-flac-no-description.flac", flac + block(4, comments, last=True) + frames, "wav", "error")
case("audio-flac-three-bits.flac", flac + block(0, streaminfo(bits=3), last=True) + frames, "wav", "error")
case("audio-flac-reserved-subframe.flac", flac + info_last + frame_header(size_code=12, assignment=1, bits_code=4) + bytes([0x04]) + bytes(64), "wav", "error")

# MP3 (the fixtures are scripts/gen-mp3-fixtures.sh's).
mp3 = Path("tests/fixtures/mp3/lame/cbr-128-44-joint.mp3").read_bytes()
frame_bytes = 417
# Whole frames from the first header on; each is 417 or 418 bytes.
starts = [at for at in range(len(mp3) - 4) if mp3[at:at + 2] == b"\xff\xfb" and mp3[at + 2] & 0xF0 == 0x90]
case("audio-mp3-no-frames.mp3", b"ID3\x03\0\0\0\0\0\0" + bytes(range(1, 255)) * 8, "wav", "error")
case("audio-mp3-id3-256mib.mp3", b"ID3\x04\0\0\x7f\x7f\x7f\x7f" + mp3[:2000], "wav", "error")
lying = bytearray(mp3)
for at in starts[1:]:
    lying[at + 4:at + 36] = b"\xff" * 32
case("audio-mp3-side-info-lies.mp3", bytes(lying), "wav", "ok")
case("audio-mp3-starts-mid-stream.mp3", mp3[starts[4]:], "wav", "ok")
case("audio-mp3-cut-short.mp3", mp3[:starts[6] + 100], "wav", "ok")
case("audio-mp3-layer-two.mp3", (b"\xff\xfd\x90\x00" + bytes(413)) * 4, "wav", "error")
case("audio-mp3-free-format-alone.mp3", b"\xff\xfb\x00\x64" + bytes(300), "wav", "error")
described = bytearray(mp3[:starts[3]])
info = described.find(b"Info")
described[info + 8:info + 12] = b"\xff\xff\xff\xff"
described[info + 141:info + 144] = b"\xff\xff\xff"
case("audio-mp3-description-lies.mp3", bytes(described), "wav", "ok")
case("audio-mp3-one-header.mp3", b"\xff\xfb\x90\x64", "wav", "error")

# Windows Media: a header, data and packets that say what they are not.
# made-pairs-v1.wma's Header Object starts the file; its first object is
# the File Properties, the packet sizes 116 bytes into it.
wma = Path("tests/fixtures/wma/made-pairs-v1.wma").read_bytes()


def patched(at, field):
    return wma[:at] + field + wma[at + len(field):]


data_at = struct.unpack("<Q", wma[16:24])[0]
stream_at = wma.index(bytes.fromhex("9107dcb7b7a9cf118ee600c00c205365"))
format_at = stream_at + 78
case("audio-wma-header-exabytes.wma", patched(16, b"\xff" * 8), "wav", "error")
case("audio-wma-object-of-nothing.wma", patched(30 + 16, bytes(8)), "wav", "error")
case("audio-wma-packets-of-4gib.wma", patched(30 + 92, b"\xff" * 8), "wav", "error")
case("audio-wma-packets-of-nothing.wma", patched(30 + 92, bytes(8)), "wav", "error")
case("audio-wma-packets-of-one-byte.wma", patched(30 + 92, struct.pack("<II", 1, 1)), "wav", "error")
case("audio-wma-data-exabytes.wma", patched(data_at + 16, b"\xff" * 7 + b"\x7f"), "wav", "ok")
case("audio-wma-plays-for-ages.wma", patched(30 + 64, b"\xff" * 7 + b"\x7f"), "wav", "ok")
case("audio-wma-codec-packet-of-nothing.wma", patched(format_at + 12, bytes(2)), "wav", "error")
case("audio-wma-no-rate.wma", patched(format_at + 4, bytes(4)), "wav", "error")
case("audio-wma-255-channels.wma", patched(format_at + 2, struct.pack("<H", 255)), "flac", "error")
case("audio-wma-bitrate-32gib.wma", patched(format_at + 8, b"\xff" * 4), "wav", "error")
case("audio-wma-ends-in-its-header.wma", wma[:data_at - 40], "wav", "error")

print("# Hostile audio inputs (scripts/gen-audio-hostile.py): sizes the file does")
print("# not back, shapes no stream has, damage, and declarations that lie.")
for line in cases:
    print(line)
