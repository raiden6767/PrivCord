#!/usr/bin/env python3
"""Mix from public/timeline.json: Kokoro narration, a synthesised 120 BPM house bed (every beat on the half-second grid the cuts sit on), and synthesised sfx. No samples, no API."""
import json, subprocess, wave, numpy as np, re
SR = 44100; T = json.load(open('public/timeline.json')); N = int(T['total'] * SR); L = {l['id']: l for l in T['lines']}
rng = np.random.default_rng(7)
def decode(p):
    c = ['ffmpeg', '-v', 'error', '-i', p, '-f', 'f32le', '-ac', '2', '-ar', str(SR), '-']
    return np.frombuffer(subprocess.run(c, capture_output=True).stdout, '<f4').reshape(-1, 2).T.copy()
def place(b, x, t, g=1.0):
    i = int(t * SR)
    if i < 0 or i >= b.shape[1]: return
    m = min(x.shape[1], b.shape[1] - i); b[:, i:i + m] += x[:, :m] * g
def mono(y): return np.stack([y, y])
tt = lambda d: np.arange(int(d * SR)) / SR
# ---- voice
vo = np.zeros((2, N))
for l in T['lines']: place(vo, decode(f"public/vo/{l['id']}.wav"), l['vo'])
vo *= 0.13 / np.sqrt((vo ** 2).mean() + 1e-12) * np.sqrt(0.3)
# ---- instruments
def kick():
    t = tt(0.42); f = 50 + 110 * np.exp(-t * 28); ph = np.cumsum(f) / SR * 2 * np.pi
    return mono(np.sin(ph) * np.exp(-t * 7.5) * 1.0)
def hat(open_=False):
    t = tt(0.22 if open_ else 0.06); n = rng.standard_normal(len(t)); n = np.diff(n, prepend=0)
    return mono(n * np.exp(-t * (14 if open_ else 70)) * 0.22)
def clap():
    t = tt(0.2); n = rng.standard_normal(len(t)); n = np.convolve(n, np.ones(6) / 6, 'same')
    return mono(n * np.exp(-t * 22) * 0.4)
def bass(freq, d=0.45):
    t = tt(d); saw = 2 * ((t * freq) % 1) - 1; y = np.tanh(2.2 * (np.sin(2 * np.pi * freq * t) * 0.8 + saw * 0.25)) * np.exp(-t * 4.5)
    return mono(y * 0.5)
def pluck(freq, d=0.5):
    t = tt(d); y = sum(np.sin(2 * np.pi * freq * k * t) / k for k in (1, 2, 3)) * np.exp(-t * 9); return mono(y * 0.16)
def pad(freqs, d):
    t = tt(d); y = sum(np.sin(2 * np.pi * f * t + i) for i, f in enumerate(freqs)) / len(freqs)
    env = np.minimum(1, t / 0.6) * np.minimum(1, (d - t) / 0.6); return mono(y * env * 0.12)
# ---- bed: 8 beats x 0.5 s = 4 s bars. Am - F - C - G, one chord per 2 s bar
chords = [(110.0, [220, 261.63, 329.63]), (87.31, [174.61, 220, 261.63]), (130.81, [261.63, 329.63, 392]), (98.0, [196, 246.94, 293.66])]
bed = np.zeros((2, N)); bt = 0.5; nb = int(T['total'] / bt)
for b in range(nb):
    t0 = b * bt; bar = (b // 4) % 4; root, ch = chords[bar]
    if b % 4 == 0: place(bed, pad(ch + [root * 2], 2.0), t0, 1.0)
    place(bed, kick(), t0, 1.0)
    if b % 2 == 1: place(bed, clap(), t0, 0.8)
    place(bed, hat(), t0 + bt / 2, 0.8)
    if b % 4 == 3: place(bed, hat(True), t0 + bt / 2, 0.7)
    place(bed, bass(root if b % 2 == 0 else root * 1.5), t0 + bt / 2, 0.9)
    if b % 2 == 0: place(bed, pluck(ch[(b // 2) % 3] * 2), t0 + 0.25, 0.9)
# arrangement: breathing intro (no drums under the first line), full from L1, thin under the silence, big at the end
t = np.arange(N) / SR
g = np.interp(t, [0, L['L1']['start'] - 0.5, L['L1']['start'], T['total'] - 2.0, T['total'] - 0.2], [0.0, 0.0, 1.0, 1.0, 0.0])
bed *= g
bed *= 0.085 / (np.sqrt((bed[:, int(L['A0']['start'] * SR):int(L['R0']['start'] * SR)] ** 2).mean()) + 1e-9)
# ---- sfx
s = np.zeros((2, N))
def whoosh(d=0.5):
    x = tt(d); n = rng.standard_normal(len(x)); k = 24; y = np.convolve(n, np.ones(k) / k, 'same'); env = np.sin(np.pi * np.clip(x / d, 0, 1)) ** 2
    return mono(y * env * 0.9)
def tick():
    x = tt(0.08); return mono(np.sin(2 * np.pi * 1800 * x) * np.exp(-x * 60) * 0.5)
def impact():
    x = tt(1.4); f = 55 * np.exp(-x * 1.2) + 35; y = np.sin(np.cumsum(f) / SR * 2 * np.pi) * np.exp(-x * 3.2) + 0.15 * rng.standard_normal(len(x)) * np.exp(-x * 12); return mono(y * 0.9)
cuts = [l['start'] for l in T['lines'][1:]]
for c_ in cuts: place(s, whoosh(0.4), c_ - 0.22, 0.8)
place(s, impact(), L['E0']['start'], 0.9)
place(s, impact(), L['L1']['start'], 0.6)
def word_t(id_, i):  # same char-proportional rule as src/time.ts
    l = L[id_]; ws = l['text'].split(); wt = [len(w) + (6 if re.search(r'[.,:?]$', w) else 0) for w in ws]; return l['vo'] + sum(wt[:i]) / sum(wt) * l['dur']
for w_ in [word_t('A2', 1), word_t('A2', 4), word_t('A2', 6)]: place(s, tick(), w_, 1.0)
# ---- mix: bed ducks under the voice
env = np.abs(vo).max(0); k = int(0.12 * SR); env = np.convolve(env, np.ones(k) / k, 'same'); duck = 1 - 0.6 * np.clip(env / 0.03, 0, 1)
duck = np.convolve(duck, np.ones(int(0.15 * SR)) / int(0.15 * SR), 'same')
out = (vo + bed * duck + s * 0.8).T
def wav(path, a):
    with wave.open(path, 'wb') as w: w.setnchannels(2); w.setsampwidth(2); w.setframerate(SR); w.writeframes((np.clip(a, -1, 1) * 32767).astype('<i2').tobytes())
wav('out/pre.wav', out / np.abs(out).max() * 0.5)
m_ = subprocess.run(['ffmpeg', '-hide_banner', '-nostats', '-i', 'out/pre.wav', '-af', 'ebur128', '-f', 'null', '-'], capture_output=True, text=True).stderr
lufs = float(re.findall(r'I:\s+(-?[\d.]+) LUFS', m_)[-1]); gain = 10 ** ((-14.0 - lufs) / 20)
subprocess.run(['ffmpeg', '-v', 'error', '-y', '-i', 'out/pre.wav', '-af', f'volume={gain:.4f},alimiter=limit=0.84:attack=3:release=80:level=disabled', 'out/audio.wav'])
sp = np.abs(vo).max(0) > 0.02; print('voice over bed', round(20 * np.log10(np.sqrt((vo[:, sp] ** 2).mean()) / np.sqrt(((bed * duck)[:, sp] ** 2).mean())), 1), 'dB; pre-limit LUFS', lufs)
