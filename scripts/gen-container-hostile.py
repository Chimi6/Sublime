#!/usr/bin/env python3
"""Makes the hostile container inputs in tests/fixtures/hostile (the
`media-*` files) and prints the lines for its cases.txt. Each is small and
declares far more than it holds, nests without end, or points at itself;
every one must end in a clean refusal or a valid output, in the binary and
in the WebAssembly module. Run from the repository root after
scripts/gen-container-fixtures.sh (the Ogg cases are made from its fixtures)."""
import struct
import zlib
from pathlib import Path

out = Path("tests/fixtures/hostile")
media = Path("tests/fixtures/containers")
cases = []


def case(name, data, target, expect):
    (out / name).write_bytes(data)
    cases.append(f"{name} {target} {expect}")


# ---- EBML ----------------------------------------------------------------

def ident(number):
    return number.to_bytes((number.bit_length() + 7) // 8, "big")


def size(value, length=None):
    if length is None:
        length = 1
        while value >= (1 << (7 * length)) - 1:
            length += 1
    return ((1 << (7 * length)) | value).to_bytes(length, "big")


UNKNOWN = b"\x01" + b"\xff" * 7


def el(number, body, declared=None):
    head = size(len(body)) if declared is None else declared
    return ident(number) + head + body


def uint(number, value):
    body = value.to_bytes(max(1, (value.bit_length() + 7) // 8), "big")
    return el(number, body)


EBML = el(0x1A45DFA3, el(0x4282, b"matroska") + uint(0x4287, 4) + uint(0x4285, 2))
INFO = el(0x1549A966, uint(0x2AD7B1, 1000000))


def track(number=1, codec=b"A_OPUS", kind=2, extra=b""):
    head = b"OpusHead\x01\x02\x38\x01\x80\xbb\x00\x00\x00\x00\x00"
    audio = el(0xE1, el(0xB5, struct.pack(">d", 48000.0)) + uint(0x9F, 2))
    body = uint(0xD7, number) + uint(0x73C5, number) + uint(0x83, kind)
    body += el(0x86, codec) + el(0x63A2, head) + audio + extra
    return el(0xAE, body)


TRACKS = el(0x1654AE6B, track())


def block(payload, flags=0x80, number=1, relative=0):
    return el(0xA3, size(number) + struct.pack(">h", relative) + bytes([flags]) + payload)


def cluster(children, time=0):
    return el(0x1F43B675, uint(0xE7, time) + children)


def segment(children, declared=UNKNOWN):
    return EBML + ident(0x18538067) + declared + children


OPUS_PACKET = b"\xf8" + b"\x00" * 20
plain = segment(INFO + TRACKS + cluster(block(OPUS_PACKET) * 3))
case("container-ebml-plain.mkv", plain, "webm", "ok")

# A Tracks element that claims the largest size there is.
case("container-ebml-tracks-size-lie.mkv",
     segment(INFO + ident(0x1654AE6B) + size((1 << 56) - 2, 8) + track()), "webm", "error")
# Tracks of unknown size: only the Segment and Clusters may be.
case("container-ebml-tracks-unknown-size.mkv",
     segment(INFO + ident(0x1654AE6B) + UNKNOWN + track() + cluster(block(OPUS_PACKET))), "webm", "error")
# A cluster with nothing described before it.
case("container-ebml-no-tracks.mkv", segment(INFO + cluster(block(OPUS_PACKET))), "webm", "error")
# Two hundred tracks.
many = b"".join(track(number) for number in range(1, 201))
case("container-ebml-200-tracks.mkv", segment(INFO + el(0x1654AE6B, many) + cluster(block(OPUS_PACKET))), "webm", "error")
# A block that claims 255 MiB and holds ten bytes.
huge = ident(0xA3) + size(255 << 20, 4) + b"\x81\x00\x00\x80" + b"\x00" * 6
case("container-ebml-block-size-lie.mkv",
     segment(INFO + TRACKS + ident(0x1F43B675) + UNKNOWN + uint(0xE7, 0) + block(OPUS_PACKET) + huge), "webm", "ok")
# Laced blocks whose sizes run past the block, each kind of lacing.
xiph = bytes([254]) + b"\xff" * 40
case("container-ebml-lace-xiph-overrun.mkv", segment(INFO + TRACKS + cluster(block(xiph, flags=0x82) + block(OPUS_PACKET))), "webm", "ok")
ebml_lace = bytes([3]) + size(5) + b"\x40\x01" + b"\x40\x01" + b"\x00" * 3
case("container-ebml-lace-ebml-negative.mkv", segment(INFO + TRACKS + cluster(block(ebml_lace, flags=0x86) + block(OPUS_PACKET))), "webm", "ok")
fixed = bytes([6]) + b"\x00" * 5
case("container-ebml-lace-fixed-uneven.mkv", segment(INFO + TRACKS + cluster(block(fixed, flags=0x84) + block(OPUS_PACKET))), "webm", "ok")
case("container-ebml-block-empty.mkv", segment(INFO + TRACKS + cluster(el(0xA3, b"") + el(0xA3, b"\x81") + el(0xA0, b"") + block(OPUS_PACKET))), "webm", "ok")
# Tags and chapters nested five thousand deep.
deep = b""
for _ in range(5000):
    deep = el(0x67C8, el(0x45A3, b"N") + el(0x4487, b"v") + deep)
case("container-ebml-tags-deep.mkv",
     segment(INFO + TRACKS + el(0x1254C367, el(0x7373, deep)) + cluster(block(OPUS_PACKET))), "webm", "ok")
deep = b""
for _ in range(5000):
    deep = el(0xB6, uint(0x91, 0) + deep)
case("container-ebml-chapters-deep.mkv",
     segment(INFO + TRACKS + el(0x1043A770, el(0x45B9, deep)) + cluster(block(OPUS_PACKET))), "mkv", "ok")
# A seek index that points at itself, past the end, and at a cluster.
def seek(target, position):
    return el(0x4DBB, el(0x53AB, ident(target)) + el(0x53AC, position.to_bytes(8, "big")))
seeks = el(0x114D9B74, seek(0x1654AE6B, 0) + seek(0x1254C367, 1 << 40) + seek(0x1043A770, 0) + seek(0x1941A469, 70))
case("container-ebml-seek-astray.mkv", segment(seeks + INFO + TRACKS + cluster(block(OPUS_PACKET))), "webm", "ok")
# Times at the edge of what the fields hold.
edge = segment(el(0x1549A966, uint(0x2AD7B1, 0) + el(0x4489, struct.pack(">d", float("inf")))) + TRACKS
               + cluster(block(OPUS_PACKET, relative=-32768), time=(1 << 64) - 1)
               + cluster(block(OPUS_PACKET, relative=32767), time=(1 << 63) - 1) + cluster(block(OPUS_PACKET)))
case("container-ebml-times-at-the-edge.mkv", edge, "mkv", "ok")
case("container-ebml-times-at-the-edge-ogg.mkv", edge, "opus", "ok")
# Damage between clusters, and a file cut inside a header.
damage = segment(INFO + TRACKS + cluster(block(OPUS_PACKET)) + b"\x00\x07\x00junk\xff" * 40 + cluster(block(OPUS_PACKET)))
case("container-ebml-damage-between-clusters.mkv", damage, "webm", "ok")
case("container-ebml-cut-in-header.mkv", plain[:-25] + b"\x1f\x43\xb6", "webm", "ok")
# A frame of zeros deflated a thousandfold, and a track encrypted.
bomb = zlib.compress(b"\x00" * (48 << 20), 9)
packed = el(0x6D80, el(0x6240, el(0x5034, uint(0x4254, 0))))
case("container-ebml-zlib-bomb.mkv",
     segment(INFO + el(0x1654AE6B, track(extra=packed)) + cluster(block(bomb) + block(zlib.compress(OPUS_PACKET)))), "mkv", "ok")
secret = el(0x6D80, el(0x6240, el(0x5035, uint(0x47E1, 5))))
case("container-ebml-encrypted.mkv",
     segment(INFO + el(0x1654AE6B, track(extra=secret)) + cluster(block(OPUS_PACKET))), "mkv", "error")
# An Opus track whose configuration is a few bytes, into Ogg.
short = el(0xAE, uint(0xD7, 1) + uint(0x83, 2) + el(0x86, b"A_OPUS") + el(0x63A2, b"Opus"))
case("container-ebml-opus-head-short.mkv", segment(INFO + el(0x1654AE6B, short) + cluster(block(OPUS_PACKET))), "opus", "error")
vorbis = el(0xAE, uint(0xD7, 1) + uint(0x83, 2) + el(0x86, b"A_VORBIS") + el(0x63A2, b"\x02\xff\xff\xff"))
case("container-ebml-vorbis-private-lie.mkv", segment(INFO + el(0x1654AE6B, vorbis) + cluster(block(OPUS_PACKET))), "ogg", "error")
case("container-ebml-not-ebml.mkv", b"\x00" * 64, "webm", "error")
case("container-ebml-empty.webm", b"", "mkv", "error")

# ---- Ogg -----------------------------------------------------------------

def crc_table():
    table = []
    for index in range(256):
        crc = index << 24
        for _ in range(8):
            crc = ((crc << 1) ^ 0x04C11DB7) if crc & 0x80000000 else (crc << 1)
        table.append(crc & 0xFFFFFFFF)
    return table


TABLE = crc_table()


def crc(data):
    value = 0
    for byte in data:
        value = ((value << 8) & 0xFFFFFFFF) ^ TABLE[(value >> 24) ^ byte]
    return value


def page(serial, sequence, packets, granule=0, flags=0, lacing=None):
    if lacing is None:
        lacing = b""
        for packet in packets:
            lacing += b"\xff" * (len(packet) // 255) + bytes([len(packet) % 255])
    body = b"".join(packets)
    head = b"OggS\x00" + bytes([flags]) + struct.pack("<QIII", granule & 0xFFFFFFFFFFFFFFFF, serial, sequence, 0)
    head += bytes([len(lacing)]) + lacing
    checksum = crc(head + body)
    return head[:22] + struct.pack("<I", checksum) + head[26:] + body


HEAD = b"OpusHead\x01\x02\x38\x01\x80\xbb\x00\x00\x00\x00\x00"
TAGS = b"OpusTags" + struct.pack("<I", 4) + b"test" + struct.pack("<I", 0)
ogg_plain = page(1, 0, [HEAD], flags=2) + page(1, 1, [TAGS]) + page(1, 2, [OPUS_PACKET] * 3, granule=2880 + 312, flags=4)
case("container-ogg-plain.opus", ogg_plain, "webm", "ok")
case("container-ogg-head-short.opus", page(1, 0, [b"OpusHead\x01"], flags=2) + page(1, 1, [TAGS]) + page(1, 2, [OPUS_PACKET], granule=960), "mkv", "error")
# Sixty-five streams begin.
case("container-ogg-65-streams.ogg", b"".join(page(serial, 0, [HEAD], flags=2) for serial in range(65)), "mkv", "error")
# A page that continues a packet nothing began, and one that never ends.
case("container-ogg-continues-nothing.opus",
     page(1, 0, [HEAD], flags=2) + page(1, 1, [TAGS]) + page(1, 2, [OPUS_PACKET], granule=960, flags=1)
     + page(1, 3, [b"\xf8" * 255 * 3], granule=-1, lacing=b"\xff\xff\xff") + page(1, 5, [OPUS_PACKET], granule=1920, flags=1), "mkv", "ok")
# Comments that claim four billion fields, and a field of four gigabytes.
liar = b"OpusTags" + struct.pack("<I", 4) + b"test" + struct.pack("<I", 0xFFFFFFFF) + struct.pack("<I", 0xFFFFFFF0) + b"A=b"
case("container-ogg-tags-lie.opus", page(1, 0, [HEAD], flags=2) + page(1, 1, [liar]) + page(1, 2, [OPUS_PACKET], granule=960 + 312, flags=4), "mkv", "ok")
# Positions that run backwards, to the top of the field, and nowhere.
case("container-ogg-granules-wild.opus",
     page(1, 0, [HEAD], flags=2) + page(1, 1, [TAGS]) + page(1, 2, [OPUS_PACKET], granule=(1 << 63) - 1)
     + page(1, 3, [OPUS_PACKET], granule=5) + page(1, 4, [OPUS_PACKET], granule=(1 << 64) - 2) + page(1, 5, [OPUS_PACKET], granule=0, flags=4), "opus", "ok")
# A FLAC stream that counts 65,535 header packets and one of zero rate.
info = struct.pack(">HH", 4096, 4096) + b"\x00" * 6 + bytes([0x0A, 0xC4, 0x42, 0xF0]) + b"\x00" * 20
flac_head = b"\x7fFLAC\x01\x00" + struct.pack(">H", 65535) + b"fLaC" + b"\x00\x00\x00\x22" + info
case("container-ogg-flac-headers-lie.oga", page(1, 0, [flac_head], flags=2) + page(1, 1, [b"\x84\x00\x00\x00"]) * 70, "flac", "error")
zero = b"\x7fFLAC\x01\x00\x00\x00fLaC\x00\x00\x00\x22" + struct.pack(">HH", 4096, 4096) + b"\x00" * 30
case("container-ogg-flac-zero-rate.oga", page(1, 0, [zero], flags=2) + page(1, 1, [b"\xff\xf8\xc9\x08\x00\x00"]), "mkv", "error")
# Vorbis headers that are not.
vorbis_id = b"\x01vorbis" + b"\x00" * 4 + b"\x02" + struct.pack("<I", 44100) + b"\x00" * 12 + b"\xb8\x01"
case("container-ogg-vorbis-setup-junk.ogg",
     page(1, 0, [vorbis_id], flags=2) + page(1, 1, [b"\x03vorbis" + b"\x00" * 9, b"\x05vorbis" + b"\xff" * 300]) + page(1, 2, [b"\x00" * 30], granule=1024), "mkv", "error")
# Every page's checksum wrong, and a real file cut and scrambled.
case("container-ogg-checksums-wrong.opus", ogg_plain.replace(b"OpusHead\x01\x02", b"OpusHead\x01\x09"), "mkv", "error")
real = (media / "tone-vorbis.ogg").read_bytes()
case("container-ogg-cut-in-setup.ogg", real[:1500], "mkv", "error")
case("container-ogg-pages-out-of-order.ogg", real[:4200] + real[2000:4200] + real[4200:], "mkv", "ok")
theora = b"\x80theora\x03\x02\x01" + b"\x00" * 12 + b"\x00\x00\x00\x00" * 2 + b"\x00" * 12
case("container-ogg-theora-zero-rate.ogv", page(1, 0, [theora], flags=2), "mkv", "error")
# A FLAC file whose frames never end, and one with no frames.
flac_file = b"fLaC" + b"\x80\x00\x00\x22" + info
case("container-flac-frame-without-end.flac", flac_file + b"\xff\xf8\xc9\x08\x00\xfb" + b"\x55" * 70000, "ogg", "error")
case("container-flac-no-frames.flac", flac_file, "mka", "ok")
case("container-flac-not-frames.flac", flac_file + b"\x00" * 600, "oga", "error")

print("\n".join(cases))
