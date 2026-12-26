#!/usr/bin/env python3
"""What becomes of an attack in our lossy sound encoders at low bitrates?
Run by hand from the repository root (needs numpy and ffmpeg):

    python3 bench/pairs/attacks.py <recordings> <sublime>... [--mp3]
        [--kind click,burst,long] [--over silence,noise,classical-piano-1644]
        [--kbps 48,64,96,128] [--channels mono,stereo,wide] [--rate 44100,48000]

A sound at every offset within a frame: a click (a millisecond, flat), a
burst of noise as short, or one of ten milliseconds ("long"), alone or
over noise at -60 dB or a recording at a quarter of its level. "stereo"
has the right channel at 0.9 of the left, "wide" noise of its own in
each. Each <sublime> beside ffmpeg's own AAC encoder and libfdk_aac
(LAME with --mp3), all decoded by ffmpeg.

Everything is measured under 7 kHz, which every encoder here codes at
every rate. A cell holds, in the channel where each is worst:

- the energy that came back where the sound was, over what went in, in
  decibels, or that of the part shaped as the sound was if it is less
  (the square of the projection on what went in): the least and the mean
  over the offsets, and how many are more than 3 dB down (0 is whole);
- the pre-echo: the energy of what is wrong in the 20 ms up to half a
  millisecond before the sound, over the sound's own, in decibels: the
  mean over the offsets and the worst (lower is better).

Prints Markdown. Five jobs at a time; scratch files go to TMPDIR.
"""
import argparse
import os
import subprocess
import tempfile
import wave
from concurrent.futures import ProcessPoolExecutor

import numpy as np

TOP = 7000


def background(name, frames, channels, recordings):
    if name == "silence":
        return np.zeros((frames, channels), np.float32)
    if name == "noise":
        random = np.random.default_rng(7)
        return random.normal(0, 0.001, (frames, channels)).astype(np.float32)
    with wave.open(f"{recordings}/{name}.wav") as source:
        taken = np.frombuffer(source.readframes(30 * 44100), "<i2")
        taken = taken.reshape(-1, source.getnchannels())
    taken = np.tile(taken, (frames // len(taken) + 1, 1))[:frames]
    picked = [channel % taken.shape[1] for channel in range(channels)]
    return (taken[:, picked] / 32768 / 4).astype(np.float32)


def under(sound, rate):
    """`sound` with what is over 7 kHz gone, its phase kept."""
    taps = 129
    at = np.arange(taps) - taps // 2
    shape = np.sinc(2 * TOP / rate * at) * np.blackman(taps)
    shape /= shape.sum()
    length = len(sound) + taps
    size = 1 << 16
    kernel = np.fft.rfft(shape, size)
    out = np.zeros(length + size)
    step = size - taps
    for start in range(0, len(sound), step):
        out[start : start + size] += np.fft.irfft(np.fft.rfft(sound[start : start + step], size) * kernel, size)
    return out[taps // 2 : taps // 2 + len(sound)]


def measure(job):
    encoder, recordings, extension, rate, layout, behind, kind, kilobits = job
    shares = np.array([1.0] if layout == "mono" else [1.0, 1.0] if layout == "wide" else [1.0, 0.9])
    frame = 1152 if extension == "mp3" else 1024
    starts = 4 * frame + np.arange(frame) * (8 * frame + 1)
    length = rate // 100 if kind == "long" else rate // 1000
    height = 0.6
    behind_it = background(behind, starts[-1] + 8 * frame, len(shares), recordings)
    sound = behind_it.copy()
    random = np.random.default_rng(3)
    for start in starts:
        if kind == "click":
            sound[start : start + length] += height * shares
            continue
        own = random.normal(0, height / 3, (length, len(shares) if layout == "wide" else 1))
        sound[start : start + length] += own.clip(-height, height) * shares
    with tempfile.TemporaryDirectory() as folder:
        original, coded = f"{folder}/in.wav", f"{folder}/out.{extension}"
        with wave.open(original, "wb") as target:
            target.setnchannels(len(shares))
            target.setsampwidth(2)
            target.setframerate(rate)
            target.writeframes(np.round(sound.clip(-1, 1) * 32767).astype("<i2").tobytes())
        if encoder in ("aac", "libfdk_aac", "libmp3lame"):
            command = ["ffmpeg", "-nostdin", "-v", "error", "-i", original]
            command += ["-c:a", encoder, "-b:a", f"{kilobits}k", coded]
        else:
            command = [encoder, "-q", "convert", "--bitrate", str(kilobits), original, coded]
        subprocess.run(command, check=True)
        command = ["ffmpeg", "-nostdin", "-v", "error", "-i", coded, "-f", "f32le", "-"]
        decoded = subprocess.run(command, check=True, capture_output=True).stdout
    decoded = np.frombuffer(decoded, "<f4").reshape(-1, len(shares))
    kept, early = [], []
    for channel in range(len(shares)):
        heard = under(decoded[: len(sound), channel], rate)
        quiet = under(behind_it[:, channel], rate)
        whole = under(sound[:, channel], rate)
        # The filter spreads the sound a little: what is counted is its
        # own length and half a millisecond either side.
        edge = rate // 2000
        inside = np.arange(-edge, length + edge)[None, :] + starts[:, None]
        before = np.arange(-rate // 50, -edge)[None, :] + starts[:, None]
        energy = ((whole - quiet)[inside] ** 2).sum(1)
        back = ((heard - quiet)[inside] ** 2).sum(1)
        # What came back of its own shape, too: noise of the coder's
        # own is not the sound.
        shape = ((heard - quiet)[inside] * (whole - quiet)[inside]).sum(1) / energy
        kept.append(10 * np.log10(np.minimum(back / energy, shape.clip(0) ** 2) + 1e-6))
        wrong = ((heard - whole)[before] ** 2).sum(1)
        early.append(10 * np.log10(wrong / energy + 1e-12))
    kept, early = np.array(kept).min(0), np.array(early).max(0)
    return (
        f"{kept.min():.1f} ({kept.mean():.1f}), {(kept < -3).sum()}; {early.mean():.0f} ({early.max():.0f})"
    )


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("recordings")
    parser.add_argument("ours", nargs="+")
    parser.add_argument("--mp3", action="store_true")
    parser.add_argument("--alone", action="store_true", help="leave the other encoders out")
    split = lambda text: text.split(",")
    parser.add_argument("--kind", type=split, default=["click", "burst"])
    parser.add_argument("--over", type=split, default=["silence", "classical-piano-1644"])
    parser.add_argument("--kbps", type=split, default=["48", "64", "96", "128"])
    parser.add_argument("--channels", type=split, default=["mono", "stereo"])
    parser.add_argument("--rate", type=split, default=["44100", "48000"])
    chosen = parser.parse_args()
    encoders = [os.path.abspath(path) for path in chosen.ours]
    if not chosen.alone:
        encoders += ["libmp3lame"] if chosen.mp3 else ["aac", "libfdk_aac"]
    cases = [
        (int(rate), layout, behind, kind, int(kilobits))
        for kind in chosen.kind
        for behind in chosen.over
        for layout in chosen.channels
        for rate in chosen.rate
        for kilobits in chosen.kbps
    ]
    extension = "mp3" if chosen.mp3 else "m4a"
    jobs = [(encoder, chosen.recordings, extension, *case) for case in cases for encoder in encoders]
    with ProcessPoolExecutor(5) as pool:
        results = list(pool.map(measure, jobs))
    print("| Sound | Over | Channels | kHz | kbps |", " | ".join(map(os.path.basename, encoders)), "|")
    print("|---" * (5 + len(encoders)) + "|")
    for index, (rate, layout, behind, kind, kilobits) in enumerate(cases):
        row = results[index * len(encoders) : (index + 1) * len(encoders)]
        print(f"| {kind} | {behind} | {layout} | {rate / 1000:g} | {kilobits} |", " | ".join(row), "|")


if __name__ == "__main__":
    main()
