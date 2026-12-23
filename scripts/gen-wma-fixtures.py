#!/usr/bin/env python3
"""Makes tests/fixtures/wma/: Windows Media Audio files and what ffmpeg
decodes them to. The fixtures are committed; run this only to add a case,
and review the diff. Needs ffmpeg. Run it from the repository root.

Two kinds of file:

- What ffmpeg's encoders write (`ffmpeg-*`): a frame a packet, all blocks
  of one length, scale factors.
- What they never write, made here bit by bit from pseudo-random choices
  (`made-*`): the bit reservoir with frames over several packets, short
  blocks, line spectral pairs, noise bands, escaped levels, middle/side
  stereo with one channel uncoded, and the ways ASF stores objects (in
  pieces, several to a packet, compressed payloads, spread, a Simple
  Index, tags and a picture). It is noise to the ear, but every bit of it
  has a meaning, and ffmpeg's decoder is the reference for it.

Each `.ref` holds every 13th frame of ffmpeg's output, as 32-bit floats.
ffmpeg drops two frames' worth from the start where one is right, so its
first frame is one codec frame into the sound. Files ffmpeg is known to
decode otherwise (DOCS/formats/wma.md) have no `.ref`.
"""

import math
import os
import random
import re
import struct
import subprocess

OUT = "tests/fixtures/wma"
THINNED = 13
CRITICAL = [100, 200, 300, 400, 510, 630, 770, 920, 1080, 1270, 1480, 1720, 2000, 2320, 2700,
            3150, 3700, 4400, 5300, 6400, 7700, 9500, 12000, 15500, 24500]


def table(path, name):
    with open(path, encoding="utf-8") as source:
        text = source.read()
    found = re.search(r"\b" + name + r": [^=]*= &?\[(.*?)\n\];", text, re.S)
    return found.group(1)


def numbers(text):
    return [int(value, 0) for value in re.findall(r"0x[0-9a-fA-F_]+|\d+", text.replace("_", ""))]


TABLES = "src/io/wma/tables.rs"


def codes(name):
    """symbol -> (code, length)"""
    found, reached = {}, 0
    for word in numbers(table(TABLES, name)):
        length = word & 31
        found[word >> 5] = (reached >> (32 - length), length)
        reached += 1 << (32 - length)
    return found


def coefficient_codes(index):
    symbols = {}
    symbol = 2
    for level, runs in enumerate(numbers(table(TABLES, f"RUNS_{index}")), 1):
        for run in range(runs):
            symbols[(run, level)] = symbol
            symbol += 1
    return codes(f"COEFFICIENTS_{index}"), symbols


COEFFICIENTS = [coefficient_codes(index) for index in range(6)]
NOISE_GAINS = codes("NOISE_GAINS")
SCALE = list(zip(numbers(table("src/io/aac/tables.rs", "SCALEFACTOR_CODES")),
                 numbers(table("src/io/aac/tables.rs", "SCALEFACTOR_BITS"))))


class Bits:
    def __init__(self):
        self.bits = []

    def write(self, value, count):
        self.bits.extend(value >> shift & 1 for shift in range(count - 1, -1, -1))

    def code(self, code):
        self.write(*code)

    def align(self):
        while len(self.bits) % 8:
            self.bits.append(0)


def packed(bits, size):
    bits = bits + [0] * (size * 8 - len(bits))
    return bytes(sum(bit << (7 - at) for at, bit in enumerate(bits[start:start + 8]))
                 for start in range(0, len(bits), 8))


class Stream:
    """The parameters of a stream, as src/io/wma/setup.rs has them."""

    def __init__(self, version, rate, channels, bit_rate, flags, packet):
        self.version, self.rate, self.channels = version, rate, channels
        self.bytes_per_second = bit_rate // 8
        bit_rate = self.bytes_per_second * 8
        self.flags, self.packet = flags, packet
        self.frame_bits = 9 if rate <= 16000 else 10 if rate <= 22050 or (rate <= 32000 and version == 1) else 11
        self.frame = 1 << self.frame_bits
        self.variable = bool(flags & 4)
        self.reservoir = bool(flags & 2)
        self.sizes = 1
        self.size_bits = 0
        if self.variable:
            stated = (flags >> 3 & 3) + 1 + (2 if bit_rate / channels >= 32000 else 0)
            self.sizes = min(stated, self.frame_bits - 7) + 1
            self.size_bits = int(math.log2(max(self.sizes - 1, 1))) + 1
        density = bit_rate / (channels * rate)
        shared = density * 1.6 if channels == 2 else density
        self.offset_bits = int(math.log2(max(int(density * self.frame / 8 + 0.5), 1))) + 5
        # Only the rates the cases below use.
        self.edge = {
            44100: None if shared >= 0.61 else 0.4,
            22050: None if shared >= 1.16 else 0.7 if shared >= 0.72 else 0.6,
            16000: 0.5 if density > 0.5 else 0.3,
        }[rate]
        self.books = 4
        if rate >= 32000:
            self.books = 0 if shared < 0.72 else 2 if shared < 1.16 else 4
        self.first = 3 if version == 1 else 0

    def bands(self, shift):
        length = self.frame >> shift
        rows = None
        if self.version == 2 and length <= 512 and self.rate >= 22050:
            rows = re.findall(r"&\[([^\]]*)\]", table(TABLES, f"BANDS_{self.rate}"))
        if rows:
            return numbers(rows[int(math.log2(length)) - 7])
        widths, reached = [], 0
        for edge in CRITICAL:
            if self.version == 1:
                position = (2 * length * edge + self.rate // 2) // self.rate
            else:
                position = (2 * length * edge + 2 * self.rate) // (4 * self.rate) * 4
            position = min(position, length)
            if position > reached:
                widths.append(position - reached)
            reached = position
            if reached == length:
                return widths

    def end(self, shift):
        return (self.frame - self.frame * 9 // 100) >> shift

    def high(self, shift):
        length = self.frame >> shift
        start = int(2 * length * self.rate * 0.5 * self.edge / self.rate + 0.5)
        found, position = [], 0
        for width in self.bands(shift):
            begin = max(position, start)
            position += width
            finish = min(position, self.end(shift))
            if finish > begin:
                found.append(finish - begin)
        return found

    def format(self):
        extra = struct.pack("<HH", 0, self.flags) if self.version == 1 else \
            struct.pack("<IHI", 0, self.flags, 0)
        return struct.pack("<HHIIHHH", 0x015F + self.version, self.channels, self.rate,
                           self.bytes_per_second, self.packet, 16, len(extra)) + extra


class Writer:
    """Frames of pseudo-random choices, all of them sound."""

    def __init__(self, stream, seed, uncoded=True, sparse=2.5):
        self.stream = stream
        self.random = random.Random(seed)
        # With noise, ffmpeg's runs on only over coded channels and ours
        # over all: such streams code every channel.
        self.uncoded = uncoded and stream.edge is None
        self.envelope = None
        # The mean run of zeros between coefficients.
        self.sparse = sparse

    def frame_sizes(self):
        """The blocks of a frame, as shifts."""
        if not self.stream.variable:
            return [0]
        sizes, left = [], self.stream.frame
        while left:
            shift = 0 if left == self.stream.frame and self.random.random() < 0.5 else \
                self.random.randrange(self.stream.sizes)
            if self.stream.frame >> shift <= left:
                sizes.append(shift)
                left -= self.stream.frame >> shift
        return sizes

    def levels(self, bits, count, book, gain):
        """`count` coefficients, most of them small, the rest nothing."""
        words, symbols = COEFFICIENTS[book]
        # Escapes past what a gain of its size can say would not be real.
        level_bits = 13 if gain < 15 else 12 if gain < 32 else 11 if gain < 40 else 10 if gain < 45 else 9
        at = 0
        while True:
            run = int(self.random.expovariate(1 / self.sparse))
            if self.random.random() < 0.02:
                run += self.random.randrange(60)
            if at + run >= count or self.random.random() < 0.01:
                bits.code(words[1])
                return
            level = 1 + int(self.random.expovariate(0.9))
            if self.random.random() < 0.01:
                level = self.random.randrange(1, 60)
            if (run, level) in symbols:
                bits.code(words[symbols[(run, level)]])
            else:
                bits.code(words[0])
                bits.write(level, level_bits)
                bits.write(run, self.stream.frame_bits)
            bits.write(self.random.randrange(2), 1)
            at += run + 1
            if at == count:
                return

    def block(self, bits, shift):
        stream, choose = self.stream, self.random
        joint = 0
        if stream.channels == 2:
            joint = choose.randrange(2)
            bits.write(joint, 1)
        coded = [not self.uncoded or choose.random() < 0.85 for _ in range(stream.channels)]
        for channel in coded:
            bits.write(int(channel), 1)
        if not any(coded):
            return
        gain = choose.randrange(82, 94) if choose.random() < 0.9 else choose.randrange(8, 60)
        bits.write(gain - 1, 7)
        counts = [stream.end(shift) - stream.first] * stream.channels
        if stream.edge is not None:
            widths = stream.high(shift)
            noisy = [[choose.random() < 0.6 for _ in widths] for _ in range(stream.channels)]
            for channel in range(stream.channels):
                for band, width in zip(noisy[channel], widths):
                    bits.write(int(band), 1)
                    counts[channel] -= width if band else 0
            for channel in range(stream.channels):
                before = None
                for band in noisy[channel]:
                    if not band:
                        continue
                    if before is None:
                        before = choose.randrange(60, 80)
                        bits.write(before + 19, 7)
                    else:
                        change = max(-18, min(18, choose.randrange(-6, 7)))
                        if not 50 <= before + change <= 85:
                            change = 0
                        bits.code(NOISE_GAINS[change + 18])
                        before += change
        # A short block may keep the envelope of one as short or longer:
        # only where every channel coded now had one.
        kept = self.envelope is not None and self.envelope <= shift and not self.uncoded
        fresh = shift == 0 or not kept or choose.random() < 0.5
        if shift != 0:
            bits.write(int(fresh), 1)
        if fresh:
            self.envelope = shift
            for channel in range(stream.channels):
                if not coded[channel]:
                    continue
                if stream.flags & 1:
                    factor = 36
                    for index, _ in enumerate(stream.bands(shift)):
                        if index == 0 and stream.version == 1:
                            factor = choose.randrange(20, 36)
                            bits.write(factor - 10, 5)
                            continue
                        change = choose.randrange(-6, 7)
                        if not 10 <= factor + change <= 40:
                            change = 0
                        factor += change
                        bits.code(SCALE[change + 60])
                else:
                    for index in range(10):
                        bits.write(choose.randrange(8 if index in (0, 8, 9) else 16),
                                   3 if index in (0, 8, 9) else 4)
        for channel in range(stream.channels):
            if coded[channel]:
                book = stream.books + (1 if joint and channel == 1 else 0)
                self.levels(bits, counts[channel], book, gain)
            if stream.version == 1 and stream.channels == 2:
                bits.align()

    def packets(self, frames):
        """The packets of `frames` frames, and the time of each in frames."""
        stream = self.stream
        plan = [self.frame_sizes() for _ in range(frames + 1)]
        flat = [shift for sizes in plan for shift in sizes]
        limit = stream.packet * 8
        packets, times = [], []
        done = 0
        place = 0
        tail = []

        def frame(first):
            nonlocal done, place
            bits = Bits()
            sizes = plan[done]
            for index, shift in enumerate(sizes):
                if stream.variable:
                    if first and index == 0:
                        bits.write(flat[place - 1] if place else shift, stream.size_bits)
                        bits.write(shift, stream.size_bits)
                    bits.write(flat[place + 1], stream.size_bits)
                self.block(bits, shift)
                place += 1
            done += 1
            return bits.bits

        if not stream.reservoir:
            while done < frames:
                bits = frame(True)
                if len(bits) > limit:
                    raise SystemExit(f"a frame of {len(bits)} bits is more than a packet of {limit}")
                times.append(len(packets))
                packets.append(packed(bits, stream.packet))
            return packets, times
        number = 0
        while done < frames or tail:
            head = Bits()
            head.write(number % 16, 4)
            times.append(max(done - 1, 0))
            number += 1
            if len(tail) > limit - 8 - stream.offset_bits:
                # The middle of a frame: no frame starts here.
                head.write(0, 4)
                body, tail = tail[:limit - 8], tail[limit - 8:]
                packets.append(packed(head.bits + body, stream.packet))
                continue
            body, offset, tail, started = tail, len(tail), [], 0
            while done < frames and 8 + stream.offset_bits + len(body) < limit:
                if started == 15:
                    raise SystemExit("more frames to a packet than its header can count")
                body = body + frame(started == 0)
                started += 1
            if started == 0:
                # The last frame ends in this packet: one more, of nothing,
                # starts so that it is seen to.
                started = 1
            head.write(started, 4)
            head.write(offset, stream.offset_bits)
            if offset >= 1 << stream.offset_bits:
                raise SystemExit(f"{offset} bits run on, more than the packet can say: make it sparser")
            whole = head.bits + body
            packets.append(packed(whole[:limit], stream.packet))
            tail = whole[limit:]
        return packets, times


def guid(text):
    a, b, c, d, e = text.split("-")
    return struct.pack("<IHH", int(a, 16), int(b, 16), int(c, 16)) + bytes.fromhex(d + e)


def asf_object(name, held):
    return guid(name) + struct.pack("<Q", len(held) + 24) + held


def utf16(text):
    return text.encode("utf-16-le") + b"\0\0"


PREROLL = 1579


def file_of(stream, packets, times, seconds, spread=None, compressed=False, piece=None,
            index=False, tags=False, video=False, encrypted=False):
    """An ASF file of the codec's packets, one to a media object unless
    `spread` weaves (rows, chunk bytes) several into each."""
    objects = list(packets)
    if spread:
        rows, chunk = spread
        columns = stream.packet // chunk
        objects, whole = [], b"".join(packets)
        size = rows * stream.packet
        whole += b"\0" * (-len(whole) % size)
        for start in range(0, len(whole), size):
            plain = whole[start:start + size]
            woven = bytearray(size)
            for place in range(rows * columns):
                row, column = place % rows, place // rows
                at = (row * columns + column) * chunk
                woven[at:at + chunk] = plain[place * chunk:place * chunk + chunk]
            objects.append(bytes(woven))
        times = times[::rows]
    ticks = [PREROLL + round(time * stream.frame * 1000 / stream.rate) for time in times]
    payloads = []
    for number, (held, time) in enumerate(zip(objects, ticks)):
        step = piece or len(held)
        for start in range(0, len(held), step):
            payloads.append((number, start, len(held), time, held[start:start + step]))
    data = []
    if compressed:
        # Several objects of 255 bytes at most to a payload.
        apart = ticks[1] - ticks[0]
        for start in range(0, len(objects), 3):
            group = objects[start:start + 3]
            held = b"".join(bytes([len(part)]) + part for part in group)
            data.append(bytes([0x82, 0, 0, 0x11, 0x5D, 0, 0]) + struct.pack("<IH", ticks[start], 0)
                        + bytes([0x81]) + bytes([0x81, start % 256]) + struct.pack("<IB", ticks[start], 1)
                        + bytes([apart]) + struct.pack("<H", len(held)) + held)
    elif piece:
        # Three pieces to a data packet, with a video stream's between.
        for start in range(0, len(payloads), 3):
            group = payloads[start:start + 3]
            packet = bytes([0x82, 0, 0, 0x11, 0x5D]) + struct.pack("<H", 0) + struct.pack("<IH", group[0][3], 0)
            packet += bytes([0x80 | len(group) + (1 if video else 0)])
            for place, (number, offset, size, time, held) in enumerate(group):
                packet += bytes([0x81, number % 256]) + struct.pack("<IBII", offset, 8, size, time)
                packet += struct.pack("<H", len(held)) + held
                if place == 0 and video:
                    packet += bytes([0x82, start % 256]) + struct.pack("<IBII", 0, 8, 5, time)
                    packet += struct.pack("<H", 5) + b"video"
            data.append(packet)
    else:
        for number, offset, size, time, held in payloads:
            data.append(bytes([0x82, 0, 0, 0x10, 0x5D, 0, 0]) + struct.pack("<IH", time, 0)
                        + bytes([0x81, number % 256]) + struct.pack("<IBII", offset, 8, size, time) + held)
    size = max(map(len, data)) + 7
    filled = []
    for packet in data:
        left = size - len(packet)
        filled.append(packet[:5] + struct.pack("<H", left) + packet[7:] + b"\0" * left)
    body = b"".join(filled)

    play = round(seconds * 1e7) + PREROLL * 10000
    flags = 2
    properties = lambda total: asf_object("8CABDCA1-A947-11CF-8EE4-00C00C205365", bytes(16) + struct.pack(
        "<QQQQQQIIII", total, 0, len(filled), play, play, PREROLL, flags, size, size,
        stream.bytes_per_second * 8))
    form = stream.format()
    correction = "20FB5700-5B55-11CF-A8FD-00805F5C442B"
    correction_data = b""
    if spread:
        correction = "BFC3CD50-618F-11CF-8BB2-00AA00B4E220"
        correction_data = struct.pack("<BHHHB", spread[0], stream.packet, spread[1], 1, 0)
    audio = asf_object("B7DC0791-A9B7-11CF-8EE6-00C00C205365",
                       guid("F8699E40-5B4D-11CF-A8FD-00805F5C442B") + guid(correction)
                       + struct.pack("<QIIHI", 0, len(form), len(correction_data),
                                     1 | (0x8000 if encrypted else 0), 0)
                       + form + correction_data)
    header = [audio]
    if video:
        picture = struct.pack("<IIBH", 16, 16, 2, 40) + struct.pack(
            "<IiiHH4sIiiII", 40, 16, 16, 1, 24, b"WMV3", 0, 0, 0, 0, 0)
        header.append(asf_object("B7DC0791-A9B7-11CF-8EE6-00C00C205365",
                                 guid("BC19EFC0-5B4D-11CF-A8FD-00805F5C442B")
                                 + guid("20FB5700-5B55-11CF-A8FD-00805F5C442B")
                                 + struct.pack("<QIIHI", 0, len(picture), 0, 2, 0) + picture))
    if encrypted:
        header.append(asf_object("2211B3FB-BD23-11D2-B4B7-00A0C955FC6E", struct.pack("<IIII", 0, 0, 0, 0)))
    if tags:
        fields = [utf16("A Made Song"), utf16("Nobody"), utf16("Public Domain"), utf16(""), utf16("")]
        header.append(asf_object("75B22633-668E-11CF-A6D9-00AA0062CE6C",
                                 struct.pack("<5H", *map(len, fields)) + b"".join(fields)))
        # An eight pixel PNG's first bytes are enough of a picture.
        cover = b"\x89PNG\r\n\x1a\n" + struct.pack(">I4sIIBBBBB", 13, b"IHDR", 8, 8, 8, 2, 0, 0, 0)
        art = struct.pack("<BI", 3, len(cover)) + utf16("image/png") + utf16("Cover") + cover
        entries = [("WM/AlbumTitle", 0, utf16("Fixtures")), ("WM/TrackNumber", 3, struct.pack("<I", 7)),
                   ("WM/Year", 0, utf16("2002")), ("WM/Genre", 0, utf16("Noise")),
                   ("WM/AlbumArtist", 0, utf16("Ünïcode 音")), ("IsVBR", 2, struct.pack("<I", 0)),
                   ("WMFSDKVersion", 0, utf16("9.00")), ("WM/Picture", 1, art)]
        held = struct.pack("<H", len(entries))
        for name, kind, value in entries:
            name = utf16(name)
            held += struct.pack("<H", len(name)) + name + struct.pack("<HH", kind, len(value)) + value
        header.append(asf_object("D2D0A440-E307-11D2-97F0-00A0C95EA850", held))
    header.append(asf_object("5FBF03B5-A92E-11CF-8EE3-00C00C205365",
                             guid("ABD3D211-A9BA-11CF-8EE6-00C00C205365") + struct.pack("<HI", 6, 0)))
    after = b""
    if index:
        interval = 10_000_000 // 4
        entries = []
        for step in range(math.ceil(play / interval)):
            time = step * interval / 10000
            entries.append(max([at for at, tick in enumerate(ticks) if tick <= time], default=0))
        after = asf_object("33000890-E5B1-11CF-89F4-00A0C90349CB",
                           bytes(16) + struct.pack("<QII", interval, 1, len(entries))
                           + b"".join(struct.pack("<IH", entry, 1) for entry in entries))
    head_size = 30 + len(properties(0)) + sum(map(len, header))
    data_size = 50 + len(body)
    head = properties(head_size + data_size + len(after)) + b"".join(header)
    return (guid("75B22630-668E-11CF-A6D9-00AA0062CE6C") + struct.pack("<QIBB", head_size, len(header) + 1, 1, 2)
            + head + guid("75B22636-668E-11CF-A6D9-00AA0062CE6C")
            + struct.pack("<Q", data_size) + bytes(16) + struct.pack("<QH", len(filled), 0x0101) + body + after)


def ffmpeg(*arguments):
    return subprocess.run(["ffmpeg", "-v", "error", "-y", *arguments], check=True, capture_output=True)


def reference(name, channels):
    path = f"{OUT}/{name}.wma"
    ran = ffmpeg("-i", path, "-map", "0:a:0", "-c:a", "pcm_f32le", "-f", "f32le", "-")
    if ran.stderr:
        print(f"{name}: ffmpeg says: {ran.stderr.decode().splitlines()[0]}")
    size = 4 * channels
    frames = [ran.stdout[at:at + size] for at in range(0, len(ran.stdout), size)]
    with open(f"{OUT}/{name}.ref", "wb") as output:
        output.write(b"".join(frames[::THINNED]))
    return len(frames)


def made(name, stream, frames, seed, checked=True, uncoded=True, sparse=2.5, **stored):
    packets, times = Writer(stream, seed, uncoded, sparse).packets(frames)
    if stream.reservoir:
        # The last frame begun is never seen to: no packet follows.
        frames = sum(packet[0] & 15 for packet in packets) - 1
    seconds = stored.pop("seconds", frames * stream.frame / stream.rate)
    with open(f"{OUT}/{name}.wma", "wb") as output:
        output.write(file_of(stream, packets, times, seconds, **stored))
    told = reference(name, stream.channels) if checked else "no reference"
    print(f"{name}: {len(packets)} packets of {stream.packet}, ffmpeg: {told}")


def main():
    os.makedirs(OUT, exist_ok=True)
    # Two tones, a sweep and bursts of noise, different left and right.
    source = ("aevalsrc='0.3*sin(2*PI*440*t)+0.1*sin(2*PI*(900+2000*t)*t)+0.2*(random(0)-0.5)*gt(mod(t,0.3),0.2)"
              "|0.25*sin(2*PI*554*t)+0.2*(random(1)-0.5)*gt(mod(t,0.4),0.3)':s={}:d=0.6")
    quiet = ["-map_metadata", "-1", "-fflags", "+bitexact", "-flags:a", "+bitexact"]
    for version, rate, channels, kilobits in [
            (1, 44100, 2, 128), (1, 22050, 1, 32), (2, 44100, 2, 128), (2, 48000, 2, 64),
            (2, 32000, 1, 48), (2, 16000, 1, 24), (2, 8000, 1, 24)]:
        name = f"ffmpeg-v{version}-{rate}-{channels}-{kilobits}k"
        ffmpeg("-f", "lavfi", "-i", source.format(rate), *quiet, "-ac", str(channels),
               "-c:a", f"wmav{version}", "-b:a", f"{kilobits}k", f"{OUT}/{name}.wma")
        reference(name, channels)
    # Version, rate, channels, bits a second, flags (1 scale factors, 2 the
    # reservoir, 4 short blocks, 8 and 16 how short), bytes a packet.
    made("made-reservoir-short", Stream(2, 44100, 2, 128000, 0x0F, 2400), 40, 1, tags=True)
    made("made-noise-short", Stream(2, 44100, 1, 20000, 0x1F, 900), 36, 2, piece=300, video=True)
    made("made-noise-stereo", Stream(2, 22050, 2, 31000, 0x0F, 744), 40, 3, uncoded=False, index=True, sparse=6)
    made("made-pairs", Stream(2, 22050, 2, 40000, 0x02, 1100), 24, 4)
    made("made-pairs-v1", Stream(1, 16000, 1, 16000, 0x00, 240), 40, 5, compressed=True)
    made("made-spread-v1", Stream(1, 16000, 1, 16000, 0x01, 256), 40, 6, spread=(5, 64))
    # Not compared with ffmpeg, which takes these otherwise.
    made("made-pairs-short", Stream(2, 22050, 2, 40000, 0x0E, 900), 30, 7, checked=False)
    made("made-long-frames", Stream(2, 44100, 2, 128000, 0x0F, 160), 12, 8, checked=False)
    made("made-one-packet", Stream(2, 44100, 2, 128000, 0x0F, 6000), 12, 8, checked=False)
    made("made-encrypted", Stream(2, 44100, 2, 128000, 0x0F, 2400), 2, 9, checked=False, encrypted=True)


main()
