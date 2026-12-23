#!/usr/bin/env python3
"""Generates src/io/pdf/render/standard.bin: the outlines that stand for
the 14 standard PDF fonts, which a PDF may use without holding them.

The faces are cut from Liberation Sans, Serif and Mono (metrically the same
as Helvetica, Times and Courier) and DejaVu Sans, for Symbol and Zapf
Dingbats. Liberation is under the SIL Open Font License 1.1, DejaVu under
the Bitstream Vera licence; both allow this, and DOCS/licenses/ has the texts.
Each face becomes a TrueType font of only the characters the standard fonts
have, without hinting, deflated. Pure Python; run by hand:

    scripts/gen-pdf-fonts.py <liberation directory> <DejaVuSans.ttf>

The file: a count, then for each face its deflated and inflated lengths
(32 bits, big end first), then the deflated faces in order: sans, sans bold,
serif, serif bold, serif italic, serif bold italic, mono, mono bold,
symbol, dingbats. The slanted sans and mono are the upright ones, leaned.
"""
import pathlib
import re
import struct
import sys
import zlib

ROOT = pathlib.Path(__file__).resolve().parent.parent


class Font:
    def __init__(self, path):
        self.data = pathlib.Path(path).read_bytes()
        count = struct.unpack(">H", self.data[4:6])[0]
        self.tables = {}
        for index in range(count):
            tag, _, offset, length = struct.unpack(">4sIII", self.data[12 + 16 * index : 28 + 16 * index])
            self.tables[tag.decode()] = self.data[offset : offset + length]
        self.units = struct.unpack(">H", self.tables["head"][18:20])[0]
        glyphs = struct.unpack(">H", self.tables["maxp"][4:6])[0]
        loca = self.tables["loca"]
        if struct.unpack(">h", self.tables["head"][50:52])[0]:
            self.loca = struct.unpack(f">{glyphs + 1}I", loca[: 4 * glyphs + 4])
        else:
            self.loca = [2 * at for at in struct.unpack(f">{glyphs + 1}H", loca[: 2 * glyphs + 2])]
        self.metrics = struct.unpack(">H", self.tables["hhea"][34:36])[0]
        self.map = self.characters()

    def characters(self):
        cmap = self.tables["cmap"]
        found = {}
        for index in range(struct.unpack(">H", cmap[2:4])[0]):
            platform, encoding, offset = struct.unpack(">HHI", cmap[4 + 8 * index : 12 + 8 * index])
            table = cmap[offset:]
            if (platform, encoding) != (3, 1) or struct.unpack(">H", table[:2])[0] != 4:
                continue
            segments = struct.unpack(">H", table[6:8])[0] // 2
            read = lambda at, kind="H": struct.unpack(f">{segments}{kind}", table[at : at + 2 * segments])
            ends, starts = read(14), read(16 + 2 * segments)
            deltas, ranges_at = read(16 + 4 * segments), 16 + 6 * segments
            ranges = read(ranges_at)
            for segment in range(segments):
                for code in range(starts[segment], min(ends[segment], 0xFFFE) + 1):
                    if ranges[segment]:
                        at = ranges_at + 2 * segment + ranges[segment] + 2 * (code - starts[segment])
                        glyph = struct.unpack(">H", table[at : at + 2])[0]
                        glyph = (glyph + deltas[segment]) & 0xFFFF if glyph else 0
                    else:
                        glyph = (code + deltas[segment]) & 0xFFFF
                    if glyph:
                        found[code] = glyph
        return found

    def advance(self, glyph):
        at = 4 * min(glyph, self.metrics - 1)
        return struct.unpack(">H", self.tables["hmtx"][at : at + 2])[0]

    def contours(self, glyph, depth=0):
        """The glyph's contours: lists of (x, y, on the curve)."""
        data = self.tables["glyf"][self.loca[glyph] : self.loca[glyph + 1]]
        if not data:
            return []
        count = struct.unpack(">h", data[:2])[0]
        if count >= 0:
            return self.simple(data, count)
        out, at = [], 10
        while True:
            flags, part = struct.unpack(">HH", data[at : at + 4])
            at += 4
            form = ">hh" if flags & 1 else ">bb"
            dx, dy = struct.unpack(form, data[at : at + struct.calcsize(form)])
            at += struct.calcsize(form)
            assert flags & 2, "a component placed by points"
            a, b, c, d = 1, 0, 0, 1
            fixed = lambda count: [value / 16384 for value in struct.unpack(f">{count}h", data[at : at + 2 * count])]
            if flags & 8:
                (a,), at = fixed(1), at + 2
                d = a
            elif flags & 0x40:
                (a, d), at = fixed(2), at + 4
            elif flags & 0x80:
                (a, b, c, d), at = fixed(4), at + 8
            for contour in self.contours(part, depth + 1):
                out.append([(round(a * x + c * y + dx), round(b * x + d * y + dy), on) for x, y, on in contour])
            if not flags & 0x20:
                return out

    def simple(self, data, count):
        ends = struct.unpack(f">{count}H", data[10 : 10 + 2 * count])
        at = 10 + 2 * count
        at += 2 + struct.unpack(">H", data[at : at + 2])[0]
        flags = []
        while len(flags) < ends[-1] + 1:
            flag = data[at]
            at += 1
            flags.append(flag)
            if flag & 8:
                flags += [flag] * data[at]
                at += 1
        axes = []
        for short, same in ((2, 16), (4, 32)):
            value, values = 0, []
            for flag in flags:
                if flag & short:
                    value += data[at] if flag & same else -data[at]
                    at += 1
                elif not flag & same:
                    value += struct.unpack(">h", data[at : at + 2])[0]
                    at += 2
                values.append(value)
            axes.append(values)
        out, start = [], 0
        for end in ends:
            out.append([(axes[0][i], axes[1][i], flags[i] & 1) for i in range(start, end + 1)])
            start = end + 1
        return out


# Characters the metrics list by codes no font has, and what they are.
ALIASES = {
    0x2329: 0x27E8, 0x232A: 0x27E9, 0xF6D9: 0xA9, 0xF6DA: 0xAE, 0xF6DB: 0x2122,
    0xF8E5: 0x203E, 0xF8E6: 0x23D0, 0xF8E7: 0x23AF, 0xF8E8: 0xAE, 0xF8E9: 0xA9, 0xF8EA: 0x2122,
    0xF8EB: 0x239B, 0xF8EC: 0x239C, 0xF8ED: 0x239D, 0xF8EE: 0x23A1, 0xF8EF: 0x23A2, 0xF8F0: 0x23A3,
    0xF8F1: 0x23A7, 0xF8F2: 0x23A8, 0xF8F3: 0x23A9, 0xF8F4: 0x23AA, 0xF8F5: 0x23AE, 0xF8F6: 0x239E,
    0xF8F7: 0x239F, 0xF8F8: 0x23A0, 0xF8F9: 0x23A4, 0xF8FA: 0x23A5, 0xF8FB: 0x23A6, 0xF8FC: 0x23AB,
    0xF8FD: 0x23AC, 0xF8FE: 0x23AD,
}
# Zapf Dingbats' ornamental brackets, which Unicode took in later.
ALIASES.update({0xF8D7 + step: 0x2768 + step for step in range(14)})


def packed(contours):
    """Contours as a simple glyph without instructions."""
    if not contours:
        return b""
    points = [point for contour in contours for point in contour]
    xs, ys = [p[0] for p in points], [p[1] for p in points]
    head = struct.pack(">hhhhh", len(contours), min(xs), min(ys), max(xs), max(ys))
    ends, total = [], -1
    for contour in contours:
        total += len(contour)
        ends.append(total)
    flags, across, up = [], b"", b""
    before = (0, 0)
    for x, y, on in points:
        flag = on
        for delta, short, same, axis in ((x - before[0], 2, 16, 0), (y - before[1], 4, 32, 1)):
            if delta == 0:
                flag |= same
                part = b""
            elif -256 < delta < 256:
                flag |= short | (same if delta > 0 else 0)
                part = bytes([abs(delta)])
            else:
                part = struct.pack(">h", delta)
            if axis == 0:
                across += part
            else:
                up += part
        before = (x, y)
        flags.append(flag)
    run, at = b"", 0
    while at < len(flags):
        repeats = 0
        while at + repeats + 1 < len(flags) and flags[at + repeats + 1] == flags[at] and repeats < 255:
            repeats += 1
        run += bytes([flags[at] | 8, repeats]) if repeats > 1 else bytes([flags[at]]) * (repeats + 1)
        at += repeats + 1
    glyph = head + struct.pack(f">{len(ends)}H", *ends) + b"\0\0" + run + across + up
    return glyph + b"\0" * (-len(glyph) % 2)


def face(characters, sources):
    """A TrueType font of `characters`, each from the first source with it."""
    glyphs, advances, codes, missing = [b""], [1024], [], []
    for code in sorted(characters):
        drawn = ALIASES.get(code, code)
        font = next((font for font in sources if drawn in font.map), None)
        if font is None:
            missing.append(code)
            continue
        assert font.units == 2048
        glyph = font.map[drawn]
        codes.append(code)
        glyphs.append(packed(font.contours(glyph)))
        advances.append(font.advance(glyph))
    if missing:
        print("not in the sources:", " ".join(f"U+{code:04X}" for code in missing), file=sys.stderr)
    glyf, loca = b"".join(glyphs), [0]
    for glyph in glyphs:
        loca.append(loca[-1] + len(glyph))
    # Runs of characters in a row are runs of glyphs in a row.
    segments = []
    for index, code in enumerate(codes):
        if segments and segments[-1][1] == code - 1:
            segments[-1][1] = code
        else:
            segments.append([code, code, index + 1 - code])
    segments.append([0xFFFF, 0xFFFF, 1])
    count = len(segments)
    table = struct.pack(">HHHHHHH", 4, 16 + 8 * count, 0, 2 * count, 0, 0, 0)
    table += b"".join(struct.pack(">H", segment[1]) for segment in segments) + b"\0\0"
    table += b"".join(struct.pack(">H", segment[0]) for segment in segments)
    table += b"".join(struct.pack(">H", segment[2] & 0xFFFF) for segment in segments)
    table += b"\0\0" * count
    head = bytearray(54)
    struct.pack_into(">H", head, 18, 2048)
    tables = {
        "cmap": struct.pack(">HHHHI", 0, 1, 3, 1, 12) + table,
        "glyf": glyf,
        "head": bytes(head),
        "hhea": bytes(34) + struct.pack(">H", len(glyphs)),
        "hmtx": b"".join(struct.pack(">Hh", advance, 0) for advance in advances),
        "loca": struct.pack(f">{len(loca)}H", *(at // 2 for at in loca)),
        "maxp": struct.pack(">IH", 0x10000, len(glyphs)),
    }
    out = struct.pack(">IHHHH", 0x10000, len(tables), 0, 0, 0)
    offset, body = 12 + 16 * len(tables), b""
    for tag, data in sorted(tables.items()):
        out += struct.pack(">4sIII", tag.encode(), 0, offset + len(body), len(data))
        body += data + b"\0" * (-len(data) % 4)
    return out + body


def characters_of(name):
    """The characters a standard font's metrics list (src/io/pdf/tables.rs)."""
    text = (ROOT / "src/io/pdf/tables.rs").read_text()
    start = text.index(f"pub static {name}: Widths")
    body = text[start : text.index("};", start)]
    return {int(code, 0) for code in re.findall(r"\((0x[0-9A-Fa-f]+|\d+),", body) if int(code, 0) >= 0x20}


def dingbats():
    """The characters Zapf Dingbats' codes stand for."""
    text = (ROOT / "src/io/pdf/tables.rs").read_text()
    start = text.index("= [", text.index("pub static ZAPF_DINGBATS:"))
    codes = {int(code) for code in re.findall(r"\d+", text[start : text.index("];", start)])}
    return {code for code in codes if code == 0x20 or code > 0xFF}


def main():
    liberation, dejavu = pathlib.Path(sys.argv[1]), Font(sys.argv[2])
    named = lambda name: Font(next(liberation.rglob(f"Liberation{name}.ttf")))
    text = characters_of("HELVETICA") | set(range(0x20, 0x7F)) | set(range(0xA0, 0x100))
    faces = [
        face(text, [named(name), dejavu])
        for name in (
            "Sans-Regular", "Sans-Bold", "Serif-Regular", "Serif-Bold",
            "Serif-Italic", "Serif-BoldItalic", "Mono-Regular", "Mono-Bold",
        )
    ]
    faces.append(face(characters_of("SYMBOL_WIDTHS"), [named("Serif-Regular"), dejavu]))
    faces.append(face(dingbats(), [dejavu]))
    packed_faces = []
    for data in faces:
        squeeze = zlib.compressobj(9, zlib.DEFLATED, -15)
        packed_faces.append(squeeze.compress(data) + squeeze.flush())
    out = struct.pack(">I", len(faces))
    for data, small in zip(faces, packed_faces):
        out += struct.pack(">II", len(small), len(data))
    out += b"".join(packed_faces)
    (ROOT / "src/io/pdf/render/standard.bin").write_bytes(out)
    print(len(out), "bytes")


main()
