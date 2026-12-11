#!/usr/bin/env python3
"""Chatterbox (Resemble AI, MIT, local, CPU) takes for every line of the long promo. Run with a venv that has chatterbox-tts + torch.
Two takes per line (different seed / pacing), raw files in public/vo_cb/<id>_<n>.wav. Existing files are kept."""
import os, sys, random
try:
    import torch, torchaudio as ta
except ImportError:
    torch = ta = None
sys.path.insert(0, os.path.dirname(__file__))
if torch: torch.set_num_threads(4)
try:
    from chatterbox.tts import ChatterboxTTS
except ImportError:  # only the LINES table is needed by pick_cb.py
    ChatterboxTTS = None
# id: (script, exaggeration, cfg_weight, temperature)  -- script written for speech: contractions, questions, fragments
LINES = {
 'H1': ("Your messages.", .35, .5, .7),
 'H2': ("Nobody else's.", .85, .3, .8),
 'T1': ("This is PrivCord.", .85, .3, .8),
 'T2': ("A private messenger. With no company in the middle.", .6, .4, .8),
 'P1': ("Most apps? They send every message through someone else's server.", .5, .4, .8),
 'P2': ("PrivCord doesn't. It goes straight to them.", .6, .35, .8),
 'S1': ("It's encrypted on your device, and only they can open it.", .5, .45, .75),
 'A1': ("Adding a friend? Just scan a QR code.", .7, .35, .8),
 'A2': ("Or share six little words.", .7, .35, .8),
 'N1': ("No phone number.", .9, .3, .8),
 'N2': ("No account.", .9, .3, .8),
 'N3': ("No server that reads.", .9, .3, .8),
 'C1': ("Then, just talk.", .5, .45, .75),
 'X1': ("Send voice notes. Photos. Reactions.", .75, .35, .8),
 'X2': ("Sent. Delivered. Read. You always know.", .55, .4, .75),
 'G1': ("Groups of up to ten!", .8, .35, .8),
 'D1': ("Your laptop and your phone? They stay in step.", .55, .4, .75),
 'B1': ("Friend offline? Your message just waits, sealed, until they're back.", .55, .4, .75),
 'F1': ("Send files up to two gigabytes, in a direct chat, straight from one device to another.", .7, .35, .8),
 'B2': ("No internet? Your devices can still sync, over Wi-Fi, or Bluetooth.", .65, .35, .8),
 'BK': ("Back up your chats, locked with your passphrase.", .5, .45, .75),
 'DL': ("Changed your mind? Delete it, for everyone.", .5, .4, .8),
 'V1': ("Make it look the way you like.", .55, .4, .75),
 'R1': ("Run your own server, on a Raspberry Pi, or an old laptop.", .7, .35, .8),
 'R2': ("Or run none at all.", .5, .45, .75),
 'K1': ("You hold the keys.", .4, .5, .7),
 'O1': ("On Android, Windows, and Linux.", .75, .35, .8),
 'E1': ("PrivCord. Private by design.", .85, .3, .8),
}
BRANDS = os.environ.get('BRANDS', 'Privcord|Priv-cord|Privcord.|Priv Cord').split('|')  # spellings tried in turn, so some takes say it as one word
REF = {'audio_prompt_path': os.environ['REF']} if os.environ.get('REF') else {}  # reference voice (a clip we are allowed to use)
if __name__ == '__main__':
    m = ChatterboxTTS.from_pretrained(device='cpu'); OUT = os.environ.get('CB_DIR', 'public/vo_cb') + ''; only = sys.argv[1:] 
    TAKES = int(os.environ.get('TAKES', 2))
    for take in range(1, TAKES + 1):
        for id_, (txt, ex, cfg, temp) in LINES.items():
            f = f'{OUT}/{id_}_{take}.wav'
            if os.path.exists(f) or (only and id_ not in only): continue
            torch.manual_seed(100 * take + sum(map(ord, id_))); random.seed(take)
            w = m.generate(txt.replace('PrivCord', BRANDS[take % len(BRANDS)]), **REF, exaggeration=min(1.0, ex + .1 * (take % 2 == 0)), cfg_weight=max(.2, cfg - .1 * (take % 2 == 0)), temperature=temp)
            ta.save(f, w, m.sr); print(id_, take, round(w.shape[-1] / m.sr, 2), flush=True)
