#!/usr/bin/env python3
"""Traces flat drawings as people have them: JPEGs, enlarged and saved again.

    scripts/trace-check/jpeg.py <drawing.svg>=<colours>... [-- <options>]

Each drawing (flat colours, on white where it is empty) is saved at qualities
50, 70, 85 and 95, with the colours at half the resolution and at the whole,
three ways: 500 pixels wide; 250 wide, enlarged three times and saved at 88;
250 wide, enlarged 1.6 times and saved at 75. Prints how many colours each
tracing has beside how many the drawing has, its bytes, and the share of pixels
off by more than 50 from the drawing at 1000 wide. Needs numpy and Pillow; a
development tool, not run in CI. DOCS/benchmarks/trace.md has what it said.
"""
import io
import itertools
import os
import re
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

import numpy as np
from PIL import Image

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
SUBLIME = os.path.join(ROOT, "target/release/sublime")
WAYS = {"as saved": None, "enlarged 3x": (3, Image.BICUBIC, 88), "enlarged 1.6x": (1.6, Image.LANCZOS, 75)}


def drawn(svg, width, folder):
    path = os.path.join(folder, f"{os.path.basename(svg)}.{width}.png")
    if not os.path.exists(path):
        subprocess.run([SUBLIME, "-q", "convert", svg, path, "--width", str(width)], capture_output=True)
        image = Image.open(path).convert("RGBA")
        page = Image.new("RGBA", image.size, (255, 255, 255, 255))
        page.alpha_composite(image)
        page.convert("RGB").save(path)
    return Image.open(path)


def saved(image, quality, subsampling):
    buffer = io.BytesIO()
    image.save(buffer, "JPEG", quality=quality, subsampling=subsampling)
    return buffer


def trace(job):
    (svg, wanted), quality, subsampling, way, folder, options = job
    again = WAYS[way]
    jpeg = saved(drawn(svg, 500 if again is None else 250, folder), quality, subsampling)
    if again:
        factor, filter_, second = again
        image = Image.open(jpeg)
        image = image.resize((int(image.width * factor), int(image.height * factor)), filter_)
        jpeg = saved(image, second, subsampling)
    stem = os.path.join(folder, f"{os.path.basename(svg)}-{quality}-{subsampling}-{way}".replace(" ", "_"))
    with open(stem + ".jpg", "wb") as file:
        file.write(jpeg.getvalue())
    subprocess.run([SUBLIME, "-q", "convert", stem + ".jpg", stem + ".svg", *options], capture_output=True)
    subprocess.run([SUBLIME, "-q", "convert", stem + ".svg", stem + ".png", "--width", "1000"], capture_output=True)
    text = open(stem + ".svg").read()
    colours = len(set(re.findall(r'<path( fill="[^"]*")?', text)))
    source = drawn(svg, 1000, folder)
    made = Image.open(stem + ".png").convert("RGB").resize(source.size)
    off = np.asarray(source).astype(float) - np.asarray(made)
    share = 100 * (np.sqrt((off**2).mean(-1)) > 50).mean()
    return svg, wanted, colours, len(text), share


def main():
    arguments = sys.argv[1:]
    options = []
    if "--" in arguments:
        at = arguments.index("--")
        arguments, options = arguments[:at], arguments[at + 1 :]
    drawings = [(name, int(count)) for name, count in (one.rsplit("=", 1) for one in arguments)]
    with tempfile.TemporaryDirectory() as folder:
        for (svg, _), width in itertools.product(drawings, (250, 500, 1000)):
            drawn(svg, width, folder)
        jobs = itertools.product(drawings, (50, 70, 85, 95), (0, 2), WAYS, [folder], [options])
        with ThreadPoolExecutor(8) as pool:
            rows = list(pool.map(trace, jobs))
    for svg, wanted in drawings:
        own = [row for row in rows if row[0] == svg]
        print("%-16s %d colours, found %s; bytes %.0f; off %.2f%%" % (
            os.path.basename(svg), wanted, sorted(row[2] for row in own),
            np.mean([row[3] for row in own]), np.mean([row[4] for row in own])))
    exact = sum(row[1] == row[2] for row in rows)
    print("%d of %d in the drawing's colours; bytes %.0f, off %.2f%%" % (
        exact, len(rows), np.mean([row[3] for row in rows]), np.mean([row[4] for row in rows])))


main()
