#!/usr/bin/env python3
"""What ffprobe and ffmpeg's trace_headers say of every packet of a file,
for tests/demux_suite.rs and wasm/demux.mjs (scripts/gen-demux-fixtures.sh
runs this). One block a video or audio stream:

    stream <index> <kind> <codec> <ticks a second> <packets>
    <pts> <dts> <duration> <size> <position> <K or _> <flags or -> [<crc>]

Times are the media's own (the edit list left alone); `N` where ffprobe
states none (the decode times of the first reordered pictures of a
Matroska file, a transport stream packet's position). For a Matroska,
WebM or MPEG-TS file each row ends with the CRC-32 of the packet's bytes
(what `ffmpeg -c copy -f data` writes of the stream, cut by ffprobe's
sizes), and the size and the CRC of a transport stream's packet are those
of the packet as our reader gives it: an access unit of H.264 or HEVC as
NAL units behind four-byte lengths without its delimiter, an AAC frame
without its ADTS header. The flags are the
sample index's (1 sync, 2 open key, 4 skipped leading picture, 8 not
referred to), worked out here from the bitstream filter's trace of each
packet's headers, for H.264, HEVC, AV1 and VP9; `-` for anything else.
"""
import json
import re
import subprocess
import sys
import zlib


def run(arguments):
    done = subprocess.run(arguments, capture_output=True, text=True, errors="replace")
    return done.stdout, done.stderr


def indexed(path):
    """Whether the file is of the MP4 family, whose index states every packet."""
    return path.rsplit(".", 1)[-1] in ("mp4", "mov", "m4a", "3gp")


def packets_of(path):
    editlist = ["-ignore_editlist", "1"] if indexed(path) else []
    out, _ = run([
        "ffprobe", "-v", "error", *editlist, "-show_streams", "-show_entries",
        "packet=stream_index,pts,dts,duration,size,pos,flags", "-of", "json", path,
    ])
    return json.loads(out)


def bytes_of(path, stream, sizes):
    """Each packet's bytes: the stream copied out raw, cut by ffprobe's sizes."""
    done = subprocess.run([
        "ffmpeg", "-v", "error", "-i", path, "-map", f"0:{stream}", "-c", "copy", "-f", "data", "-",
    ], capture_output=True)
    data = done.stdout
    if len(data) != sum(sizes):
        sys.exit(f"{path}: stream {stream} copies to {len(data)} bytes, ffprobe counts {sum(sizes)}")
    packets = []
    at = 0
    for size in sizes:
        packets.append(data[at:at + size])
        at += size
    return packets


def prefixed(packet, hevc):
    """An Annex B access unit as our transport stream reader gives it."""
    units = []
    for piece in re.split(b"\x00\x00\x01", packet)[1:]:
        # The zero before a four-byte start code, and trailing zeros,
        # belong to no unit.
        unit = piece.rstrip(b"\x00")
        if not unit:
            continue
        kind = (unit[0] >> 1) & 0x3F if hevc else unit[0] & 0x1F
        if kind == (35 if hevc else 9):
            continue
        if hevc and len(unit) < 2:
            continue
        units.append(len(unit).to_bytes(4, "big") + unit)
    return b"".join(units)


def without_adts(packet):
    protected = not packet[1] & 1
    return packet[9 if protected else 7:]


def traced(path, stream):
    """The trace lines of each packet of a stream, and of its extradata."""
    _, log = run([
        "ffmpeg", "-v", "trace", "-i", path, "-map", f"0:{stream}", "-c", "copy",
        "-bsf", "trace_headers", "-f", "null", "-",
    ])
    packets = []
    extra = []
    current = extra
    for line in log.splitlines():
        if "[trace_headers @" not in line:
            continue
        text = line.split("] ", 1)[1]
        if text.startswith("Packet:"):
            current = []
            packets.append(current)
        else:
            current.append(text)
    return extra, packets


def field(lines, name):
    """Every value of a traced field, in order."""
    pattern = re.compile(r"^\d+\s+" + re.escape(name) + r"\s+\S+ = (\d+)$")
    return [int(found.group(1)) for found in map(pattern.match, lines) if found]


def h264_flags(lines):
    units = [re.match(r"nal_unit_type: (\d+)\(.*\), nal_ref_idc: (\d+)", line) for line in lines]
    units = [(int(unit.group(1)), int(unit.group(2))) for unit in units if unit]
    slices = [unit for unit in units if 1 <= unit[0] <= 5]
    if not slices:
        return 16
    kind, referred = slices[0]
    if kind == 5:
        return 1
    flags = 0 if referred else 8
    recovery = field(lines, "recovery_frame_cnt")
    slice_types = field(lines, "slice_type")
    if recovery and recovery[0] == 0 and slice_types and slice_types[0] % 5 in (2, 4):
        flags |= 2
    return flags


def hevc_flags(lines, top):
    pattern = r"nal_unit_type: (\d+)\(.*\), nuh_layer_id: (\d+), temporal_id: (\d+)"
    units = [re.match(pattern, line) for line in lines]
    units = [tuple(int(part) for part in unit.groups()) for unit in units if unit]
    slices = [unit for unit in units if unit[0] < 32 and unit[1] == 0]
    if not slices:
        return 16
    kind, _, temporal = slices[0]
    if 16 <= kind <= 20:
        return 1
    if kind == 21:
        return 2
    flags = 4 if kind in (8, 9) else 0
    if kind < 16 and kind % 2 == 0 and temporal >= top:
        flags |= 8
    return flags


def av1_flags(lines):
    existing = field(lines, "show_existing_frame")
    if not existing:
        return 16
    if existing[0]:
        return 0
    kind = field(lines, "frame_type")[0]
    shown = field(lines, "show_frame")[0]
    if kind == 0:
        return 1 if shown else 2
    return 2 if kind == 2 else 0


def vp9_flags(lines):
    existing = field(lines, "show_existing_frame")
    if not existing:
        return 16
    if existing[0]:
        return 0
    if field(lines, "frame_type")[0] == 0:
        return 1
    intra = field(lines, "intra_only")
    if intra and intra[0]:
        return 2
    shown = field(lines, "show_frame")[0]
    refreshed = field(lines, "refresh_frame_flags")
    return 8 if shown and refreshed and refreshed[0] == 0 else 0


def by_time(codec, rows):
    """What the times add: leading pictures after an open H.264 key, and
    an HEVC clean random access picture without skipped pictures as a
    closed start."""
    keys = [at for at, row in enumerate(rows) if row["flags"] & 3]
    for number, start in enumerate(keys):
        end = keys[number + 1] if number + 1 < len(keys) else len(rows)
        group = rows[start + 1:end]
        if not rows[start]["flags"] & 2:
            continue
        if codec == "hevc":
            if not any(row["flags"] & 4 for row in group):
                rows[start]["flags"] = rows[start]["flags"] & ~2 | 1
            continue
        for row in group:
            if row["pts"] < rows[start]["pts"]:
                row["flags"] |= 4


def main(path):
    probed = packets_of(path)
    for stream in probed["streams"]:
        kind = stream["codec_type"]
        if kind not in ("video", "audio"):
            continue
        index = stream["index"]
        codec = stream["codec_name"]
        rows = [packet for packet in probed["packets"] if packet["stream_index"] == index]
        for row in rows:
            row["pts"] = int(row["pts"])
            row["flags_text"] = row["flags"]
            row["flags"] = None
        if codec in ("h264", "hevc", "av1", "vp9"):
            extra, traces = traced(path, index)
            if len(traces) != len(rows):
                sys.exit(f"{path}: {len(traces)} traced packets of stream {index}, {len(rows)} probed")
            layers = field(extra, "sps_max_sub_layers_minus1")
            top = layers[0] if layers else 0
            for row, lines in zip(rows, traces):
                row["flags"] = {
                    "h264": h264_flags, "av1": av1_flags, "vp9": vp9_flags,
                }.get(codec, lambda lines: hevc_flags(lines, top))(lines)
            by_time(codec, rows)
        if not indexed(path):
            data = bytes_of(path, index, [int(row["size"]) for row in rows])
            transport = path.endswith(".ts")
            for row, packet in zip(rows, data):
                if transport and codec in ("h264", "hevc"):
                    packet = prefixed(packet, codec == "hevc")
                elif transport and codec == "aac":
                    packet = without_adts(packet)
                row["size"] = len(packet)
                row["crc"] = f"{zlib.crc32(packet):08x}"
        scale = stream["time_base"].split("/")[1]
        print(f"stream {index} {kind} {codec} {scale} {len(rows)}")
        for row in rows:
            key = "K" if row["flags_text"].startswith("K") else "_"
            flags = "-" if row["flags"] is None else row["flags"]
            crc = [row["crc"]] if "crc" in row else []
            # A reader of a file without decode times or positions
            # leaves some out: `N`.
            stated = [row.get(name, "N") for name in ("dts", "duration", "size", "pos")]
            print(row["pts"], *stated, key, flags, *crc)


main(sys.argv[1])
