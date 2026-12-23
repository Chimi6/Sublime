#!/usr/bin/env python3
"""Generates tests/fixtures/pdf/render/: small PDFs whose one picture is in
each of the codings scans and print files use, and encrypted ones. Every
picture is one of two whose pixels tests/pdf_render.rs works out itself, so
what was decoded is known. Needs Pillow (with libtiff and OpenJPEG) and qpdf;
the JBIG2 data is coded here, by ITU-T T.88. Run by hand:

    scripts/gen-pdf-render-fixtures.py
"""
import io
import pathlib
import struct
import subprocess
import tempfile

from PIL import Image

OUT = pathlib.Path(__file__).resolve().parent.parent / "tests/fixtures/pdf/render"
WIDE, HIGH = 61, 47


def ink(x, y):
    """Whether a pixel of the black and white picture is black."""
    return int((x * x + 3 * y * y) // 97 % 3 == 0)


def color(x, y):
    return (x * 4, y * 5, (x ^ y) * 4)


def pdf(dictionary, data, extra=(), wide=WIDE, high=HIGH):
    """A page drawn over by one image; `extra` objects from number 6 on."""
    content = b"q %d 0 0 %d 0 0 cm /I Do Q" % (wide, high)
    objects = [
        b"<</Type/Catalog/Pages 2 0 R>>",
        b"<</Type/Pages/Kids[3 0 R]/Count 1>>",
        b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 %d %d]/Contents 4 0 R/Resources<</XObject<</I 5 0 R>>>>>>" % (wide, high),
        b"<</Length %d>>stream\n" % len(content) + content + b"\nendstream",
        b"<</Type/XObject/Subtype/Image/Width %d/Height %d%s/Length %d>>stream\n" % (wide, high, dictionary, len(data)) + data + b"\nendstream",
        *extra,
    ]
    out = bytearray(b"%PDF-1.7\n")
    places = []
    for number, body in enumerate(objects, 1):
        places.append(len(out))
        out += b"%d 0 obj\n" % number + body + b"\nendobj\n"
    start = len(out)
    out += b"xref\n0 %d\n0000000000 65535 f \n" % (len(objects) + 1)
    out += b"".join(b"%010d 00000 n \n" % place for place in places)
    out += b"trailer\n<</Size %d/Root 1 0 R/ID[<%s><%s>]>>\nstartxref\n%d\n%%%%EOF\n" % (len(objects) + 1, b"ab" * 16, b"ab" * 16, start)
    return bytes(out)


# Fax: libtiff's strips are the bare codes, a set bit coded as black.
def fax(compression, options):
    picture = Image.new("1", (WIDE, HIGH))
    for y in range(HIGH):
        for x in range(WIDE):
            picture.putpixel((x, y), ink(x, y))
    with tempfile.TemporaryDirectory() as folder:
        path = pathlib.Path(folder) / "fax.tif"
        picture.save(path, compression=compression, tiffinfo={278: HIGH, **options})
        data = path.read_bytes()
        tags = Image.open(path).tag_v2
        assert len(tags[273]) == 1 and tags.get(266, 1) == 1
        return data[tags[273][0] : tags[273][0] + tags[279][0]]


# The MQ coder (T.88 annex E, the flowcharts for encoding).
STATES = [
    (0x5601, 1, 1, 1), (0x3401, 2, 6, 0), (0x1801, 3, 9, 0), (0x0AC1, 4, 12, 0), (0x0521, 5, 29, 0), (0x0221, 38, 33, 0),
    (0x5601, 7, 6, 1), (0x5401, 8, 14, 0), (0x4801, 9, 14, 0), (0x3801, 10, 14, 0), (0x3001, 11, 17, 0), (0x2401, 12, 18, 0),
    (0x1C01, 13, 20, 0), (0x1601, 29, 21, 0), (0x5601, 15, 14, 1), (0x5401, 16, 14, 0), (0x5101, 17, 15, 0), (0x4801, 18, 16, 0),
    (0x3801, 19, 17, 0), (0x3401, 20, 18, 0), (0x3001, 21, 19, 0), (0x2801, 22, 19, 0), (0x2401, 23, 20, 0), (0x2201, 24, 21, 0),
    (0x1C01, 25, 22, 0), (0x1801, 26, 23, 0), (0x1601, 27, 24, 0), (0x1401, 28, 25, 0), (0x1201, 29, 26, 0), (0x1101, 30, 27, 0),
    (0x0AC1, 31, 28, 0), (0x09C1, 32, 29, 0), (0x08A1, 33, 30, 0), (0x0521, 34, 31, 0), (0x0441, 35, 32, 0), (0x02A1, 36, 33, 0),
    (0x0221, 37, 34, 0), (0x0141, 38, 35, 0), (0x0111, 39, 36, 0), (0x0085, 40, 37, 0), (0x0049, 41, 38, 0), (0x0025, 42, 39, 0),
    (0x0015, 43, 40, 0), (0x0009, 44, 41, 0), (0x0005, 45, 42, 0), (0x0001, 45, 43, 0), (0x5601, 46, 46, 0),
]


class Coder:
    def __init__(self):
        self.range, self.code, self.count = 0x8000, 0, 12
        self.out = bytearray(b"\0")
        self.contexts = {}

    def byte(self):
        if self.out[-1] == 0xFF:
            self.out.append(self.code >> 20 & 0xFF)
            self.code &= 0xFFFFF
            self.count = 7
            return
        if self.code >= 0x8000000:
            self.out[-1] += 1
            if self.out[-1] == 0xFF:
                self.code &= 0x7FFFFFF
                self.out.append(self.code >> 20 & 0xFF)
                self.code &= 0xFFFFF
                self.count = 7
                return
        self.out.append(self.code >> 19 & 0xFF)
        self.code &= 0x7FFFF
        self.count = 8

    def bit(self, context, bit):
        state, more = self.contexts.get(context, (0, 0))
        estimate, if_more, if_less, switches = STATES[state]
        self.range -= estimate
        if bit == more:
            if self.range & 0x8000:
                self.code += estimate
                return
            if self.range < estimate:
                self.range = estimate
            else:
                self.code += estimate
            state = if_more
        else:
            if self.range < estimate:
                self.code += estimate
            else:
                self.range = estimate
            if switches:
                more = 1 - more
            state = if_less
        self.contexts[context] = (state, more)
        while True:
            self.range = self.range << 1 & 0xFFFF
            self.code <<= 1
            self.count -= 1
            if self.count == 0:
                self.byte()
            if self.range & 0x8000:
                return

    def integer(self, kind, value):
        """Annex A.2; `None` is the out-of-band mark."""
        before = 1

        def bit(value):
            nonlocal before
            self.bit((kind, before), value)
            before = before << 1 | value if before < 256 else (before << 1 | value) & 511 | 256

        bit(1 if value is None or value < 0 else 0)
        size = 0 if value is None else abs(value)
        for index, (bits, first, past) in enumerate(
            [(2, 0, 4), (4, 4, 20), (6, 20, 84), (8, 84, 340), (12, 340, 4436), (32, 4436, 1 << 32)]
        ):
            if size < past:
                break
            bit(1)
        if index < 5:
            bit(0)
        for place in reversed(range(bits)):
            bit(size - first >> place & 1)

    def symbol(self, number, length):
        before = 1
        for place in reversed(range(length)):
            bit = number >> place & 1
            self.bit(("id", before), bit)
            before = before << 1 | bit

    def end(self):
        top = self.code + self.range
        self.code |= 0xFFFF
        if self.code >= top:
            self.code -= 0x8000
        for _ in range(2):
            self.code <<= self.count
            self.byte()
        return bytes(self.out[1:]) + b"\xFF\xAC"


NEAR = [(-2, -2), (-1, -2), (0, -2), (1, -2), (2, -2), (-3, -1), (-2, -1), (-1, -1), (0, -1), (1, -1), (2, -1), (3, -1)]
NEAR += [(-4, 0), (-3, 0), (-2, 0), (-1, 0)]


def generic(coder, picture, wide, high):
    """A generic region of template 0, its adaptive pixels where they start."""
    at = lambda x, y: picture(x, y) if 0 <= x < wide and 0 <= y < high else 0
    for y in range(high):
        for x in range(wide):
            context = 0
            for dx, dy in NEAR:
                context = context << 1 | at(x + dx, y + dy)
            coder.bit(("generic", context), picture(x, y))


ADAPTIVE = struct.pack(">8b", 3, -1, -3, -1, 2, -2, -2, -2)


def segment(number, kind, data, refers=()):
    head = struct.pack(">IBB", number, kind, len(refers) << 5) + bytes(refers) + b"\1"
    return head + struct.pack(">I", len(data)) + data


def region(wide, high, x=0, y=0):
    return struct.pack(">IIIIB", wide, high, x, y, 0)


def jbig2_generic():
    coder = Coder()
    generic(coder, ink, WIDE, HIGH)
    return segment(0, 38, region(WIDE, HIGH) + b"\0" + ADAPTIVE + coder.end())


def jbig2_fax(data):
    return segment(0, 38, region(WIDE, HIGH) + b"\1" + data)


# Two letters, 5 by 7 and 6 by 7, for a page of text.
LETTERS = [
    ["01110", "10001", "10001", "11111", "10001", "10001", "10001"],
    ["111110", "100001", "111110", "100001", "100001", "100001", "111110"],
]
TEXT = [(3 + 9 * column, 12 + 11 * row, (row + column) % 2) for row in range(3) for column in range(6)]


def jbig2_text():
    """Symbols in a dictionary of its own, and the page that sets them."""
    coder = Coder()
    coder.integer("height", 7)
    wide = 0
    for letter in LETTERS:
        coder.integer("width", len(letter[0]) - wide)
        wide = len(letter[0])
        generic(coder, lambda x, y: int(letter[y][x]), wide, 7)
    coder.integer("width", None)
    coder.integer("export", 0)
    coder.integer("export", 2)
    flags = struct.pack(">H", 0)
    shared = segment(0, 0, flags + ADAPTIVE + struct.pack(">II", 2, 2) + coder.end())
    # Text: from the bottom left of each letter, line by line.
    coder = Coder()
    coder.integer("strip", 0)
    line, first = 0, 0
    for row in range(3):
        letters = TEXT[6 * row : 6 * row + 6]
        coder.integer("strip", letters[0][1] - line)
        line = letters[0][1]
        coder.integer("first", letters[0][0] - first)
        first = letters[0][0]
        along = None
        for x, _, letter in letters:
            if along is not None:
                coder.integer("along", x - along)
            coder.symbol(letter, 1)
            along = x + len(LETTERS[letter][0]) - 1
        coder.integer("along", None)
    data = region(WIDE, HIGH) + struct.pack(">H", 0) + struct.pack(">I", len(TEXT)) + coder.end()
    return shared, segment(1, 6, data, [0])


def jpx(**options):
    picture = Image.new("RGB", (WIDE, HIGH))
    for y in range(HIGH):
        for x in range(WIDE):
            picture.putpixel((x, y), color(x, y))
    out = io.BytesIO()
    picture.save(out, "JPEG2000", **options)
    return out.getvalue()


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    write = lambda name, data: (OUT / f"{name}.pdf").write_bytes(data)
    gray = b"/BitsPerComponent 1/ColorSpace/DeviceGray"
    coded = lambda k: gray + b"/Filter/CCITTFaxDecode/DecodeParms<</K %d/Columns %d/Rows %d>>" % (k, WIDE, HIGH)
    group4 = fax("group4", {})
    write("fax-group4", pdf(coded(-1), group4))
    write("fax-group3", pdf(coded(0), fax("group3", {})))
    write("fax-group3-2d", pdf(coded(4), fax("group3", {292: 1})))
    write("jbig2-generic", pdf(gray + b"/Filter/JBIG2Decode", jbig2_generic()))
    write("jbig2-fax", pdf(gray + b"/Filter/JBIG2Decode", jbig2_fax(group4)))
    shared, page = jbig2_text()
    shared = b"<</Length %d>>stream\n" % len(shared) + shared + b"\nendstream"
    write("jbig2-text", pdf(gray + b"/Filter/JBIG2Decode/DecodeParms<</JBIG2Globals 6 0 R>>", page, [shared]))
    write("jpx-reversible", pdf(b"/Filter/JPXDecode", jpx(irreversible=False)))
    write("jpx-tiles", pdf(b"/Filter/JPXDecode", jpx(irreversible=False, tile_size=(32, 32), progression="RPCL", num_resolutions=2, precinct_size=(32, 32), codeblock_size=(8, 8))))
    write("jpx-lossy", pdf(b"/Filter/JPXDecode", jpx(irreversible=True, quality_mode="dB", quality_layers=[30, 45])))
    plain = OUT / "fax-group4.pdf"
    for name, options in {
        "crypt-rc4-40": ["--allow-weak-crypto", "--encrypt", "", "owner", "40", "--"],
        "crypt-rc4-128": ["--allow-weak-crypto", "--encrypt", "", "owner", "128", "--use-aes=n", "--"],
        "crypt-aes-128": ["--allow-weak-crypto", "--encrypt", "", "owner", "128", "--use-aes=y", "--"],
        "crypt-aes-256": ["--encrypt", "", "owner", "256", "--"],
        "crypt-password": ["--encrypt", "user", "owner", "256", "--"],
    }.items():
        subprocess.run(["qpdf", "--static-id", "--static-aes-iv", *options, plain, OUT / f"{name}.pdf"], check=True)


main()
