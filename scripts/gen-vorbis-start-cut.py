#!/usr/bin/env python3
"""Rewrites an Ogg Vorbis file (one logical stream) so that its first
audio page holds the first two packets and every later packet a page of
its own, every granule position less `shift` than the packets add up to:
a stream whose first page says to cut `shift` samples from its start
(Vorbis I, A.2), laid out so that libvorbis cuts them from the start.

    python3 scripts/gen-vorbis-start-cut.py \
        tests/fixtures/vorbis/stereo-44k-q5.ogg tests/fixtures/vorbis-cut/start-100.ogg 100

oggdec writes 26,360 frames of the result (26,460 less 100); ffmpeg
ignores the cut."""
import struct, sys


def crc_table():
    table = []
    for index in range(256):
        value = index << 24
        for _ in range(8):
            value = ((value << 1) ^ 0x04C11DB7) if value & 0x80000000 else (value << 1)
            value &= 0xFFFFFFFF
        table.append(value)
    return table


TABLE = crc_table()


def crc(data):
    value = 0
    for byte in data:
        value = ((value << 8) & 0xFFFFFFFF) ^ TABLE[((value >> 24) & 0xFF) ^ byte]
    return value


def pages(data):
    at = 0
    while at < len(data):
        assert data[at:at + 4] == b'OggS'
        segments = data[at + 26]
        table = data[at + 27:at + 27 + segments]
        body_at = at + 27 + segments
        yield data[at + 5], struct.unpack_from('<I', data, at + 14)[0], table, data[body_at:body_at + sum(table)]
        at = body_at + sum(table)


def packets(data):
    packet = b''
    for _, _, table, body in pages(data):
        at = 0
        for size in table:
            packet += body[at:at + size]
            at += size
            if size < 255:
                yield packet
                packet = b''


def modes(setup):
    bit = lambda index: (setup[index // 8] >> (index % 8)) & 1
    end = len(setup) * 8
    while not bit(end - 1):
        end -= 1
    end -= 1
    # Each mode is 41 bits after a 6-bit count; read backwards.
    for count in range(64, 0, -1):
        start = end - count * 41
        if start - 6 < 7 * 8:
            continue
        stated = sum(bit(start - 6 + offset) << offset for offset in range(6)) + 1
        if stated == count:
            flags = [bit(start + mode * 41) for mode in range(count)]
            return flags
    raise SystemExit('no modes')


def page(serial, sequence, flags, granule, payload):
    table = bytearray()
    size = len(payload)
    while size >= 255:
        table.append(255)
        size -= 255
    table.append(size)
    head = bytearray(b'OggS\x00' + bytes([flags]) + struct.pack('<qIII', granule, serial, sequence, 0) + bytes([len(table)]))
    whole = head + table + payload
    struct.pack_into('<I', whole, 22, crc(whole))
    return bytes(whole)


source, target, shift = sys.argv[1], sys.argv[2], int(sys.argv[3])
data = open(source, 'rb').read()
serial = next(pages(data))[1]
final = max(struct.unpack_from('<q', data, at + 6)[0] for at in [i for i in range(len(data) - 4) if data[i:i + 4] == b'OggS'])
all_packets = list(packets(data))
identification, comments, setup = all_packets[:3]
sizes = (1 << (identification[28] & 0x0F), 1 << (identification[28] >> 4))
flags = modes(setup)
mode_bits = max(1, (len(flags) - 1).bit_length())
out = [page(serial, 0, 2, 0, identification), page(serial, 1, 0, 0, comments + b'')]
# The comment and setup headers on one page each is simplest.
out[1] = page(serial, 1, 0, 0, comments)
out.append(page(serial, 2, 0, 0, setup))
previous = 0
total = 0
audio = all_packets[3:]
sequence = 3
pending = []
for index, packet in enumerate(audio):
    mode = (packet[0] >> 1) & ((1 << mode_bits) - 1)
    size = sizes[flags[mode]]
    total += (previous + size) // 4 if previous else 0
    previous = size
    pending.append(packet)
    if index == 0:
        continue
    last = index == len(audio) - 1
    payload = b''.join(pending)
    # One packet a page (two on the first): laced as one would be.
    table = bytearray()
    for item in pending:
        size_left = len(item)
        while size_left >= 255:
            table.append(255)
            size_left -= 255
        table.append(size_left)
    head = bytearray(b'OggS\x00' + bytes([4 if last else 0]) + struct.pack('<qIII', (final if last else total) - shift, serial, sequence, 0) + bytes([len(table)]))
    whole = head + table + payload
    struct.pack_into('<I', whole, 22, crc(whole))
    out.append(bytes(whole))
    sequence += 1
    pending = []
open(target, 'wb').write(b''.join(out))
