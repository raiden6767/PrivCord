#!/usr/bin/env python3
"""Choose the cleaner Chatterbox take per line and write the processed clip to public/vo_long/<id>.wav (what timeline_long.py / audio_long.py read).
Heuristic only (no listening): reject clipped or glitchy takes (long internal silences, clipping), prefer the take that sounds least rambling (shorter, fewer long pauses)."""
import sys, os; sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import glob, json, os, re, difflib, subprocess, numpy as np, soundfile as sf, shutil
from gen_cb import LINES  # needs chatterbox importable; only the table is used
CB = os.environ.get('CB_DIR', 'public/vo_cb')
os.makedirs('public/vo_long', exist_ok=True); os.makedirs('public/vo_kokoro', exist_ok=True)
for f in glob.glob('public/vo_long/*.wav'): shutil.move(f, 'public/vo_kokoro/' + os.path.basename(f)) if not os.path.exists('public/vo_kokoro/' + os.path.basename(f)) else os.remove(f)
def trim(x, sr, db=-42):
    a = np.abs(x); th = 10 ** (db / 20) * max(a.max(), 1e-6) ** 0 ; idx = np.where(a > th)[0]
    return x[max(0, idx[0] - int(.04 * sr)): idx[-1] + int(.08 * sr)] if len(idx) else x
def score(x, sr):
    a = np.abs(x); win = int(.05 * sr); e = np.convolve(a, np.ones(win) / win, 'same'); quiet = e < 10 ** (-40 / 20)
    runs = np.diff(np.concatenate([[0], quiet.astype(int), [0]])); st = np.where(runs == 1)[0]; en = np.where(runs == -1)[0]
    longest = (en - st).max() / sr if len(st) else 0.0
    return len(x) / sr + 3 * max(0, longest - .5) + 5 * (a.max() >= .99)
ids = sorted({os.path.basename(f).split('_')[0] for f in glob.glob(CB + '/*_*.wav')})
ASR = json.load(open(CB + '/asr.json')) if os.path.exists(CB + '/asr.json') else {}
def norm(t):
    t = t.lower().replace('-', ' ').replace('10', 'ten').replace('2gb', 'two gigabytes').replace('2 gb', 'two gigabytes')
    t = re.sub(r'pri[bv]e? ?[cg]or[de]|pre ?court|print corps', 'privcord', t)
    return re.sub(r'[^a-z ]', '', t).replace('  ', ' ').strip()
def brand_gap(id_, k):
    a = ASR.get(k)
    if 'PrivCord' not in LINES[id_][0] or not isinstance(a, dict): return 0
    w = a['w']
    if any(re.match(r'pri[bv]-?[cg]or', t.lower()) for t, _, _ in w): return 0  # said as one word
    return 1.0 if not any(re.match(r'priv', t.lower()) for t, _, _ in w) else _split_gap(w)
def _split_gap(w):
    for i, (t, st, en) in enumerate(w):
        if re.match(r'priv', t.lower().strip('.,!?')) and len(t.strip('.,!?')) <= 5 and i + 1 < len(w): return max(0.0, w[i + 1][1] - en) + .15
    return 0
def wrong(id_, k): return 1 - difflib.SequenceMatcher(None, norm(LINES[id_][0]), norm((ASR.get(k) or {'t': LINES[id_][0]})['t'] if isinstance(ASR.get(k), dict) else ASR.get(k, LINES[id_][0]))).ratio()
rows = []
for id_ in ids:
    best = None
    for f in sorted(glob.glob(f'{CB}/{id_}_*.wav')):
        x, sr = sf.read(f); x = x if x.ndim == 1 else x[:, 0]; x = trim(x, sr); s = score(x, sr) + 40 * wrong(id_, os.path.basename(f)) + 20 * brand_gap(id_, os.path.basename(f))
        if best is None or s < best[0]: best = (s, f, x, sr)
    s, f, x, sr = best; x = x / (np.sqrt((x ** 2).mean()) + 1e-9) * 0.08; x = np.clip(x, -.98, .98)
    tmp = f'public/vo_long/{id_}.tmp.wav'; sf.write(tmp, x, sr)
    subprocess.run(['ffmpeg', '-v', 'error', '-y', '-i', tmp, '-af', 'highpass=f=70,afade=t=in:d=0.02,apad=pad_dur=0.2', '-ar', '24000', f'public/vo_long/{id_}.wav'], check=True); os.remove(tmp)
    rows.append((id_, os.path.basename(f), round(len(x) / sr, 2)))
for r in rows: print(*r)
