#!/usr/bin/env python3
"""Measures black and white tracing of paper under uneven light.

Draws pages (handwriting, print, a logo, pencil, a marker), lights them as a
photo or a scan would be, traces them and compares what comes out with the
page as drawn:

    scripts/trace-check/paper.py <folder> [<sublime>] [-- <options>]

<folder> keeps the pictures, the tracings and those drawn again, to be looked
at. Prints for each: the ink missed and the ink made up (percent of the page's
ink; pixels within one of an edge are not counted), the shapes, and the time.
Needs numpy, Pillow and scipy; a development tool, not run in CI.
DOCS/benchmarks/trace.md has what it said.
"""
import os
import subprocess
import sys
import time

import numpy as np
from PIL import Image, ImageDraw, ImageFont
from scipy import ndimage

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
OVER = 3


def canvas(width, height):
    image = Image.new("L", (width * OVER, height * OVER), 0)
    return image, ImageDraw.Draw(image)


def done(image):
    size = (image.width // OVER, image.height // OVER)
    return np.asarray(image.resize(size, Image.BOX)).astype(np.float32) / 255


def handwriting(width=1200, height=900, pen=4.0, seed=1):
    """Loops along lines, as joined letters run."""
    rng = np.random.default_rng(seed)
    image, draw = canvas(width, height)
    line = height / 9
    for row in range(1, 8):
        x, points, phase = width * 0.08, [], 0.0
        while x < width * rng.uniform(0.8, 0.93):
            tall = rng.choice([0.16, 0.16, 0.2, 0.42])
            for step in range(14):
                phase = step / 14 * 2 * np.pi
                points.append((x + step * line * 0.02 + np.sin(phase) * line * 0.09,
                               row * line * 1.05 - (1 - np.cos(phase)) * line * tall))
            x += line * 0.28
            if rng.random() < 0.16:
                draw.line([(a * OVER, b * OVER) for a, b in points], 255, round(pen * OVER), joint="curve")
                points, x = [], x + line * 0.35
        if points:
            draw.line([(a * OVER, b * OVER) for a, b in points], 255, round(pen * OVER), joint="curve")
    return done(image)


def printed(width=1000, height=1300, size=22):
    image, draw = canvas(width, height)
    font = next(os.path.join(at, name) for at, _, names in sorted(os.walk("/usr/share/fonts"))
                for name in sorted(names) if name.startswith(("LiberationSerif-R", "DejaVuSerif.", "NotoSerif[")))
    words = "It was a bright cold day and the clocks were striking as the page lay in the sun by the window".split()
    text = ImageFont.truetype(font, size * OVER)
    large = ImageFont.truetype(font, size * 4 * OVER)
    draw.text((width * 0.1 * OVER, height * 0.05 * OVER), "Heading", 255, font=large)
    y = height * 0.18
    at = 0
    while y < height * 0.92:
        words_here = " ".join(words[(at + index) % len(words)] for index in range(9))
        draw.text((width * 0.1 * OVER, y * OVER), words_here, 255, font=text)
        at += 9
        y += size * 1.5
    return done(image)


def logo(width=1000, height=800):
    """Large solid areas, with holes and thin parts."""
    image, draw = canvas(width, height)
    at = lambda *values: [value * OVER * width / 1000 for value in values]
    draw.ellipse(at(80, 120, 480, 520), 255)
    draw.ellipse(at(200, 240, 360, 400), 0)
    draw.rectangle(at(540, 140, 920, 500), 255)
    draw.polygon(at(600, 440, 730, 200, 860, 440), 0)
    draw.rectangle(at(80, 600, 920, 720), 255)
    draw.line(at(120, 660, 880, 660), 0, round(6 * OVER * width / 1000))
    draw.line(at(80, 560, 920, 560), 255, round(3 * OVER * width / 1000))
    return done(image)


def smooth(rng, shape, size):
    noise = ndimage.gaussian_filter(rng.standard_normal(shape), size, mode="reflect")
    return noise / noise.std()


def lit(ink, light, dark=0.17, noise=0.012, texture=0.012, blur=0.7, seed=5, paper=(0.93, 0.92, 0.88), pen=(1, 1, 1)):
    """The page with ink of a lightness of `dark`, under `light` (0 to 1)."""
    rng = np.random.default_rng(seed)
    height, width = ink.shape
    if texture:
        light = light * (1 + texture * smooth(rng, ink.shape, 1.5) + texture * smooth(rng, ink.shape, 12))
    parts = [ndimage.gaussian_filter((1 - ink * (1 - dark * part)) * light, blur) for part in pen]
    colored = np.stack(parts, -1) * np.array(paper) + noise * rng.standard_normal((height, width, 3))
    return Image.fromarray(np.clip(colored * 255 + 0.5, 0, 255).astype(np.uint8))


def falloff(shape, least=0.55):
    y, x = np.mgrid[0:1:shape[0] * 1j, 0:1:shape[1] * 1j]
    return 1 - (1 - least) * (0.7 * x + 0.3 * y)


def shadow(shape, depth=0.5, soft=20, corner=0.55):
    y, x = np.mgrid[0:1:shape[0] * 1j, 0:1:shape[1] * 1j]
    inside = (x + 0.35 * np.sin(3 * y) > corner + 0.25 * y).astype(np.float32)
    return 1 - (1 - depth) * ndimage.gaussian_filter(inside, soft) if soft else 1 - (1 - depth) * inside


def on_desk(photo, light):
    """The photo with a dark table around the page."""
    pixels = np.asarray(photo).copy()
    rng = np.random.default_rng(9)
    height, width = pixels.shape[:2]
    grain = 58 + 9 * smooth(rng, (height, width), (1, 14))
    table = np.stack([grain * 1.2, grain, grain * 0.75], -1)
    y, x = np.mgrid[:height, :width]
    outside = (x < 0.05 * width + 0.03 * y) | (y < 0.06 * height)
    pixels[outside] = np.clip(table * light[..., None], 0, 255)[outside]
    return Image.fromarray(pixels)


def pages():
    hand, text, mark = handwriting(), printed(), logo()
    small = handwriting(400, 300, 2.2)
    large = handwriting(3600, 2700, 11)
    marker = handwriting(1200, 900, 22, seed=4)
    tiny = printed(620, 800, 13)
    flat = lambda ink: np.ones(ink.shape)
    return {
        "hand-even": (hand, lit(hand, flat(hand))),
        "hand-falloff": (hand, lit(hand, falloff(hand.shape))),
        "hand-shadow": (hand, lit(hand, shadow(hand.shape))),
        "hand-hard": (hand, lit(hand, shadow(hand.shape, 0.48, 3))),
        "hand-both": (hand, lit(hand, shadow(hand.shape) * falloff(hand.shape))),
        "hand-rough": (hand, lit(hand, shadow(hand.shape), noise=0.03, texture=0.03)),
        "pencil": (hand, lit(hand, shadow(hand.shape), dark=0.6)),
        "pencil-even": (hand, lit(hand, flat(hand), dark=0.6)),
        "marker": (marker, lit(marker, shadow(marker.shape))),
        "small": (small, lit(small, shadow(small.shape, soft=8))),
        "large": (large, lit(large, shadow(large.shape, soft=60) * falloff(large.shape))),
        "print": (text, lit(text, falloff(text.shape, 0.4))),
        "print-shadow": (text, lit(text, shadow(text.shape))),
        "print-tiny": (tiny, lit(tiny, shadow(tiny.shape, soft=12), blur=0.5)),
        "desk": (hand, on_desk(lit(hand, shadow(hand.shape)), shadow(hand.shape))),
        "red-logo": (mark, lit(mark, shadow(mark.shape), dark=0.2, pen=(4, 0.8, 0.8))),
        "logo-even": (mark, lit(mark, flat(mark))),
        "logo-falloff": (mark, lit(mark, falloff(mark.shape))),
        "logo-shadow": (mark, lit(mark, shadow(mark.shape))),
        "logo-hard": (mark, lit(mark, shadow(mark.shape, 0.48, 3))),
        "blank": (np.zeros(hand.shape, np.float32), lit(np.zeros(hand.shape), shadow(hand.shape))),
    }


def compared(ink, black):
    """Ink missed and made up, percent of the ink, but for the edges."""
    wanted = ink > 0.5
    ring = np.ones((3, 3))
    core = ndimage.binary_erosion(wanted, ring)
    near = ndimage.binary_dilation(wanted, ring, iterations=2)
    all_ink = max(1, wanted.sum())
    return 100 * (core & ~black).sum() / all_ink, 100 * (black & ~near).sum() / all_ink


def main():
    arguments, options = sys.argv[1:], []
    if "--" in arguments:
        at = arguments.index("--")
        arguments, options = arguments[:at], arguments[at + 1 :]
    folder = arguments[0]
    sublime = arguments[1] if len(arguments) > 1 else os.path.join(ROOT, "target/release/sublime")
    os.makedirs(folder, exist_ok=True)
    print(f"{'page':14}{'missed %':>10}{'made up %':>11}{'shapes':>8}{'bytes':>9}{'ms':>7}")
    for name, (ink, photo) in pages().items():
        at = lambda end: os.path.join(folder, name + end)
        photo.save(at(".jpg"), quality=88)
        start = time.time()
        subprocess.run([sublime, "-q", "convert", at(".jpg"), at(".svg"), "--colors", "bw", *options])
        spent = time.time() - start
        subprocess.run([sublime, "-q", "convert", at(".svg"), at(".png")])
        black = np.asarray(Image.open(at(".png")).convert("L")) < 128
        missed, made_up = compared(ink, black)
        shapes = open(at(".svg")).read().lower().count("m")
        print(f"{name:14}{missed:10.2f}{made_up:11.2f}{shapes:8}{os.path.getsize(at('.svg')):9}{spent * 1000:7.0f}")


if __name__ == "__main__":
    main()
