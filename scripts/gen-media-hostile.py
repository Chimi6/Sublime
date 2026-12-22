#!/usr/bin/env python3
"""Makes the hostile media inputs in tests/fixtures/hostile (the `media-*`
files) and prints the lines for its cases.txt. Each is an MP4 or QuickTime
file of a few hundred bytes, built here box by box, whose index declares
far more than the file holds, or what no file may hold; every one must end
in a clean refusal or a valid output, in the binary and in the WebAssembly
module. Run from the repository root."""
import struct
from pathlib import Path

out = Path("tests/fixtures/hostile")
cases = []


def case(name, data, target, expect):
    (out / name).write_bytes(data)
    cases.append(f"{name} {target} {expect}")


def box(kind, payload=b"", size=None):
    size = 8 + len(payload) if size is None else size
    return struct.pack(">I", size) + kind + payload


def full(kind, payload=b"", version=0, flags=0):
    return box(kind, struct.pack(">I", version << 24 | flags) + payload)


def table(kind, count, entries=b"", version=0):
    return full(kind, struct.pack(">I", count) + entries, version)


SAMPLES = bytes(range(200))
ESDS = full(b"esds", bytes([3, 25, 0, 0, 0, 4, 17, 0x40, 0x15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 5, 2, 0x12, 0x10, 6, 1, 2]))
MP4A = box(b"mp4a", bytes(6) + struct.pack(">HHHIHHHHI", 1, 0, 0, 0, 2, 16, 0, 0, 44100 << 16) + ESDS)


def movie(
    stsd=None,
    stts=table(b"stts", 1, struct.pack(">II", 4, 1024)),
    stsc=table(b"stsc", 1, struct.pack(">III", 1, 4, 1)),
    stsz=full(b"stsz", struct.pack(">II", 0, 4) + struct.pack(">IIII", 50, 50, 50, 50)),
    offsets=None,
    more=b"",
    timescale=44100,
    movie_timescale=1000,
    track_id=1,
    edits=b"",
    trak_more=b"",
    moov_more=b"",
    handler=b"soun",
    ftyp=box(b"ftyp", b"isom\0\0\2\0isommp41"),
    data=SAMPLES,
    tail=b"",
):
    """A file with one audio track of four samples, `moov` first."""
    stsd = table(b"stsd", 1, MP4A) if stsd is None else stsd

    def build(offset):
        stco = table(b"stco", 1, struct.pack(">I", offset)) if offsets is None else offsets
        stbl = box(b"stbl", stsd + stts + stsc + stsz + stco + more)
        dinf = box(b"dinf", table(b"dref", 1, full(b"url ", flags=1)))
        minf = box(b"minf", full(b"smhd", bytes(4)) + dinf + stbl)
        mdhd = full(b"mdhd", struct.pack(">IIIIHH", 0, 0, timescale, 4096, 0x55C4, 0))
        hdlr = full(b"hdlr", bytes(4) + handler + bytes(12) + b"x\0")
        mdia = box(b"mdia", mdhd + hdlr + minf)
        matrix = struct.pack(">9I", 0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x40000000)
        tkhd = full(b"tkhd", struct.pack(">IIIII", 0, 0, track_id, 0, 93) + bytes(8) + struct.pack(">HHHH", 0, 0, 0x100, 0) + matrix + bytes(8), flags=3)
        trak = box(b"trak", tkhd + edits + mdia + trak_more)
        mvhd = full(b"mvhd", struct.pack(">IIII", 0, 0, movie_timescale, 93) + struct.pack(">IH", 0x10000, 0x100) + bytes(10) + matrix + bytes(24) + struct.pack(">I", 2))
        return box(b"moov", mvhd + trak + moov_more)

    moov = build(0)
    moov = build(len(ftyp) + len(moov) + 8)
    return ftyp + moov + box(b"mdat", data) + tail


case("media-mp4-plain.mp4", movie(), "mov", "ok")

# Counts no file backs.
billions = 4_000_000_000
case("media-mp4-uniform-4e9-samples.mp4", movie(stsz=full(b"stsz", struct.pack(">II", 50, billions))), "mov", "error")
case("media-mp4-stsz-count-4e9.mp4", movie(stsz=full(b"stsz", struct.pack(">II", 0, billions) + bytes(16))), "mov", "ok")
case("media-mp4-stts-4e9-entries.mp4", movie(stts=table(b"stts", billions, struct.pack(">II", billions, 1024))), "m4a", "ok")
case("media-mp4-stsc-4e9-a-chunk.mp4", movie(stsc=table(b"stsc", billions, struct.pack(">III", 1, billions, 1))), "m4a", "ok")
case("media-mp4-stco-4e9-chunks.mp4", movie(offsets=table(b"stco", billions, struct.pack(">I", 300))), "mov", "ok")
case("media-mp4-ctts-stss-4e9.mp4", movie(more=table(b"ctts", billions, struct.pack(">II", billions, 7)) + table(b"stss", billions, struct.pack(">I", billions))), "mov", "ok")
case("media-mp4-elst-4e9-entries.mp4", movie(edits=box(b"edts", table(b"elst", billions, struct.pack(">IiI", 93, 0, 0x10000)))), "mov", "ok")
case("media-mp4-stz2-odd-width.mp4", movie(stsz=full(b"stz2", bytes(3) + bytes([7]) + struct.pack(">I", 4) + bytes(4))), "mov", "error")

# Samples that are not in the file.
case("media-mp4-samples-past-the-end.mp4", movie(offsets=table(b"stco", 1, struct.pack(">I", 0x7FFFFFF0))), "mov", "ok")
case("media-mp4-co64-offset-wraps.mp4", movie(offsets=table(b"co64", 1, struct.pack(">Q", 0xFFFFFFFFFFFFFFF0))), "mov", "ok")
case("media-mp4-sample-sizes-4gib.mp4", movie(stsz=full(b"stsz", struct.pack(">II", 0, 4) + struct.pack(">IIII", 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF))), "mov", "ok")

# Boxes that lie about their own size.
plain = movie()
case("media-mp4-box-size64-wraps.mp4", plain + struct.pack(">I", 1) + b"free" + struct.pack(">Q", 0xFFFFFFFFFFFFFFFF), "mov", "ok")
case("media-mp4-box-smaller-than-header.mp4", plain[:24] + struct.pack(">I", 4) + plain[28:], "mov", "error")
case("media-mp4-moov-claims-2gib.mp4", plain[:24] + struct.pack(">I", 0x7FFFFFFF) + plain[28:], "mov", "ok")
case("media-mp4-no-moov.mp4", box(b"ftyp", b"isom\0\0\2\0") + box(b"mdat", SAMPLES), "mov", "error")
case("media-mp4-not-a-movie.mp4", b"This is not a movie at all, whatever its name says.\n" * 4, "mov", "error")
case("media-mp4-empty.mp4", b"", "mov", "error")
case("media-mp4-inner-box-past-moov.mp4", movie(moov_more=box(b"udta", b"", size=0x7FFFFFFF)), "mov", "error")

# What no file may hold.
case("media-mp4-zero-timescale.mp4", movie(timescale=0), "mov", "error")
case("media-mp4-zero-movie-timescale.mp4", movie(movie_timescale=0), "mov", "error")
case("media-mp4-track-zero.mp4", movie(track_id=0), "mov", "error")
case("media-mp4-no-sample-entry.mp4", movie(stsd=table(b"stsd", 0)), "mov", "error")
case("media-mp4-entry-cut-short.mp4", movie(stsd=table(b"stsd", 1, box(b"mp4a", bytes(9)))), "mov", "error")
case("media-mp4-encrypted.mp4", movie(stsd=table(b"stsd", 1, box(b"enca", MP4A[8:]))), "mov", "error")
case("media-mp4-esds-lengths-lie.mp4", movie(stsd=table(b"stsd", 1, box(b"mp4a", bytes(6) + struct.pack(">HHHIHHHHI", 1, 0, 0, 0, 2, 16, 0, 0, 44100 << 16) + full(b"esds", bytes([3, 0xFF, 0xFF, 0xFF, 0x7F, 0, 0, 0xE0, 0xFF, 4, 0xFF, 0xFF, 0xFF, 0x7F]))))), "mov", "ok")
case("media-mp4-tags-garbage.mp4", movie(moov_more=box(b"udta", box(b"meta", bytes(4) + box(b"hdlr", bytes(24)) + box(b"ilst", box(b"\xa9nam", box(b"data", bytes(3)), size=9000) + box(b"covr", box(b"data", b"", size=0x7FFFFFFF)))))), "mov", "ok")
trak_at = plain.index(b"trak") - 4
trak = plain[trak_at:trak_at + struct.unpack(">I", plain[trak_at:trak_at + 4])[0]]
case("media-mp4-two-tracks-one-number.mp4", movie(moov_more=trak), "mov", "error")

# A constant track (uncompressed audio) of four billion frames a chunk.
SOWT = box(b"sowt", bytes(6) + struct.pack(">HHHIHHHHI", 1, 1, 0, 0, 2, 16, 0, 0, 44100 << 16) + struct.pack(">IIII", 1, 0xFFFFFFFF, 0xFFFFFFFF, 2))
case(
    "media-mov-pcm-4e9-frames.mov",
    movie(
        ftyp=box(b"ftyp", b"qt  \0\0\2\0qt  "),
        stsd=table(b"stsd", 1, SOWT),
        stts=table(b"stts", 1, struct.pack(">II", billions, 1)),
        stsc=table(b"stsc", 1, struct.pack(">III", 1, billions, 1)),
        stsz=full(b"stsz", struct.pack(">II", 1, billions)),
    ),
    "mp4",
    "error",
)

# Fragments.
def fragmented(trun, tfhd_flags=0x020000, tfhd_more=b"", tfdt=0, moof_more=b""):
    head = movie(stts=table(b"stts", 0), stsc=table(b"stsc", 0), stsz=full(b"stsz", bytes(8)), offsets=table(b"stco", 0), data=b"",
                 moov_more=box(b"mvex", full(b"trex", struct.pack(">IIIII", 1, 1, 1024, 50, 0))))
    traf = box(b"traf", full(b"tfhd", struct.pack(">I", 1) + tfhd_more, flags=tfhd_flags) + full(b"tfdt", struct.pack(">Q", tfdt), version=1) + trun)
    moof = box(b"moof", full(b"mfhd", struct.pack(">I", 1)) + traf + moof_more)
    return head + moof + box(b"mdat", SAMPLES)


moof_size = 8 + 16 + 8 + 16 + 20 + 20
case("media-mp4-fragment-plain.mp4", fragmented(full(b"trun", struct.pack(">Ii", 4, moof_size + 8), flags=1)), "mov", "ok")
case("media-mp4-fragment-4e9-samples.mp4", fragmented(full(b"trun", struct.pack(">Ii", billions, moof_size + 8), flags=1)), "mov", "error")
case("media-mp4-fragment-4e9-sized.mp4", fragmented(full(b"trun", struct.pack(">Ii", billions, moof_size + 8) + struct.pack(">II", 1024, 50), flags=0x301)), "mov", "ok")
case("media-mp4-fragment-offset-negative.mp4", fragmented(full(b"trun", struct.pack(">Ii", 4, -0x7FFFFFFF), flags=1)), "mov", "error")
case("media-mp4-fragment-base-offset-wraps.mp4", fragmented(full(b"trun", struct.pack(">Ii", 4, 0x7FFFFFFF), flags=1), tfhd_flags=1, tfhd_more=struct.pack(">Q", 0xFFFFFFFFFFFFFF00)), "mov", "error")
case("media-mp4-fragment-time-huge.mp4", fragmented(full(b"trun", struct.pack(">Ii", 4, moof_size + 8), flags=1), tfdt=0x7FFFFFFFFFFFFFFF), "mov", "ok")
case("media-mp4-fragment-no-header.mp4", fragmented(b"", moof_more=box(b"traf", full(b"trun", bytes(8)))), "mov", "error")

print("\n".join(cases))
