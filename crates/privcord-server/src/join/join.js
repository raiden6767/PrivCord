(() => {
  'use strict';
  const $ = (id) => document.getElementById(id);
  const K = new Uint32Array([0x428a2f98,0x71374491,0xb5c0fbcf,0xe9b5dba5,0x3956c25b,0x59f111f1,0x923f82a4,0xab1c5ed5,0xd807aa98,0x12835b01,0x243185be,0x550c7dc3,0x72be5d74,0x80deb1fe,0x9bdc06a7,0xc19bf174,0xe49b69c1,0xefbe4786,0x0fc19dc6,0x240ca1cc,0x2de92c6f,0x4a7484aa,0x5cb0a9dc,0x76f988da,0x983e5152,0xa831c66d,0xb00327c8,0xbf597fc7,0xc6e00bf3,0xd5a79147,0x06ca6351,0x14292967,0x27b70a85,0x2e1b2138,0x4d2c6dfc,0x53380d13,0x650a7354,0x766a0abb,0x81c2c92e,0x92722c85,0xa2bfe8a1,0xa81a664b,0xc24b8b70,0xc76c51a3,0xd192e819,0xd6990624,0xf40e3585,0x106aa070,0x19a4c116,0x1e376c08,0x2748774c,0x34b0bcb5,0x391c0cb3,0x4ed8aa4a,0x5b9cca4f,0x682e6ff3,0x748f82ee,0x78a5636f,0x84c87814,0x8cc70208,0x90befffa,0xa4506ceb,0xbef9a3f7,0xc67178f2]);
  const W = new Uint32Array(64);
  // SHA-256 of a short ASCII string; returns the 8 state words (enough to count leading zero bits).
  function sha256(str) {
    const n = str.length, total = ((n + 9 + 63) >> 6) << 6, b = new Uint8Array(total);
    for (let i = 0; i < n; i++) b[i] = str.charCodeAt(i);
    b[n] = 0x80;
    const bits = n * 8; b[total - 4] = bits >>> 24; b[total - 3] = bits >>> 16; b[total - 2] = bits >>> 8; b[total - 1] = bits;
    let h0 = 0x6a09e667, h1 = 0xbb67ae85, h2 = 0x3c6ef372, h3 = 0xa54ff53a, h4 = 0x510e527f, h5 = 0x9b05688c, h6 = 0x1f83d9ab, h7 = 0x5be0cd19;
    for (let o = 0; o < total; o += 64) {
      for (let i = 0; i < 16; i++) W[i] = (b[o + 4 * i] << 24) | (b[o + 4 * i + 1] << 16) | (b[o + 4 * i + 2] << 8) | b[o + 4 * i + 3];
      for (let i = 16; i < 64; i++) {
        const a = W[i - 15], c = W[i - 2];
        W[i] = (W[i - 16] + (((a >>> 7) | (a << 25)) ^ ((a >>> 18) | (a << 14)) ^ (a >>> 3)) + W[i - 7] + (((c >>> 17) | (c << 15)) ^ ((c >>> 19) | (c << 13)) ^ (c >>> 10))) | 0;
      }
      let a = h0, bb = h1, c = h2, d = h3, e = h4, f = h5, g = h6, h = h7;
      for (let i = 0; i < 64; i++) {
        const t1 = (h + (((e >>> 6) | (e << 26)) ^ ((e >>> 11) | (e << 21)) ^ ((e >>> 25) | (e << 7))) + ((e & f) ^ (~e & g)) + K[i] + W[i]) | 0;
        const t2 = ((((a >>> 2) | (a << 30)) ^ ((a >>> 13) | (a << 19)) ^ ((a >>> 22) | (a << 10))) + ((a & bb) ^ (a & c) ^ (bb & c))) | 0;
        h = g; g = f; f = e; e = (d + t1) | 0; d = c; c = bb; bb = a; a = (t1 + t2) | 0;
      }
      h0 = (h0 + a) | 0; h1 = (h1 + bb) | 0; h2 = (h2 + c) | 0; h3 = (h3 + d) | 0; h4 = (h4 + e) | 0; h5 = (h5 + f) | 0; h6 = (h6 + g) | 0; h7 = (h7 + h) | 0;
    }
    return [h0, h1, h2, h3, h4, h5, h6, h7];
  }
  const zeros = (words) => { let n = 0; for (const w of words) { if (w === 0) { n += 32; continue; } n += Math.clz32(w); break; } return n; };
  const fail = (m) => { $('err').textContent = m; $('err').hidden = false; $('work').hidden = true; $('go').disabled = false; };

  async function solve(c) {
    $('work').hidden = false; $('workText').textContent = ' Working…'; $('bar').removeAttribute('value');
    let n = 0; const started = Date.now();
    for (;;) {
      const end = Date.now() + 40;
      while (Date.now() < end) { if (zeros(sha256(c.nonce + '|' + n)) >= c.bits) return n; n++; }
      $('workText').textContent = ` Working… ${Math.round((Date.now() - started) / 1000)} s`;
      await new Promise((r) => setTimeout(r, 0));
    }
  }

  async function post(body) {
    const r = await fetch('/join', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
    const j = await r.json().catch(() => ({}));
    if (!r.ok) throw new Error(j.error || `Something went wrong (${r.status}).`);
    return j;
  }

  (async () => {
    let info;
    try { info = await (await fetch('/join/info', { cache: 'no-store' })).json(); } catch { info = { mode: 'off' }; }
    if (info.mode === 'off') { $('lead').textContent = 'This server is not taking new people by itself. Ask its owner for an access token.'; return; }
    $('lead').textContent = info.mode === 'invite' ? 'This server lets people in with an invite code from its owner.' : 'This server lets you in after a short check.';
    $('form').hidden = false; $('invite-row').hidden = info.mode !== 'invite'; $('pow-note').hidden = info.mode !== 'pow';
    $('form').addEventListener('submit', async (e) => {
      e.preventDefault(); $('err').hidden = true; $('go').disabled = true;
      try {
        let res;
        if (info.mode === 'invite') res = await post({ invite: $('code').value.trim() });
        else {
          const c = await (await fetch('/join/challenge', { cache: 'no-store' })).json();
          if (!c.nonce) throw new Error(c.error || 'The server did not give a challenge.');
          const counter = await solve(c);
          res = await post({ challenge: c, counter });
        }
        const scheme = location.protocol === 'https:' ? 'wss' : 'ws';
        $('addr').textContent = `${scheme}://${location.host}/?token=${res.token}`;
        $('form').hidden = true; $('work').hidden = true; $('done').hidden = false; $('copy').focus();
      } catch (x) { fail(x.message); }
    });
    $('copy').addEventListener('click', async () => {
      try { await navigator.clipboard.writeText($('addr').textContent); $('copy').textContent = 'Copied'; }
      catch { const r = document.createRange(); r.selectNodeContents($('addr')); const s = getSelection(); s.removeAllRanges(); s.addRange(r); $('copy').textContent = 'Selected: press Ctrl+C'; }
    });
  })();
})();
