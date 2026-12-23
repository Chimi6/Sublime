#!/usr/bin/env python3
"""Do clicks survive our lossy sound encoders? Run by hand from the
repository root (needs numpy and ffmpeg):

    python3 bench/pairs/clicks.py <recordings> <sublime>... [--mp3]

A thousand and more clicks of a millisecond, one at every offset within
a frame, over silence, quiet noise and two recordings (at a quarter of
their level), the channels alike or not. Each <sublime> is measured
beside ffmpeg's own AAC encoder and libfdk_aac (LAME with --mp3), all
decoded by ffmpeg. A click's height is the lesser of its peak and of
its projection on what went in, over what went in, in the channel where
that is least: 1 is whole, 0 is gone. Prints, as Markdown, the least of
all and how many came back under half. Five jobs at a time; scratch
files go to TMPDIR. Writes the table of DOCS/benchmarks/wav-aac.md,
Clicks.
"""
import os
import subprocess
import sys
import tempfile
import wave
from concurrent.futures import ProcessPoolExecutor

import numpy as np

CHANNELS = {
    "alike": (1, 1),
    "right 0.98": (1, 0.98),
    "right 0.9": (1, 0.9),
    "right 0.5": (1, 0.5),
    "inverted": (1, -1),
    "left only": (1, 0),
    "5.1": (1, 0.9, 0.5, 0, -0.8, 0.7),
}
# Rate, channels, background, setting (kbps for each pair, or a quality).
CASES = [
    (48000, "alike", "silence", "128"),
    (48000, "right 0.98", "silence", "128"),
    (48000, "right 0.9", "silence", "128"),
    (48000, "right 0.5", "silence", "128"),
    (48000, "inverted", "silence", "128"),
    (48000, "left only", "silence", "128"),
    (48000, "5.1", "silence", "128"),
    (48000, "right 0.9", "silence", "64"),
    (48000, "right 0.9", "silence", "96"),
    (48000, "right 0.9", "silence", "192"),
    (48000, "right 0.9", "silence", "256"),
    (48000, "right 0.9", "silence", "128 fast"),
    (48000, "right 0.9", "silence", "128 max"),
    (48000, "right 0.9", "silence", "q50"),
    (48000, "right 0.9", "silence", "q80"),
    (44100, "right 0.9", "silence", "128"),
    (44100, "right 0.9", "noise", "64"),
    (44100, "right 0.9", "noise", "128"),
    (44100, "right 0.9", "classical-piano-1644", "64"),
    (44100, "right 0.9", "classical-piano-1644", "128"),
    (44100, "left only", "classical-piano-1644", "96 fast"),
    (44100, "right 0.9", "rock-1644", "64"),
    (44100, "right 0.9", "rock-1644", "128"),
    (44100, "right 0.5", "rock-1644", "96 fast"),
]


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


def measure(case):
    encoder, recordings, extension, (rate, channels, behind, setting) = case
    shares = CHANNELS[channels]
    frame = 1152 if extension == "mp3" else 1024
    starts = 4 * frame + np.arange(frame) * (8 * frame + 1)
    length = rate // 1000
    height = 0.9 if behind == "silence" else 0.6
    sound = background(behind, starts[-1] + 8 * frame, len(shares), recordings)
    for start in starts:
        sound[start : start + length] += height * np.array(shares, np.float32)
    amount, _, effort = setting.partition(" ")
    ours = encoder not in ("aac", "libfdk_aac", "libmp3lame")
    if not ours and (effort or amount.startswith("q")):
        return None
    if not amount.startswith("q") and len(shares) == 6:
        amount = str(int(amount) * 3)
    with tempfile.TemporaryDirectory() as folder:
        original, coded = f"{folder}/in.wav", f"{folder}/out.{extension}"
        with wave.open(original, "wb") as target:
            target.setnchannels(len(shares))
            target.setsampwidth(2)
            target.setframerate(rate)
            target.writeframes(np.round(sound * 32767).astype("<i2").tobytes())
        if ours:
            command = [encoder, "-q", "convert"]
            command += ["--quality", amount[1:]] if amount[0] == "q" else ["--bitrate", amount]
            command += ["--effort", effort] if effort else []
            command += [original, coded]
        else:
            command = ["ffmpeg", "-nostdin", "-v", "error", "-i", original]
            command += ["-c:a", encoder, "-b:a", f"{amount}k", coded]
        subprocess.run(command, check=True)
        command = ["ffmpeg", "-nostdin", "-v", "error", "-i", coded, "-f", "f32le", "-"]
        decoded = subprocess.run(command, check=True, capture_output=True).stdout
    decoded = np.frombuffer(decoded, "<f4").reshape(-1, len(shares))
    heights = []
    for start in starts:
        inside = slice(start, start + length)
        around = slice(start - 16, start + length + 16)
        least = []
        for channel, share in enumerate(shares):
            if share == 0:
                continue
            click = height * share
            rest = sound[inside, channel] - click
            projection = np.mean(decoded[inside, channel] - rest) / click
            peak = np.abs(decoded[around, channel]).max() / np.abs(sound[around, channel]).max()
            least.append(min(projection, peak))
        heights.append(min(least))
    heights = np.array(heights)
    return f"{heights.min():.2f}, {(heights < 0.5).sum()}"


def main():
    arguments = [argument for argument in sys.argv[1:] if argument != "--mp3"]
    recordings, ours = arguments[0], [os.path.abspath(path) for path in arguments[1:]]
    mp3 = "--mp3" in sys.argv
    extension = "mp3" if mp3 else "m4a"
    encoders = ours + (["libmp3lame"] if mp3 else ["aac", "libfdk_aac"])
    cases = [case for case in CASES if not (mp3 and case[1] == "5.1")]
    jobs = [(encoder, recordings, extension, case) for case in cases for encoder in encoders]
    with ProcessPoolExecutor(5) as pool:
        results = list(pool.map(measure, jobs))
    print("| kHz | Channels | Over | Setting |", " | ".join(map(os.path.basename, encoders)), "|")
    print("|---" * (4 + len(encoders)) + "|")
    for index, (rate, channels, behind, setting) in enumerate(cases):
        row = results[index * len(encoders) : (index + 1) * len(encoders)]
        print(f"| {rate / 1000:g} | {channels} | {behind} | {setting} |", end=" ")
        print(" | ".join(result or "" for result in row), "|")


if __name__ == "__main__":
    main()
