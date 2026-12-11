#!/usr/bin/env python3
"""Voice-over + soft bed for the first PrivCord promo (silent, 60 s, scene cuts on a 0.5 s grid).
Usage: voice_first.py <silent.mp4> <out.mp4>. Kokoro (local) narration at fixed times set by the scenes; the video is not re-encoded."""
import sys, subprocess, wave, re, numpy as np, soundfile as sf
from kokoro_onnx import Kokoro
SR = 44100; TOTAL = 60.0; N = int(TOTAL * SR); rng = np.random.default_rng(7)
LINES = [  # start (s), text — each sits inside its scene (hook 0, title 4.5, route 9, add 19, chat 27, devices 39, facts 47, end 54)
 (0.25, "No phone number. No account. No server that reads your chats."),
 (5.0, "This is PrivCord. Private chats, with no phone number."),
 (9.8, "Most chat apps send every message through a company's server."),
 (14.1, "PrivCord sends it straight to them. Encrypted on your device. Only they can open it."),
 (19.9, "Add a friend with a code, or six words. Your invite holds only your public identity."),
 (27.9, "Encrypted on your device. Sent straight to theirs. Opened only by them."),
 (36.0, "Sealed. Connected."),
 (39.9, "Your phone, and your computer. Link them with a QR code. The account key never leaves your first device."),
 (47.6, "Groups of up to ten."),
 (50.2, "Files, sent straight across."),
 (52.3, "Twelve words. That's your account."),
 (54.9, "Download PrivCord, for Android, Windows and Linux."),
]
K = Kokoro('/tmp/kk/kokoro.onnx', '/tmp/kk/voices.bin')
def mono(y): return np.stack([y, y])
def place(b, x, t, g=1.0):
    i = int(t * SR); m = min(x.shape[1], b.shape[1] - i); b[:, i:i + m] += x[:, :m] * g
vo = np.zeros((2, N)); nxt = None
for i, (t, text) in enumerate(LINES):
    s, sr = K.create(text, voice='af_heart', speed=1.05, lang='en-us')
    x = np.asarray(s, dtype=np.float64); x = np.interp(np.arange(int(len(x) * SR / sr)) / SR, np.arange(len(x)) / sr, x)
    end = t + len(x) / SR; lim = LINES[i + 1][0] if i + 1 < len(LINES) else TOTAL
    print(f"{t:5.1f}-{end:5.1f}  next {lim:5.1f}  {'OVERLAP' if end > lim - 0.1 else 'ok'}  {text[:50]}")
    place(vo, mono(x), t)
vo *= 0.13 / np.sqrt((vo ** 2).mean() + 1e-12) * np.sqrt(0.3)
tt = lambda d: np.arange(int(d * SR)) / SR
def kick(): t = tt(0.42); ph = np.cumsum(50 + 110 * np.exp(-t * 28)) / SR * 2 * np.pi; return mono(np.sin(ph) * np.exp(-t * 7.5))
def hat(): t = tt(0.06); return mono(np.diff(rng.standard_normal(len(t)), prepend=0) * np.exp(-t * 70) * 0.2)
def pluck(f): t = tt(0.5); return mono(sum(np.sin(2 * np.pi * f * k * t) / k for k in (1, 2, 3)) * np.exp(-t * 9) * 0.16)
def pad(fs, d): t = tt(d); y = sum(np.sin(2 * np.pi * f * t + i) for i, f in enumerate(fs)) / len(fs); return mono(y * np.minimum(1, t / 0.6) * np.minimum(1, (d - t) / 0.6) * 0.14)
def whoosh(d=0.45): x = tt(d); y = np.convolve(rng.standard_normal(len(x)), np.ones(24) / 24, 'same'); return mono(y * np.sin(np.pi * np.clip(x / d, 0, 1)) ** 2 * 0.9)
chords = [[220, 261.63, 329.63, 110], [174.61, 220, 261.63, 87.31], [261.63, 329.63, 392, 130.81], [196, 246.94, 293.66, 98]]
bed = np.zeros((2, N))
for b in range(int(TOTAL / 0.5)):
    t0 = b * 0.5; ch = chords[(b // 4) % 4]
    if b % 4 == 0: place(bed, pad(ch, 2.0), t0)
    if b % 2 == 0: place(bed, kick(), t0, 0.7); place(bed, pluck(ch[(b // 2) % 3] * 2), t0 + 0.25, 0.8)
    place(bed, hat(), t0 + 0.25, 0.7)
g = np.interp(np.arange(N) / SR, [0, 4.0, 4.5, 58.0, 59.8], [0.35, 0.35, 1.0, 1.0, 0.0]); bed *= g
bed *= 0.07 / (np.sqrt((bed[:, int(10 * SR):int(50 * SR)] ** 2).mean()) + 1e-9)
sfx = np.zeros((2, N))
for c in (4.5, 9, 19, 27, 39, 47, 54): place(sfx, whoosh(), c - 0.2, 0.7)
env = np.convolve(np.abs(vo).max(0), np.ones(int(0.12 * SR)) / int(0.12 * SR), 'same'); duck = 1 - 0.6 * np.clip(env / 0.03, 0, 1)
duck = np.convolve(duck, np.ones(int(0.15 * SR)) / int(0.15 * SR), 'same')
out = (vo + bed * duck + sfx * 0.7).T
def wav(p, a):
    with wave.open(p, 'wb') as w: w.setnchannels(2); w.setsampwidth(2); w.setframerate(SR); w.writeframes((np.clip(a, -1, 1) * 32767).astype('<i2').tobytes())
wav('out/first/pre.wav', out / np.abs(out).max() * 0.5)
m = subprocess.run(['ffmpeg', '-hide_banner', '-nostats', '-i', 'out/first/pre.wav', '-af', 'ebur128', '-f', 'null', '-'], capture_output=True, text=True).stderr
lufs = float(re.findall(r'I:\s+(-?[\d.]+) LUFS', m)[-1]); gain = 10 ** ((-14.0 - lufs) / 20)
subprocess.run(['ffmpeg', '-v', 'error', '-y', '-i', 'out/first/pre.wav', '-af', f'volume={gain:.4f},alimiter=limit=0.84:attack=3:release=80:level=disabled', 'out/first/audio.wav'], check=True)
subprocess.run(['ffmpeg', '-v', 'error', '-y', '-i', sys.argv[1], '-i', 'out/first/audio.wav', '-map', '0:v', '-map', '1:a', '-c:v', 'copy', '-c:a', 'aac', '-b:a', '192k', '-shortest', sys.argv[2]], check=True)
print('done', lufs)
