"""What each encoder's GIF of an animation is worth: its size, and how far
its frames are from the source, as decibels (peak signal to noise, channels
weighted 0.3, 0.59, 0.11), pixel for pixel and after a blur of 1.2 pixels,
which sees a dithered area as the eye does at a distance. Needs Pillow, numpy
and ffmpeg.

    python3 bench/pairs/gif-quality.py <sublime> <gifski or ""> <file.apng>...
"""
import os
import subprocess
import sys
import tempfile

import numpy
from PIL import Image, ImageFilter

WEIGHTS = numpy.array([0.3, 0.59, 0.11])


def frames(path):
    image = Image.open(path)
    found = []
    for index in range(image.n_frames):
        image.seek(index)
        found.append(image.convert("RGB"))
    return found, image.info["duration"]


def decibels(source, made, look):
    errors = [(((look(one) - look(other)) ** 2) @ WEIGHTS).mean() for one, other in zip(source, made)]
    return 10 * numpy.log10(65025 / max(numpy.mean(errors), 1e-3))


def plain(image):
    return numpy.asarray(image, float)


def blurred(image):
    return numpy.asarray(image.filter(ImageFilter.GaussianBlur(1.2)), float)


def encoders(sublime, gifski, source, pictures, milliseconds, out):
    ffmpeg = ["ffmpeg", "-v", "error", "-nostdin", "-y", "-i", source, "-vf"]
    yield "ours", [sublime, "-q", "convert", source, out]
    yield "ours, --quality 100", [sublime, "-q", "convert", source, out, "--quality", "100"]
    yield "ours, --quality 80", [sublime, "-q", "convert", source, out, "--quality", "80"]
    yield "ours, --dither none", [sublime, "-q", "convert", source, out, "--dither", "none"]
    if gifski:
        for quality in ("90", "100"):
            yield f"gifski -Q {quality}", [gifski, "-q", "-Q", quality, "-r", f"{1000 / milliseconds}", "-W", "9999", "-o", out, *pictures]
    yield "ffmpeg, one palette", [*ffmpeg, "split[a][b];[a]palettegen=stats_mode=diff[p];[b][p]paletteuse=diff_mode=rectangle", out]
    yield "ffmpeg, a palette a frame", [*ffmpeg, "split[a][b];[a]palettegen=stats_mode=single[p];[b][p]paletteuse=new=1", out]


def main():
    sublime, gifski, *sources = sys.argv[1:]
    print("\n| Source | Encoder | Bytes | PSNR (dB) | PSNR blurred (dB) |\n|---|---|---|---|---|")
    for source in sources:
        original, milliseconds = frames(source)
        with tempfile.TemporaryDirectory() as directory:
            pictures = []
            for index, frame in enumerate(original):
                pictures.append(os.path.join(directory, f"{index:05}.png"))
                frame.save(pictures[-1], compress_level=1)
            out = os.path.join(directory, "out.gif")
            for name, command in encoders(sublime, gifski, source, pictures, milliseconds, out):
                status = subprocess.run(command, capture_output=True, check=False).returncode
                if status not in (0, 2):
                    print(f"| {os.path.basename(source)} | {name} | failed | | |")
                    continue
                made, _ = frames(out)
                note = "" if len(made) == len(original) else f" ({len(made)} of {len(original)} frames)"
                print(f"| {os.path.basename(source)} | {name}{note} | {os.path.getsize(out):,} | {decibels(original, made, plain):.1f} | {decibels(original, made, blurred):.1f} |")


main()
