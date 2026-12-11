#!/usr/bin/env python3
"""Mix for the long promo: mood-processed Kokoro voice (public/vo_long) + synthesised 120 BPM bed + sfx on cuts. -> out/long-audio.wav"""
import json, subprocess, wave, re, numpy as np
SR = 44100; T = json.load(open('public/timeline_long.json')); TOT = T['total'] + 0.8; N = int(TOT * SR); LS = {l['id']: l for l in T['lines']}; rng = np.random.default_rng(11)
def decode(p): return np.frombuffer(subprocess.run(['ffmpeg', '-v', 'error', '-i', p, '-f', 'f32le', '-ac', '2', '-ar', str(SR), '-'], capture_output=True).stdout, '<f4').reshape(-1, 2).T.copy()
def place(b, x, t, g=1.0):
    i = int(t * SR)
    if i < 0 or i >= b.shape[1]: return
    m = min(x.shape[1], b.shape[1] - i); b[:, i:i + m] += x[:, :m] * g
mono = lambda y: np.stack([y, y]); tt = lambda d: np.arange(int(d * SR)) / SR
vo = np.zeros((2, N))
for l in T['lines']:
    x = decode(f"public/vo_long/{l['id']}.wav"); x /= max(1e-6, np.sqrt((x ** 2).mean())) / 0.09 if False else 1  # keep per-mood loudness
    place(vo, x, l['vo'])
vo *= 0.13 / np.sqrt((vo[:, np.abs(vo).max(0) > 0.01] ** 2).mean() + 1e-12) * np.sqrt(0.3) if False else 1.0
rms = np.sqrt((vo[:, np.abs(vo).max(0) > 0.01] ** 2).mean()); vo *= 0.13 / rms
def kick(): t = tt(0.4); return mono(np.sin(np.cumsum(50 + 110 * np.exp(-t * 28)) / SR * 2 * np.pi) * np.exp(-t * 7.5))
def hat(o=False): t = tt(0.2 if o else 0.06); return mono(np.diff(rng.standard_normal(len(t)), prepend=0) * np.exp(-t * (14 if o else 70)) * 0.22)
def clap(): t = tt(0.2); return mono(np.convolve(rng.standard_normal(len(t)), np.ones(6) / 6, 'same') * np.exp(-t * 22) * 0.4)
def bass(f): t = tt(0.45); return mono(np.tanh(2.2 * (np.sin(2 * np.pi * f * t) * .8 + (2 * ((t * f) % 1) - 1) * .25)) * np.exp(-t * 4.5) * 0.5)
def pluck(f): t = tt(0.5); return mono(sum(np.sin(2 * np.pi * f * k * t) / k for k in (1, 2, 3)) * np.exp(-t * 9) * 0.16)
def pad(fs, d): t = tt(d); y = sum(np.sin(2 * np.pi * f * t + i) for i, f in enumerate(fs)) / len(fs); return mono(y * np.minimum(1, t / .6) * np.minimum(1, (d - t) / .6) * 0.12)
def whoosh(d=0.4): x = tt(d); return mono(np.convolve(rng.standard_normal(len(x)), np.ones(24) / 24, 'same') * np.sin(np.pi * np.clip(x / d, 0, 1)) ** 2 * 0.9)
def impact(): x = tt(1.4); y = np.sin(np.cumsum(55 * np.exp(-x * 1.2) + 35) / SR * 2 * np.pi) * np.exp(-x * 3.2) + 0.15 * rng.standard_normal(len(x)) * np.exp(-x * 12); return mono(y * 0.9)
def tick(f=1800): x = tt(0.08); return mono(np.sin(2 * np.pi * f * x) * np.exp(-x * 60) * 0.5)
def riser(d): x = tt(d); y = np.convolve(rng.standard_normal(len(x)), np.ones(8) / 8, 'same') * (x / d) ** 2; return mono(y * 0.5)
chords = [(110.0, [220, 261.63, 329.63]), (87.31, [174.61, 220, 261.63]), (130.81, [261.63, 329.63, 392]), (98.0, [196, 246.94, 293.66])]
bed = np.zeros((2, N))
for b in range(int(TOT / 0.5)):
    t0 = b * .5; root, ch = chords[(b // 4) % 4]
    if b % 4 == 0: place(bed, pad(ch + [root * 2], 2.0), t0)
    place(bed, kick(), t0)
    if b % 2 == 1: place(bed, clap(), t0, .8)
    place(bed, hat(), t0 + .25, .8)
    if b % 4 == 3: place(bed, hat(True), t0 + .25, .7)
    place(bed, bass(root if b % 2 == 0 else root * 1.5), t0 + .25, .9)
    if b % 2 == 0: place(bed, pluck(ch[(b // 2) % 3] * 2), t0 + .125, .9)
    if b % 2 == 1: place(bed, pluck(ch[(b // 2 + 1) % 3] * 4), t0 + .125, .5)
t = np.arange(N) / SR
S = lambda i: LS[i]['start']
g = np.interp(t, [0, S('T1') - .5, S('T1'), S('K1') - .2, S('K1'), S('O1') - .2, S('O1'), TOT - 1.2, TOT - .1],
              [0.0, 0.0, 1.0, 1.0, 0.35, 0.35, 1.2, 1.2, 0.0])
bed *= g; bed *= 0.085 / (np.sqrt((bed[:, int(S('A1') * SR):int(S('R1') * SR)] ** 2).mean()) + 1e-9)
sfx = np.zeros((2, N))
for l in T['lines'][1:]: place(sfx, whoosh(), l['start'] - .22, .8)
for i in ('T1', 'E1'): place(sfx, impact(), S(i), .8)
place(sfx, impact(), S('H2'), .6); place(sfx, riser(1.5), S('T1') - 1.5, .7); place(sfx, riser(1.5), S('E1') - 1.5, .7)
for i in ('N1', 'N2', 'N3'): place(sfx, impact(), S(i) + .12, .45)
for k in range(6): place(sfx, tick(1500 + 120 * k), S('A2') + (6 + k * 4) / 30 + .0, .8)
for k, i in enumerate((1, 3, 4)): place(sfx, tick(1200 + 300 * k), LS['X1']['vo'] + (sum(len(w) + (6 if re.search(r'[.,:?]$', w) else 0) for w in LS['X1']['text'].split()[:i]) / sum(len(w) + (6 if re.search(r'[.,:?]$', w) else 0) for w in LS['X1']['text'].split())) * LS['X1']['dur'] - .05, .9)
for k in range(3): place(sfx, tick(1000 + 400 * k), S('X2') + .3 + k * .75, .9)
env = np.convolve(np.abs(vo).max(0), np.ones(int(.12 * SR)) / int(.12 * SR), 'same'); duck = 1 - .6 * np.clip(env / .03, 0, 1); duck = np.convolve(duck, np.ones(int(.15 * SR)) / int(.15 * SR), 'same')
out = (vo + bed * duck + sfx * .8).T
def wav(p, a):
    with wave.open(p, 'wb') as w: w.setnchannels(2); w.setsampwidth(2); w.setframerate(SR); w.writeframes((np.clip(a, -1, 1) * 32767).astype('<i2').tobytes())
wav('out/long-pre.wav', out / np.abs(out).max() * .5)
m = subprocess.run(['ffmpeg', '-hide_banner', '-nostats', '-i', 'out/long-pre.wav', '-af', 'ebur128', '-f', 'null', '-'], capture_output=True, text=True).stderr
lufs = float(re.findall(r'I:\s+(-?[\d.]+) LUFS', m)[-1]); gain = 10 ** ((-14 - lufs) / 20)
subprocess.run(['ffmpeg', '-v', 'error', '-y', '-i', 'out/long-pre.wav', '-af', f'volume={gain:.4f},alimiter=limit=0.84:attack=3:release=80:level=disabled', 'out/long-audio.wav'], check=True)
print('lufs', lufs, 'total', TOT)
