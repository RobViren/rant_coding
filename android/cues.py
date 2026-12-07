#!/usr/bin/env python3
"""Rebuilds app/src/main/res/raw/cue_*.wav, all at one K-weighted loudness, and prints the measured levels.

Loudness is the loudest 200 ms window, about how long the ear integrates: the 400 ms of LUFS overrates long cues.
The files are the loudest setting; the app only ever attenuates them (TOP_DB in Audio.kt), so no setting can clip.
"""
import math
import pathlib
import struct
import sys
import wave

RATE = 48000
LEAD_MS, TAIL_MS, FADE_MS = 200, 50, 10  # the lead is silence for a sleeping output to wake up on
PEAK_DB = -1.0
PURE = [1.0]
# Phone speakers and headset calls drop most of a low fundamental; the overtones carry it.
RICH = [1.0, 0.6, 0.45, 0.3]
CUES = {
    "start": (PURE, [(990, 110), (0, 30), (660, 140)]),
    "stop": (PURE, [(784, 110), (0, 30), (523, 160)]),
    "landed": (PURE, [(880, 110), (0, 40), (1320, 160)]),
    "error": (RICH, [(330, 220), (0, 60), (220, 320)]),
    "misfire": (RICH, [(440, 120), (330, 120)]),
    "permission": (PURE, [(1000, 80), (0, 80), (1000, 80), (0, 80), (1000, 80)]),
    "reply": (PURE, [(1500, 120)]),
    "offline": (RICH, [(520, 90), (0, 50), (520, 90), (0, 50), (390, 220)]),
}
# BS.1770 K-weighting at 48 kHz: high shelf, then high pass.
K = [
    ((1.53512485958697, -2.69169618940638, 1.19839281085285), (-1.69065929318241, 0.73248077421585)),
    ((1.0, -2.0, 1.0), (-1.99004745483398, 0.99007225036621)),
]


def synth(partials, tones):
    out = [0.0] * (RATE * LEAD_MS // 1000)
    fade = RATE * FADE_MS / 1000
    for freq, ms in tones:
        n = RATE * ms // 1000
        for i in range(n):
            env = min(1.0, i / fade, (n - i) / fade)
            out.append(env * sum(a * math.sin(2 * math.pi * freq * (h + 1) * i / RATE) for h, a in enumerate(partials)))
    return out + [0.0] * (RATE * TAIL_MS // 1000)


def loudness(x):
    x = x + [0.0] * (RATE // 5)
    for (b0, b1, b2), (a1, a2) in K:
        y, x1, x2, y1, y2 = [], 0.0, 0.0, 0.0, 0.0
        for v in x:
            w = b0 * v + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2
            x1, x2, y1, y2 = v, x1, w, y1
            y.append(w)
        x = y
    win, acc, best = RATE // 5, 0.0, 1e-12
    for i, v in enumerate(x):
        acc += v * v - (x[i - win] ** 2 if i >= win else 0.0)
        best = max(best, acc)
    return -0.691 + 10 * math.log10(best / win)


def db(v):
    return 20 * math.log10(v)


def peak(x):
    return max(map(abs, x))


def rms(x):
    on = x[RATE * LEAD_MS // 1000:len(x) - RATE * TAIL_MS // 1000]
    return math.sqrt(sum(v * v for v in on) / len(on))


def main():
    raw = pathlib.Path(__file__).parent / "app/src/main/res/raw"
    raw.mkdir(parents=True, exist_ok=True)
    made = {name: synth(*spec) for name, spec in CUES.items()}
    loud = {name: loudness(x) for name, x in made.items()}
    target = min(PEAK_DB - db(peak(x)) + loud[name] for name, x in made.items())
    for name, x in made.items():
        gain = 10 ** ((target - loud[name]) / 20)
        with wave.open(str(raw / f"cue_{name}.wav"), "wb") as w:
            w.setnchannels(1)
            w.setsampwidth(2)
            w.setframerate(RATE)
            w.writeframes(b"".join(struct.pack("<h", round(v * gain * 32767)) for v in x))
    for f in sorted(raw.glob("cue_*.wav")):
        with wave.open(str(f)) as w:
            x = [v / 32768 for (v,) in struct.iter_unpack("<h", w.readframes(w.getnframes()))]
        print(f"{f.stem:15} ms={len(x) * 1000 // RATE} peak_dbfs={db(peak(x)):.2f} rms_dbfs={db(rms(x)):.2f} k200_db={loudness(x):.2f}")


if __name__ == "__main__":
    sys.exit(main())
