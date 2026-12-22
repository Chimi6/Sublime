#!/usr/bin/env python3
"""Rewrites a Matroska file so that one track's frames are stored without
their first bytes (ContentCompression by header stripping, algorithm 3),
for scripts/gen-demux-stream-fixtures.sh: no writer at hand makes such a
file any more, and readers still meet them.

    gen-demux-stripped.py <in.mkv> <out.mkv> <track number> <bytes>

Every frame of the track must start with the same <bytes> bytes; the
file's SimpleBlocks must be unlaced. The seek head and the Cues are left
out (their positions would be wrong), and the Segment and the clusters
are written with unknown sizes, as a live stream has them.
"""
import sys

SEGMENT, SEEK_HEAD, CUES, TRACKS, TRACK_ENTRY = 0x18538067, 0x114D9B74, 0x1C53BB6B, 0x1654AE6B, 0xAE
CLUSTER, SIMPLE_BLOCK, TRACK_NUMBER, VOID = 0x1F43B675, 0xA3, 0xD7, 0xEC
UNKNOWN = b"\x01\xff\xff\xff\xff\xff\xff\xff"


def read_id(data, at):
    first = data[at]
    length = 1
    while not first & (0x80 >> (length - 1)):
        length += 1
    return int.from_bytes(data[at:at + length], "big"), at + length


def read_size(data, at):
    first = data[at]
    length = 1
    while not first & (0x80 >> (length - 1)):
        length += 1
    value = int.from_bytes(data[at:at + length], "big") & ((1 << (7 * length)) - 1)
    return value, at + length


def elements(data):
    at = 0
    while at < len(data):
        kind, at = read_id(data, at)
        size, at = read_size(data, at)
        yield kind, data[at:at + size]
        at += size


def element(kind, body, unknown=False):
    head = kind.to_bytes((kind.bit_length() + 7) // 8, "big")
    if unknown:
        return head + UNKNOWN + body
    return head + (len(body) | 1 << 56).to_bytes(8, "big") + body


def main(source, target, track, count):
    data = open(source, "rb").read()
    top = list(elements(data))
    out = element(*top[0])
    segment = b""
    lead = None
    for kind, body in elements(top[1][1]):
        if kind in (SEEK_HEAD, CUES, VOID):
            continue
        if kind == TRACKS:
            entries = b""
            for inner, entry in elements(body):
                fields = dict(elements(entry))
                if inner == TRACK_ENTRY and int.from_bytes(fields[TRACK_NUMBER], "big") == track:
                    stripped = element(0x4254, b"\x03") + element(0x4255, b"\x00" * count)
                    encoding = element(0x5034, stripped)
                    entry += element(0x6D80, element(0x6240, encoding))
                entries += element(inner, entry)
            body = entries
        if kind == CLUSTER:
            blocks = b""
            for inner, block in elements(body):
                if inner == SIMPLE_BLOCK and block[0] == 0x80 | track:
                    if block[3] & 0x06:
                        sys.exit("a laced block")
                    lead = block[4:4 + count] if lead is None else lead
                    if block[4:4 + count] != lead:
                        sys.exit("the track's frames do not all start alike")
                    block = block[:4] + block[4 + count:]
                blocks += element(inner, block)
            segment += element(kind, blocks, unknown=True)
            continue
        segment += element(kind, body)
    if lead != b"\x00" * count:
        sys.exit(f"the frames start with {lead}, not zeros")
    out += element(SEGMENT, segment, unknown=True)
    open(target, "wb").write(out)


main(sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4]))
