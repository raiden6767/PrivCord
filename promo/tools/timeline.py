#!/usr/bin/env python3
"""Narration -> Kokoro clips (local, no API) -> public/timeline.json. Every scene start is derived from the clip lengths and snapped to the 120 BPM grid (0.5 s)."""
import json, math, os, soundfile as sf
from kokoro_onnx import Kokoro
K = Kokoro('/tmp/kk/kokoro.onnx', '/tmp/kk/voices.bin')
OUT = 'public/vo'
L = [  # id, text, extra gap (s) before
 ('L0', "Your messages. Nobody else's.", 0),
 ('L1', "This is PrivCord.", 0),
 ('L2', "A private messenger, with no company in the middle.", 0),
 ('A0', "Add a friend. A QR code, or six words.", 0),
 ('A1', "Sealed on your device. Opened only on theirs.", 0),
 ('A2', "No phone number. No account. No server that reads.", 0),
 ('D0', "Link your laptop and phone. They stay in step.", 0),
 ('F0', "Send files up to two gigabytes.", 0),
 ('R0', "Run your own server, or none.", 0),
 ('E0', "PrivCord. Private by design.", 0),
]
os.makedirs(OUT, exist_ok=True); lines = []; prev_end = 0.0; G = 0.5; LEAD = 0.12
for i, (id_, text, gap) in enumerate(L):
    f = f'{OUT}/{id_}.wav'
    if not os.path.exists(f):
        s, sr = K.create(text, voice='af_heart', speed=1.14, lang='en-us'); sf.write(f, s, sr)
    info = sf.info(f); dur = info.frames / info.samplerate
    start = 0.0 if i == 0 else math.ceil((prev_end + 0.05 + gap) / G - 1e-9) * G
    lines.append(dict(id=id_, text=text, start=start, vo=start + LEAD, dur=round(dur, 3))); prev_end = start + LEAD + dur
total = math.ceil((prev_end + 1.4) / G) * G
json.dump(dict(fps=30, total=total, lines=lines), open('public/timeline.json', 'w'), indent=1)
for l in lines: print(f"{l['id']} {l['start']:6.1f}s vo {l['vo']:6.2f}+{l['dur']:.2f}  {l['text'][:60]}")
print('total', total)
