#!/usr/bin/env python3
"""Long promo narration: Kokoro (local) with a mood per line (voice blend, speed, pitch, room, gain) -> public/vo_long/*.wav + public/timeline_long.json.
Scene starts snap to the 120 BPM grid (0.5 s)."""
import json, math, os, subprocess, numpy as np, soundfile as sf
from kokoro_onnx import Kokoro
K = Kokoro('/tmp/kk/kokoro.onnx', '/tmp/kk/voices.bin'); OUT = 'public/vo_long'; os.makedirs(OUT, exist_ok=True)
# mood: (voice blend [(name, weight)], speed, pitch semitones, reverb 0-1, gain dB)
M = {
 'intimate': ([('af_nicole', .65), ('af_heart', .35)], .90, -0.6, .35, -1.5),
 'warm':     ([('af_heart', 1)], 1.00, 0.0, 0.0, 0),
 'bright':   ([('af_heart', .55), ('af_bella', .45)], 1.12, 0.9, 0.0, 0.5),
 'punch':    ([('af_bella', .7), ('af_heart', .3)], 1.02, -0.4, 0.0, 1.8),
 'dry':      ([('af_sarah', .6), ('af_heart', .4)], 1.04, -1.0, 0.0, 0),
 'relief':   ([('af_heart', 1)], 0.93, 0.5, 0.15, 0),
 'finale':   ([('af_heart', .6), ('af_bella', .4)], 0.95, -0.5, .3, 1.5),
}
L = [
 ('H1', "Your messages.", 'intimate'),
 ('H2', "Nobody else's.", 'punch'),
 ('T1', "This is PrivCord.", 'bright'),
 ('T2', "A private messenger. With no company in the middle.", 'warm'),
 ('P1', "Most apps? They send every message through someone else's server.", 'dry'),
 ('P2', "PrivCord doesn't. It goes straight to them.", 'relief'),
 ('S1', "It's encrypted on your device, and only they can open it.", 'warm'),
 ('A1', "Adding a friend? Just scan a QR code.", 'bright'),
 ('A2', "Or share six little words.", 'bright'),
 ('N1', "No phone number.", 'punch'),
 ('N2', "No account.", 'punch'),
 ('N3', "No server that reads.", 'punch'),
 ('C1', "Then, just talk.", 'warm'),
 ('X1', "Send voice notes. Photos. Reactions.", 'bright'),
 ('X2', "Sent. Delivered. Read. You always know.", 'warm'),
 ('G1', "Groups of up to ten!", 'bright'),
 ('D1', "Your laptop and your phone? They stay in step.", 'warm'),
 ('B1', "Friend offline? Your message just waits, sealed, until they're back.", 'warm'),
 ('F1', "Send files up to two gigabytes, in a direct chat, straight from one device to another.", 'bright'),
 ('B2', "No internet? Your devices can still sync, over Wi-Fi, or Bluetooth.", 'bright'),
 ('BK', "Back up your chats, locked with your passphrase.", 'warm'),
 ('DL', "Changed your mind? Delete it, for everyone.", 'dry'),
 ('V1', "Make it look the way you like.", 'warm'),
 ('R1', "Run your own server, on a Raspberry Pi, or an old laptop.", 'bright'),
 ('R2', "Or run none at all.", 'relief'),
 ('K1', "You hold the keys.", 'intimate'),
 ('O1', "On Android, Windows, and Linux.", 'bright'),
 ('E1', "PrivCord. Private by design.", 'finale'),
]
def style(blend):
    v = sum(w * K.get_voice_style(n) for n, w in blend); return v
G = 0.5; LEAD = 0.12; PAD = 0.28; lines = []; t = 0.0
for id_, text, mood in L:
    f = f'{OUT}/{id_}.wav'; blend, sp, pitch, rev, gain = M[mood]
    if not os.path.exists(f):
        s, sr = K.create(text, voice=style(blend), speed=sp, lang='en-us'); sf.write(f + '.raw.wav', s, sr)
        af = [f'rubberband=pitch={2 ** (pitch / 12):.4f}'] if pitch else []
        if rev: af.append(f'aecho=0.8:0.6:{int(60 + 90 * rev)}|{int(120 + 160 * rev)}:{0.25 * rev + .05:.2f}|{0.18 * rev + .03:.2f}')
        af.append(f'volume={gain}dB'); af.append('apad=pad_dur=0.2')
        subprocess.run(['ffmpeg', '-v', 'error', '-y', '-i', f + '.raw.wav', '-af', ','.join(af), '-ar', '24000', f], check=True); os.remove(f + '.raw.wav')
    info = sf.info(f); dur = info.frames / info.samplerate - 0.2
    scene = max(1.5, math.ceil((LEAD + dur + PAD) / G - 1e-9) * G)
    lines.append(dict(id=id_, text=text, mood=mood, start=t, vo=t + LEAD, dur=round(dur, 3), len=scene)); t += scene
total = t + 1.0 if False else t
json.dump(dict(fps=30, total=total, lines=lines), open('public/timeline_long.json', 'w'), indent=1)
for l in lines: print(f"{l['id']} {l['start']:5.1f} +{l['len']:.1f} ({l['dur']:.2f}s {l['mood']}) {l['text'][:50]}")
print('total', total)
