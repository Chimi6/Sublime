#!/usr/bin/env python3
"""Makes the hostile transport streams in tests/fixtures/ts/hostile, which
tests/mpegts.rs reads. Each is a few kilobytes built here a packet at a
time: a stream that is damaged, cut short, or states what it does not
hold. Every one must end in an error or a bounded reading, never a panic,
a hang or an allocation the file does not back. Run from the repository
root; the output is the same every run."""
import random
import struct
from pathlib import Path

out = Path("tests/fixtures/ts/hostile")
out.mkdir(parents=True, exist_ok=True)
for old in out.glob("*.ts"):
    old.unlink()

MAP_PID = 0x1000
VIDEO_PID = 0x100
AUDIO_PID = 0x101
H264, HEVC, MPEG2, AAC, MPEG_AUDIO, AC3 = 0x1B, 0x24, 0x02, 0x0F, 0x03, 0x81


def crc32(data):
    crc = 0xFFFFFFFF
    for byte in data:
        crc ^= byte << 24
        for _ in range(8):
            crc = ((crc << 1) ^ 0x04C11DB7 if crc & 0x80000000 else crc << 1) & 0xFFFFFFFF
    return crc


def packet(pid, payload, start=False, counter=0, scramble=0, error=False):
    """One transport packet, padded with an adaptation field."""
    assert len(payload) <= 184
    head = bytes([0x47, (0x80 if error else 0) | (0x40 if start else 0) | pid >> 8, pid & 0xFF])
    stuffing = 184 - len(payload)
    if stuffing == 0:
        return head + bytes([scramble << 6 | 0x10 | counter & 15]) + payload
    field = bytes([stuffing - 1]) + (b"\0" + b"\xff" * (stuffing - 2) if stuffing > 1 else b"")
    return head + bytes([scramble << 6 | 0x30 | counter & 15]) + field + payload


class Mux:
    def __init__(self):
        self.data = bytearray()
        self.counters = {}

    def unit(self, pid, data, **flags):
        """A PES packet, or a pointer field and a section, in as many
        packets as it takes."""
        for offset in range(0, max(len(data), 1), 184):
            counter = self.counters.get(pid, 0)
            self.data += packet(pid, data[offset : offset + 184], offset == 0, counter, **flags)
            self.counters[pid] = counter + 1

    def table(self, pid, table):
        self.unit(pid, b"\0" + table)

    def tables(self, streams, map_pid=MAP_PID):
        self.table(0, association([(1, map_pid)]))
        self.table(map_pid, program_map(1, streams))

    def video(self, pts, nals, pid=VIDEO_PID, dts=None):
        self.unit(pid, pes(0xE0, pts, annex_b(nals), dts=dts, length=0))

    def audio(self, pts, frames, pid=AUDIO_PID):
        self.unit(pid, pes(0xC0, pts, frames))


def section(table_id, identifier, body, length=None, crc=None):
    length = 5 + len(body) + 4 if length is None else length
    data = bytes([table_id, 0xB0 | length >> 8, length & 0xFF])
    data += struct.pack(">H", identifier) + b"\xc1\0\0" + body
    return data + struct.pack(">I", crc32(data) if crc is None else crc)


def association(programs, **lies):
    body = b"".join(struct.pack(">HH", program, 0xE000 | pid) for program, pid in programs)
    return section(0, 1, body, **lies)


def program_map(program, streams, clock_pid=None, program_info=0, **lies):
    clock_pid = streams[0][1] if clock_pid is None else clock_pid
    body = struct.pack(">HH", 0xE000 | clock_pid, 0xF000 | program_info)
    for stream_type, pid, descriptors in streams:
        body += struct.pack(">BHH", stream_type, 0xE000 | pid, 0xF000 | len(descriptors))
        body += descriptors
    return section(2, program, body, **lies)


def stamp(marker, time):
    return bytes(
        [
            marker << 4 | (time >> 29 & 0x0E) | 1,
            time >> 22 & 0xFF,
            (time >> 14 & 0xFE) | 1,
            time >> 7 & 0xFF,
            (time << 1 & 0xFE) | 1,
        ]
    )


def pes(stream_id, pts, payload, dts=None, length=None, header_length=None):
    optional = stamp(3 if dts is not None else 2, pts)
    flags = 0x80
    if dts is not None:
        optional += stamp(1, dts)
        flags = 0xC0
    if length is None:
        length = 3 + len(optional) + len(payload)
    if header_length is None:
        header_length = len(optional)
    head = b"\0\0\1" + bytes([stream_id]) + struct.pack(">H", length)
    return head + bytes([0x80, flags, header_length]) + optional + payload


def annex_b(nals):
    return b"".join(b"\0\0\0\1" + nal for nal in nals)


def adts(body, rate_index=3, length=None):
    length = 7 + len(body) if length is None else length
    head = [0xFF, 0xF1, 0x40 | rate_index << 2, 0x80 | length >> 11]
    head += [length >> 3 & 0xFF, (length << 5 & 0xFF) | 0x1F, 0xFC]
    return bytes(head) + body


class Bits:
    """Writes bits MSB first: parameter sets."""

    def __init__(self):
        self.bits = ""

    def u(self, value, count):
        self.bits += format(value, "0%db" % count) if count else ""
        return self

    def ue(self, value):
        code = format(value + 1, "b")
        self.bits += "0" * (len(code) - 1) + code
        return self

    def done(self):
        bits = self.bits + "1"
        bits += "0" * (-len(bits) % 8)
        raw = bytes(int(bits[at : at + 8], 2) for at in range(0, len(bits), 8))
        # Emulation prevention, as an encoder would add it.
        escaped = bytearray()
        zeros = 0
        for byte in raw:
            if zeros >= 2 and byte <= 3:
                escaped.append(3)
                zeros = 0
            escaped.append(byte)
            zeros = zeros + 1 if byte == 0 else 0
        return bytes(escaped)


def avc_sps(across, down, crop=None):
    """A Baseline sequence parameter set for a picture of the given
    macroblocks, less one each way."""
    bits = Bits().ue(0).ue(0).ue(2).ue(0).u(0, 1).ue(across).ue(down).u(3, 2)
    if crop:
        bits.u(1, 1)
        for edge in crop:
            bits.ue(edge)
    else:
        bits.u(0, 1)
    return bytes([0x67, 66, 0, 30]) + bits.u(0, 1).done()


def hevc_sps(width, height):
    bits = Bits().u(0, 4).u(0, 3).u(1, 1)
    bits.u(1, 8).u(0x60000000, 32).u(0x9000, 16).u(0, 32).u(60, 8)
    bits.ue(0).ue(1).ue(width).ue(height).u(0, 1).ue(0).ue(0).ue(4).u(1, 1)
    return bytes([0x42, 0x01]) + bits.done()


AVC_PPS = bytes([0x68, 0xCE, 0x0F, 0xC8])
AVC_KEY = bytes([0x65, 0x88, 0x84, 0x21, 0xA0]) + b"\x5a" * 40
AVC_SLICE = bytes([0x41, 0x9A, 0x24, 0x6C]) + b"\xa5" * 30
AVC_DELIMITER = bytes([0x09, 0xF0])
HEVC_VPS = bytes([0x40, 0x01, 0x0C, 0x01, 0xFF, 0xFF, 0x01, 0x60, 0, 0, 3, 0, 0x90, 0, 0, 3, 0, 0, 3, 0, 0x3C, 0x95, 0x98, 0x09])
HEVC_PPS = bytes([0x44, 0x01, 0xC1, 0x72, 0xB4, 0x62, 0x40])
HEVC_KEY = bytes([0x26, 0x01, 0xAF, 0x09]) + b"\x5a" * 40
FRAME = adts(b"\x21" * 60)


def healthy(video_sps=None, frames=12):
    """A program of H.264 and AAC that reads without a note: the
    material the damage is done to."""
    mux = Mux()
    mux.tables([(H264, VIDEO_PID, b""), (AAC, AUDIO_PID, b"\x0a\4eng\0")])
    sps = avc_sps(19, 14) if video_sps is None else video_sps
    for index in range(frames):
        time = 90000 + index * 3600
        first = [AVC_DELIMITER, sps, AVC_PPS, AVC_KEY] if index % 6 == 0 else [AVC_DELIMITER, AVC_SLICE]
        mux.video(time, first)
        mux.audio(time, FRAME * 2)
    return mux


cases = {}
rng = random.Random(20261210)

# Not a transport stream at all.
cases["no-sync"] = bytes(rng.randrange(256) for _ in range(4000)).replace(b"\x47", b"\x48")
cases["sync-bytes-only"] = b"\x47" * (188 * 40)
cases["one-packet"] = packet(0, b"\0" + association([(1, MAP_PID)]), True)
cases["empty"] = b""

# Sync bytes damaged, and junk between packets.
data = bytearray(healthy().data)
for index in range(3, len(data) // 188, 4):
    data[index * 188] = 0x00
data[188 * 10 : 188 * 10] = bytes(rng.randrange(256) for _ in range(77))
data[188 * 20 : 188 * 20] = b"\x47" * 300
cases["bad-sync"] = bytes(data)

# Cut inside a packet, inside the tables, and inside the first frame.
cases["truncated-mid-packet"] = bytes(healthy().data[: 188 * 17 + 91])
cases["truncated-in-tables"] = bytes(healthy().data[: 188 + 60])
cases["truncated-first-frame"] = bytes(healthy().data[: 188 * 2 + 30])

# Sections whose lengths lie.
mux = Mux()
mux.table(0, association([(1, MAP_PID)], length=0xFFF))
mux.table(0, association([(1, MAP_PID)], length=2))
mux.table(0, association([(1, MAP_PID)]))
streams = [(AAC, AUDIO_PID, b"")]
mux.table(MAP_PID, program_map(1, streams, length=0x3FD))
mux.table(MAP_PID, program_map(1, streams, program_info=0xFFF))
lying = bytearray(program_map(1, [(AAC, AUDIO_PID, b"\x0a\4eng\0")]))
lying[15:17] = b"\xff\xff"
lying[-4:] = struct.pack(">I", crc32(bytes(lying[:-4])))
mux.table(MAP_PID, bytes(lying))
lying[18] = 200
lying[-4:] = struct.pack(">I", crc32(bytes(lying[:-4])))
mux.table(MAP_PID, bytes(lying))
mux.table(MAP_PID, program_map(1, streams, crc=0xDEADBEEF))
mux.table(MAP_PID, program_map(1, streams))
for index in range(4):
    mux.audio(index * 3840, FRAME * 2)
cases["section-length-lies"] = bytes(mux.data)

# Pointer fields that pass the packet, and sections of no bytes.
mux = Mux()
mux.unit(0, bytes([200]) + association([(1, MAP_PID)]))
mux.unit(0, bytes([183]) + association([(1, MAP_PID)]))
mux.unit(0, b"")
mux.unit(0, b"\0")
mux.unit(0, b"\0\0\xb0\0" * 40)
mux.tables(streams)
mux.audio(0, FRAME * 2)
cases["pointer-field-lies"] = bytes(mux.data)

# PES packets whose length or header length lies, or with no start code.
mux = Mux()
mux.tables(streams)
mux.unit(AUDIO_PID, pes(0xC0, 0, FRAME * 2, length=60000))
mux.unit(AUDIO_PID, pes(0xC0, 3840, FRAME * 3, length=20))
mux.unit(AUDIO_PID, pes(0xC0, 7680, FRAME * 2, length=1))
mux.unit(AUDIO_PID, pes(0xC0, 11520, FRAME * 2, header_length=255))
mux.unit(AUDIO_PID, pes(0xC0, 15360, FRAME * 2, header_length=2))
mux.unit(AUDIO_PID, b"\0\0\2" + pes(0xC0, 19200, FRAME * 2)[3:])
mux.unit(AUDIO_PID, b"\0\0\1")
mux.unit(AUDIO_PID, b"\0\0\1\xbe\0\0" + b"\xff" * 50)
mux.unit(AUDIO_PID, pes(0xC0, 23040, b""))
mux.audio(26880, FRAME * 2)
cases["pes-length-lies"] = bytes(mux.data)

# Sequence parameter sets no picture has.
for name, sps in [
    ("absurd-sps-size", avc_sps(2**31, 2**31)),
    ("absurd-sps-wide", avc_sps(70000, 14)),
    ("absurd-sps-crop", avc_sps(19, 14, crop=(2**30, 2**30, 5, 5))),
    ("endless-golomb", bytes([0x67, 66, 0, 30]) + b"\0" * 64),
    ("sps-header-only", bytes([0x67, 66])),
]:
    cases[name] = bytes(healthy(video_sps=sps).data)

# The same of HEVC, and a set that says it has 64 picture sets.
for name, sps in [
    ("hevc-absurd-size", hevc_sps(2**32 - 2, 2**32 - 2)),
    ("hevc-zero-size", hevc_sps(0, 0)),
    ("hevc-endless-golomb", bytes([0x42, 0x01, 0x01]) + b"\0" * 80),
    ("hevc-ones", bytes([0x42, 0x01]) + b"\xff" * 80),
    ("hevc-good", hevc_sps(320, 240)),
]:
    mux = Mux()
    mux.tables([(HEVC, VIDEO_PID, b"")])
    for index in range(4):
        mux.video(index * 3600, [bytes([0x46, 0x01, 0x50]), HEVC_VPS, sps, HEVC_PPS, HEVC_KEY])
    cases[name] = bytes(mux.data)

# Packets missing, sent twice, and out of order.
data = bytearray(healthy(frames=24).data)
packets = [bytes(data[at : at + 188]) for at in range(0, len(data), 188)]
shuffled = []
for index, one in enumerate(packets):
    if index % 7 == 3:
        continue
    shuffled.append(one)
    if index % 5 == 2:
        shuffled.append(one)
    if index % 11 == 6:
        shuffled.append(packets[rng.randrange(len(packets))])
cases["continuity-jumps"] = b"".join(shuffled)

# A program map that names itself, the association table and the null
# PID as streams; and an association table that puts the map on PID 0.
mux = Mux()
mux.tables([(AAC, MAP_PID, b""), (H264, 0, b""), (AAC, 0x1FFF, b""), (AAC, AUDIO_PID, b""), (AAC, AUDIO_PID, b"")])
mux.audio(0, FRAME * 2)
mux.table(MAP_PID, program_map(1, [(AAC, MAP_PID, b"")]))
mux.audio(3840, FRAME * 2)
cases["pmt-own-pid"] = bytes(mux.data)
mux = Mux()
mux.table(0, association([(1, 0), (2, 0), (3, 0x1FFF)]))
mux.table(0, program_map(1, [(AAC, 0, b"")]))
mux.audio(0, FRAME * 2)
cases["pat-points-at-itself"] = bytes(mux.data)

# Adaptation fields longer than their packets.
data = bytearray(healthy().data)
for index in range(2, len(data) // 188):
    at = index * 188
    data[at + 3] |= 0x20
    data[at + 4] = (255, 184, 183, 200)[index % 4]
    if index % 3 == 0:
        data[at + 5] = 0x10
cases["endless-adaptation"] = bytes(data)

# ADTS frames of no length, of less than a header, and cut by the end.
mux = Mux()
mux.tables(streams)
mux.audio(0, adts(b"", length=0) * 30)
mux.audio(3840, adts(b"", length=7) * 30)
mux.audio(7680, adts(b"\x21" * 4, length=3) * 10)
mux.audio(11520, FRAME + adts(b"", length=0) + FRAME * 2)
mux.audio(15360, adts(b"\x21" * 10, length=8191) + FRAME)
mux.audio(19200, bytes([0xFF, 0xF1] * 200))
mux.audio(23040, FRAME * 2 + FRAME[:30])
cases["zero-length-adts"] = bytes(mux.data)

# More streams than the hub has tracks, most of kinds not carried.
many = [(AAC if index % 3 else 0x06, 0x200 + index, b"") for index in range(190)]
mux = Mux()
mux.tables(many)
for index in range(4):
    mux.audio(index * 3840, FRAME * 2, pid=0x201)
cases["many-streams"] = bytes(mux.data)

# Scrambled packets and packets the sender marks as damaged.
mux = Mux()
mux.tables([(H264, VIDEO_PID, b""), (AAC, AUDIO_PID, b"")])
for index in range(6):
    unit = pes(0xE0, index * 3600, annex_b([avc_sps(19, 14), AVC_PPS, AVC_KEY]), length=0)
    mux.unit(VIDEO_PID, unit, scramble=2 if index > 2 else 0)
    mux.unit(AUDIO_PID, pes(0xC0, index * 3840, FRAME * 2), error=index == 3)
cases["scrambled"] = bytes(mux.data)

# Video of start codes and nothing else, of one-byte NAL units, and a
# PES packet that never ends.
mux = Mux()
mux.tables([(H264, VIDEO_PID, b"")])
mux.unit(VIDEO_PID, pes(0xE0, 0, b"\0\0\1" * 400, length=0))
mux.unit(VIDEO_PID, pes(0xE0, 3600, b"\0\0\1\x67" * 300 + b"\0\0\1\x68" * 300, length=0))
mux.unit(VIDEO_PID, pes(0xE0, 7200, b"\0" * 3000, length=0))
mux.unit(VIDEO_PID, pes(0xE0, 10800, annex_b([avc_sps(19, 14), AVC_PPS, AVC_KEY] + [b"\x06\xff"] * 200), length=0))
mux.unit(VIDEO_PID, pes(0xE0, 14400, annex_b([b"\x06" + b"\xff" * 600, b"\x06\x06\xff\x80", AVC_SLICE]), length=0))
mux.unit(VIDEO_PID, pes(0xE0, 18000, bytes(rng.randrange(256) for _ in range(9000)), length=0))
cases["nal-lies"] = bytes(mux.data)

# MPEG audio and AC-3 that are noise full of sync words.
noise = bytearray(rng.randrange(256) for _ in range(6000))
for at in range(0, len(noise) - 8, 37):
    noise[at : at + 4] = bytes([0xFF, 0xFB, rng.randrange(256), rng.randrange(256)])
mux = Mux()
mux.tables([(MPEG_AUDIO, AUDIO_PID, b""), (AC3, 0x102, b""), (MPEG2, 0x103, b"")])
for index in range(6):
    mux.audio(index * 2160, bytes(noise[index * 1000 : index * 1000 + 1000]))
for at in range(0, len(noise) - 8, 41):
    noise[at : at + 8] = bytes([0x0B, 0x77, 0, 0, rng.randrange(256), rng.randrange(256), rng.randrange(256), 0])
for index in range(6):
    mux.audio(index * 2880, bytes(noise[index * 1000 : index * 1000 + 1000]), pid=0x102)
# MPEG-2 sequence headers cut short, of no size, and without an end.
for index, payload in enumerate(
    [
        b"\0\0\1\xb3",
        b"\0\0\1\xb3\0\0\0\x10" + b"\0\0\1\xb8\0\0\0\0",
        b"\0\0\1\xb3\x14\0\xf0\x23" + b"\0\0\1\xb5" * 50,
        b"\0\0\1\xb3\x14\0\xf0\x23\xff\xff\xe0\x18\0\0\1\xb5\x14\x8b\xff\0\0\1\0\0\x0f\xff\xf8",
        b"\0\0\1\0",
        b"\0\0\1\0\0\x17\xff\xf8\0\0\1\1\x12\x34",
    ]
):
    mux.unit(0x103, pes(0xE0, index * 3600, payload, length=0))
cases["audio-noise"] = bytes(mux.data)

# Time stamps that jump about, and a program clock that runs backwards.
mux = Mux()
mux.tables(streams)
for index, time in enumerate([2**33 - 1, 0, 2**32, 5, 2**33 - 2, 1, 2**32 + 7, 3]):
    mux.audio(time, FRAME * 2)
    clock = (2**33 - 1 - index * 2**30) % 2**33
    field = bytes([183, 0x10]) + struct.pack(">Q", clock << 15)[2:] + b"\xff" * 176
    mux.data += bytes([0x47, AUDIO_PID >> 8, AUDIO_PID & 0xFF, 0x20]) + field
cases["time-jumps"] = bytes(mux.data)

for name, data in sorted(cases.items()):
    assert len(data) < 40000, name
    (out / (name + ".ts")).write_bytes(data)
print(len(cases), "files,", sum(len(data) for data in cases.values()), "bytes")
