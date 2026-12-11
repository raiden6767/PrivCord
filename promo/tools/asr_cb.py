#!/usr/bin/env python3
"""Transcribe every Chatterbox take with a local Whisper (faster-whisper, base.en) -> public/vo_cb/asr.json. Run with a venv that has faster-whisper."""
import glob, json, os, subprocess, numpy as np
from faster_whisper import WhisperModel
m = WhisperModel('base.en', device='cpu', compute_type='int8'); P = os.environ.get('CB_DIR', 'public/vo_cb') + '/asr.json'; R = json.load(open(P)) if os.path.exists(P) else {}
dec = lambda p: np.frombuffer(subprocess.run(['ffmpeg', '-v', 'error', '-i', p, '-f', 'f32le', '-ac', '1', '-ar', '16000', '-'], capture_output=True).stdout, '<f4')
for f in sorted(glob.glob(os.environ.get('CB_DIR', 'public/vo_cb') + '/*_*.wav')):
    k = os.path.basename(f)
    if k not in R: ws = [w for sg in m.transcribe(dec(f), language='en', word_timestamps=True)[0] for w in sg.words]; R[k] = {'t': ''.join(w.word for w in ws).strip() and ' '.join(w.word.strip() for w in ws), 'w': [(w.word.strip(), round(w.start, 2), round(w.end, 2)) for w in ws]}
json.dump(R, open(P, 'w'), indent=1)
