#!/usr/bin/env python3
"""Measures tracing against drawings that are known, and other tracers.

Draws SVGs at a size with Sublime, traces the pictures, draws the tracings at
four times that size and compares them with the drawings at that size:

    scripts/trace-check/compare.py <tracer> <size> <drawing.svg>... [-- <options>]

<tracer> is `sublime`, or a command with `{in}` and `{out}` in it
(`vtracer --input {in} --output {out} --preset poster`). FLAT=1 lays the
pictures on white first, for tracers without transparency; BLACK=1 makes them
black where the drawing is, for those of one colour ({in} is then a PNG all
the same; `{pgm}` is it as a PGM, which potrace reads).

Prints, for each drawing and in all: the root mean square difference (0 to
255, over colour times alpha, and alpha), the share of pixels off by more than
50, the nodes, the bytes, and the time. Needs numpy and Pillow; a development
tool, not run in CI. DOCS/benchmarks/trace.md has what it said.
"""
import os
import re
import shlex
import subprocess
import sys
import tempfile
import time

import numpy as np
from PIL import Image

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
SUBLIME = os.path.join(ROOT, "target/release/sublime")
Image.MAX_IMAGE_PIXELS = None


def draw(svg, png, width):
    subprocess.run([SUBLIME, "-q", "convert", svg, png, "--width", str(width)], capture_output=True)


def prepare(path):
    image = Image.open(path).convert("RGBA")
    if os.environ.get("BLACK"):
        image = Image.fromarray(255 - np.asarray(image)[..., 3]).convert("RGB")
    elif os.environ.get("FLAT"):
        page = Image.new("RGBA", image.size, (255, 255, 255, 255))
        page.alpha_composite(image)
        image = page.convert("RGB")
    image.save(path)


def pixels(path):
    values = np.asarray(Image.open(path).convert("RGBA")).astype(np.float32).copy()
    values[..., :3] *= values[..., 3:] / 255
    return values


def nodes(path):
    takes = {"m": 2, "l": 2, "h": 1, "v": 1, "c": 6, "s": 4, "q": 4, "t": 2, "a": 7}
    total = 0
    for data in re.findall(r'\sd="([^"]*)"', open(path).read()):
        for command, numbers in re.findall(r"([a-zA-Z])([^a-zA-Z]*)", data):
            count = len(re.findall(r"-?(?:\d+\.\d*|\.\d+|\d+)", numbers))
            if command.lower() in takes:
                total += count // takes[command.lower()]
    return total


def main():
    arguments = sys.argv[1:]
    options = []
    if "--" in arguments:
        at = arguments.index("--")
        arguments, options = arguments[:at], arguments[at + 1 :]
    tracer, size, drawings = arguments[0], int(arguments[1]), arguments[2:]
    rows = []
    with tempfile.TemporaryDirectory() as folder:
        at = lambda name: os.path.join(folder, name)
        for drawing in drawings:
            for path in (at("traced.svg"), at("source.png"), at("large.png"), at("again.png")):
                if os.path.exists(path):
                    os.remove(path)
            draw(drawing, at("source.png"), size)
            draw(drawing, at("large.png"), 4 * size)
            if not os.path.exists(at("source.png")):
                continue
            prepare(at("source.png"))
            prepare(at("large.png"))
            if tracer == "sublime":
                command = [SUBLIME, "-q", "convert", at("source.png"), at("traced.svg"), *options]
            else:
                if "{pgm}" in tracer:
                    Image.open(at("source.png")).convert("L").save(at("source.pgm"))
                names = {"{in}": at("source.png"), "{pgm}": at("source.pgm"), "{out}": at("traced.svg")}
                command = [names.get(word, word) for word in shlex.split(tracer)] + options
            start = time.time()
            subprocess.run(command, capture_output=True)
            took = 1000 * (time.time() - start)
            draw(at("traced.svg"), at("again.png"), 4 * size)
            wanted, made = pixels(at("large.png")), pixels(at("again.png"))
            height = min(len(wanted), len(made))
            wanted, made = wanted[:height], made[:height]
            if not os.environ.get("FLAT") and tracer != "sublime":
                # A tracer that writes no background is compared on white.
                made[..., :3] += 255 - made[..., 3:]
                made[..., 3] = 255
                wanted[..., :3] += 255 - wanted[..., 3:]
                wanted[..., 3] = 255
            off = np.sqrt(((wanted - made) ** 2).mean(-1))
            row = (np.sqrt((off**2).mean()), 100 * (off > 50).mean(), nodes(at("traced.svg")),
                   os.path.getsize(at("traced.svg")), took)
            rows.append(row)
            print("%-44s rms %6.2f  off %6.3f%%  nodes %5d  bytes %6d  %5.0f ms" % (os.path.basename(drawing)[-44:], *row))
    mean = np.mean(rows, axis=0)
    median = np.median(rows, axis=0)
    print("%d drawings: rms %.2f, off %.3f%%, nodes %.0f (median %.0f), bytes %.0f, %.0f ms (median)" % (
        len(rows), mean[0], mean[1], mean[2], median[2], mean[3], median[4]))


main()
