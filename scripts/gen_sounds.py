#!/usr/bin/env python3
"""Synthesize the hush, nudge and tick feedback sounds.

Run from anywhere: python3 scripts/gen_sounds.py
Output goes to src-tauri/resources/<theme>_{start,stop}.wav. Start sounds rise
in pitch and stop sounds fall, so the two are distinguishable by ear.
"""

import math
import struct
import wave
from pathlib import Path

RATE = 48_000
RESOURCES = Path(__file__).resolve().parent.parent / "src-tauri" / "resources"
PEAK_LIMIT = 0.45
# RMS of the loudest 50 ms, so short and long sounds land at a similar loudness.
TARGET_RMS = 0.2


def tone(length, attack, partials, glide=lambda t: 1.0):
    """Sum of decaying sines. partials: (frequency Hz, gain, decay seconds)."""
    out = [0.0] * int(length * RATE)
    for freq, gain, decay in partials:
        phase = 0.0
        for i in range(len(out)):
            t = i / RATE
            phase += 2 * math.pi * freq * glide(t) / RATE
            out[i] += gain * math.sin(phase) * math.exp(-t / decay)
    for i in range(int(attack * RATE)):
        out[i] *= 0.5 - 0.5 * math.cos(math.pi * i / (attack * RATE))
    return out


def hush(freq):
    # Slow attack and almost no overtones, so there is no audible click.
    return tone(0.14, 0.012, [(freq, 1.0, 0.04), (freq * 2, 0.1, 0.02)])


def nudge(freq, bend):
    # A single note that leans up or down instead of a two-note figure.
    return tone(
        0.15, 0.008, [(freq, 1.0, 0.045), (freq * 3, 0.08, 0.02)],
        lambda t: bend ** min(t / 0.07, 1.0),
    )


def tick(freq):
    # Decays within a few cycles, closer to a soft wooden tap than a note.
    return tone(0.07, 0.002, [(freq, 1.0, 0.012), (freq * 2.76, 0.15, 0.005)])


# Each sound is a list of (start time in seconds, samples).
SOUNDS = {
    "hush_start": [(0, hush(440.0)), (0.07, hush(587.3))],
    "hush_stop": [(0, hush(587.3)), (0.07, hush(440.0))],
    "nudge_start": [(0, nudge(440.0, 1.335))],
    "nudge_stop": [(0, nudge(587.3, 0.749))],
    "tick_start": [(0, tick(600.0)), (0.06, tick(850.0))],
    "tick_stop": [(0, tick(850.0)), (0.06, tick(600.0))],
}


def mix(layers):
    out = [0.0] * max(int(at * RATE) + len(s) for at, s in layers)
    for at, samples in layers:
        offset = int(at * RATE)
        for i, value in enumerate(samples):
            out[offset + i] += value

    fade = int(0.03 * RATE)
    for i in range(fade):
        out[-1 - i] *= i / fade

    window = RATE // 20
    loudest = max(
        math.sqrt(sum(v * v for v in out[i : i + window]) / window)
        for i in range(0, len(out) - window, window // 4)
    )
    gain = min(TARGET_RMS / loudest, PEAK_LIMIT / max(map(abs, out)))
    return [v * gain for v in out]


def main():
    for name, layers in SOUNDS.items():
        samples = mix(layers)
        with wave.open(str(RESOURCES / f"{name}.wav"), "wb") as wav:
            wav.setnchannels(2)
            wav.setsampwidth(2)
            wav.setframerate(RATE)
            wav.writeframes(
                b"".join(struct.pack("<hh", *[round(v * 32767)] * 2) for v in samples)
            )
        print(f"{name}.wav  {len(samples) / RATE:.2f}s")


if __name__ == "__main__":
    main()
