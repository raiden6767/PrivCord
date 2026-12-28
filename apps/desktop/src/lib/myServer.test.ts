import { describe, expect, it } from 'vitest';
import { DEFAULT_NETWORK_CONFIG } from '@duochat/protocol';
import { candidates, discover, isPrivateHost, needsRefresh, overlay, parseSavedServers, refresh, relayUrl, setIdentityChecker, strip, stunFromTurn, verifyPrivateRelay, type FetchLike } from './myServer';

// Taken from a running privcord-server (GET /.well-known/privcord-server and GET /turn).
const ABOUT = {
  name: 'privcord-server',
  requires_token: true,
  relay: { path: '/' },
  turn: { urls: ['turn:203.0.113.7:13578', 'turn:203.0.113.7:13579?transport=tcp'], credentials: '/turn', ttl_secs: 3600 },
};
const TURN = { urls: ABOUT.turn.urls, username: '1795810950:48e2296c', credential: 'c2VjcmV0', ttl: 3600 };

function server(opts: { token?: string; about?: unknown } = {}): FetchLike {
  return async (url, init) => {
    const auth = init?.headers?.Authorization ?? '';
    const ok = !opts.token || auth === `Bearer ${opts.token}`;
    const path = new URL(url).pathname;
    // What the server offers is public, as it is on the real server; only the TURN login needs the token.
    if (path === '/.well-known/privcord-server') return { ok: true, status: 200, json: async () => opts.about ?? ABOUT };
    if (!ok) return { ok: false, status: 401, json: async () => ({}) };
    if (path === '/turn') return { ok: true, status: 200, json: async () => TURN };
    return { ok: false, status: 404, json: async () => ({}) };
  };
}

describe('my server', () => {
  it('probes only the pinned private origin with a fresh challenge and no credentials', async () => {
    const key = 'ab'.repeat(32);
    const profileNamespace = `private-v1-${'cd'.repeat(32)}`;
    const base = 'https://private.example.org';
    const nonces = new Set<string>();
    const fetchProof: typeof fetch = async (input, init) => {
      const url = new URL(String(input));
      expect(url.origin + url.pathname).toBe(`${base}/identity/capabilities`);
      expect(url.hash).toBe('');
      expect(init).toMatchObject({ credentials: 'omit', redirect: 'error', cache: 'no-store' });
      expect(init?.headers).toBeUndefined();
      const nonce = url.searchParams.get('nonce')!;
      expect(nonce).toMatch(/^[a-f0-9]{32}$/);
      nonces.add(nonce);
      return new Response(JSON.stringify({ nonce }));
    };
    setIdentityChecker({
      verify: async () => false, fingerprint: async () => '',
      verifyPrivateProfile: async (pin, nonce, network, proof) =>
        pin === key && network === 'orchard' && JSON.parse(proof).nonce === nonce ? profileNamespace : null,
    });
    try {
      const link = `${base}/#privcord-node=${key}`;
      await expect(verifyPrivateRelay(link, 'orchard', fetchProof)).resolves.toEqual({ base, key, network: 'orchard', profileNamespace });
      await expect(verifyPrivateRelay(link, 'harbor', fetchProof)).rejects.toMatchObject({ kind: 'identity-changed' });
      expect(nonces.size).toBe(2);
      await expect(verifyPrivateRelay(link, 'orchard', async () => new Response('x'.repeat(4097))))
        .rejects.toMatchObject({ kind: 'identity-changed' });
      await expect(verifyPrivateRelay(base, 'orchard', fetchProof)).rejects.toMatchObject({ kind: 'invalid' });
      expect(nonces.size).toBe(2);
    } finally {
      setIdentityChecker(null);
    }
  });

  it('tries https then http for a bare address, and only what was typed otherwise', () => {
    expect(candidates('relay.example.com')).toEqual(['https://relay.example.com', 'http://relay.example.com']);
    expect(candidates('http://10.0.0.5:8787/x')).toEqual(['http://10.0.0.5:8787']);
    expect(candidates('wss://r.example.com/?a=1')).toEqual(['https://r.example.com']);
    expect(candidates('ftp://x')).toEqual([]);
    expect(candidates('a b')).toEqual([]);
    expect(candidates('user@host')).toEqual([]);
  });

  it('never sends a token over plain http to a public host', async () => {
    let asked = false;
    const spy: FetchLike = async () => {
      asked = true;
      return { ok: false, status: 500, json: async () => ({}) };
    };
    await expect(discover('http://relay.example.com', 'tok', spy)).rejects.toMatchObject({ kind: 'invalid' });
    expect(asked).toBe(false);
    expect(isPrivateHost('http://192.168.1.5:8787')).toBe(true);
    expect(isPrivateHost('http://8.8.8.8')).toBe(false);
    expect(isPrivateHost('http://localhost:8787')).toBe(true);
  });

  it('derives STUN from the plain TURN address only', () => {
    expect(stunFromTurn(TURN.urls)).toEqual(['stun:203.0.113.7:13578']);
  });

  it('finds the server and its login', async () => {
    const { saved, info } = await discover('203.0.113.7:8787', 'tok', server({ token: 'tok' }), 1000);
    expect(saved.base).toBe('https://203.0.113.7:8787');
    expect(info.turn?.username).toBe(TURN.username);
    expect(info.turn?.expiresAt).toBe(1000 + 3600_000);
    expect(info.stun).toEqual(['stun:203.0.113.7:13578']);
  });

  it('does not send credentials or keep a legacy route for a scoped private relay', async () => {
    const base = 'https://private.example.org';
    const requests: (string | undefined)[] = [];
    const answer = server({ about: { ...ABOUT, private_network_id: 'orchard' } });
    const fetch: FetchLike = (url, init) => {
      requests.push(init?.headers?.Authorization);
      return answer(url, init);
    };
    const saved = { base, name: 'Former relay', token: 'fixture-only' };
    const info = await refresh(saved, null, fetch);
    expect(info.error).toContain('Private Network');
    expect(requests).toEqual([undefined]);
    expect(overlay(DEFAULT_NETWORK_CONFIG, [{ saved, info }]).signaling).toEqual(DEFAULT_NETWORK_CONFIG.signaling);
  });

  it('says so when the token is missing or wrong', async () => {
    await expect(discover('r.example.com', '', server({ token: 'tok' }))).rejects.toMatchObject({ kind: 'needs-token' });
    await expect(discover('r.example.com', 'bad', server({ token: 'tok' }))).rejects.toMatchObject({ kind: 'unauthorized' });
  });

  it('says so when it is not a PrivCord server or does not answer', async () => {
    await expect(discover('r.example.com', '', server({ about: { name: 'nginx' } }))).rejects.toMatchObject({ kind: 'not-privcord' });
    const down: FetchLike = async () => {
      throw new Error('offline');
    };
    await expect(discover('r.example.com', '', down)).rejects.toMatchObject({ kind: 'unreachable' });
  });

  it('keeps the old answer when a refresh fails', async () => {
    const { saved, info } = await discover('r.example.com', 'tok', server({ token: 'tok' }), 1000);
    const down: FetchLike = async () => {
      throw new Error('offline');
    };
    const again = await refresh(saved, info, down, 2000);
    expect(again.turn).toEqual(info.turn);
    expect(again.error).toMatch(/reach/);
  });

  it('asks again before the login runs out', async () => {
    const { info } = await discover('r.example.com', 'tok', server({ token: 'tok' }), 0);
    expect(needsRefresh(info, 60_000)).toBe(false);
    expect(needsRefresh(info, 3600_000 - 60_000)).toBe(true);
    expect(needsRefresh(null)).toBe(true);
  });

  it('lays the server over the settings and takes it out again', async () => {
    const { saved, info } = await discover('r.example.com', 'tok', server({ token: 'tok' }), Date.now());
    const mine = DEFAULT_NETWORK_CONFIG;
    const merged = overlay(mine, [{ saved, info }]);
    expect(merged.signaling.some((s) => s.kind === 'relay' && s.url === relayUrl(saved))).toBe(true);
    expect(merged.turn.length).toBe(mine.turn.length + 1);
    expect(strip(merged, [{ saved, info }])).toEqual(mine);
    expect(overlay(mine, [])).toBe(mine);
  });

  it('drops bad saved entries and repeats', () => {
    expect(parseSavedServers([{ base: 'r.example.com', token: 1 }, { base: 'https://r.example.com' }, 5, null])).toHaveLength(1);
    expect(parseSavedServers('x')).toEqual([]);
  });
});


// ---- who is answering: the server's key is pinned when it is added and checked before anything is sent to it ----

const KEY_A = 'aa'.repeat(32);
const KEY_B = 'bb'.repeat(32);
const fingerprintOf = (k: string) => k.slice(0, 20).replace(/(.{4})/g, '$1 ').trim();

/** The real check is the Rust crypto; here a signature is "sig:<key>:<nonce>" so a test can make a good or a bad one. */
const checker = {
  verify: async (key: string, nonce: string, sig: string) => sig === `sig:${key}:${nonce}`,
  fingerprint: async (key: string) => fingerprintOf(key),
};

function identified(opts: { key?: string; proveWith?: string; noIdentity?: boolean; token?: string }): { fetch: FetchLike; log: Array<{ path: string; auth: string }> } {
  const log: Array<{ path: string; auth: string }> = [];
  const inner = server({ token: opts.token });
  const fetch: FetchLike = async (url, init) => {
    const u = new URL(url);
    log.push({ path: u.pathname, auth: init?.headers?.Authorization ?? '' });
    if (u.pathname === '/identity') {
      return opts.noIdentity ? { ok: false, status: 404, json: async () => ({}) } : { ok: true, status: 200, json: async () => ({ key: opts.key, fingerprint: fingerprintOf(opts.key ?? '') }) };
    }
    if (u.pathname === '/identity/prove') {
      const nonce = u.searchParams.get('nonce') ?? '';
      const signer = opts.proveWith ?? opts.key ?? '';
      return { ok: true, status: 200, json: async () => ({ key: opts.key, nonce, sig: `sig:${signer}:${nonce}` }) };
    }
    return inner(url, init);
  };
  return { fetch, log };
}

describe('server identity', () => {
  it('pins the key the first time and sends the token only after the server proved it holds it', async () => {
    setIdentityChecker(checker);
    const { fetch, log } = identified({ key: KEY_A, token: 'tok' });
    const { saved, info } = await discover('203.0.113.7:8787', 'tok', fetch, 1000);
    expect(info.identity).toEqual({ state: 'new', key: KEY_A, fingerprint: fingerprintOf(KEY_A) });
    expect(saved.key).toBe(KEY_A);
    const firstWithToken = log.findIndex((r) => r.auth !== '');
    const proved = log.findIndex((r) => r.path === '/identity/prove');
    expect(proved).toBeGreaterThanOrEqual(0);
    expect(firstWithToken).toBeGreaterThan(proved);
  });

  it('is happy with the same server later and refuses a different one without sending it the token', async () => {
    setIdentityChecker(checker);
    const same = identified({ key: KEY_A, token: 'tok' });
    const ok = await discover('203.0.113.7:8787', 'tok', same.fetch, 1000, KEY_A);
    expect(ok.info.identity?.state).toBe('verified');
    const other = identified({ key: KEY_B, token: 'tok' });
    await expect(discover('203.0.113.7:8787', 'tok', other.fetch, 1000, KEY_A)).rejects.toMatchObject({ kind: 'identity-changed' });
    expect(other.log.every((r) => r.auth === '')).toBe(true);
  });

  it('refuses a server that shows the pinned key but cannot sign for it, and one that stops showing a key', async () => {
    setIdentityChecker(checker);
    const faker = identified({ key: KEY_A, proveWith: KEY_B, token: 'tok' });
    await expect(discover('203.0.113.7:8787', 'tok', faker.fetch, 1000, KEY_A)).rejects.toMatchObject({ kind: 'identity-changed' });
    expect(faker.log.every((r) => r.auth === '')).toBe(true);
    const silent = identified({ noIdentity: true, token: 'tok' });
    await expect(discover('203.0.113.7:8787', 'tok', silent.fetch, 1000, KEY_A)).rejects.toMatchObject({ kind: 'identity-changed' });
  });

  it('still works with an older server that has no identity, and says it is unverified', async () => {
    setIdentityChecker(checker);
    const old = identified({ noIdentity: true, token: 'tok' });
    const { saved, info } = await discover('203.0.113.7:8787', 'tok', old.fetch, 1000);
    expect(info.identity?.state).toBe('unverified');
    expect(saved.key).toBeUndefined();
  });

  it('withholds the saved relay until the pinned identity is verified', async () => {
    setIdentityChecker(null);
    const server = identified({ key: KEY_A, token: 'tok' });
    const saved = { base: 'https://203.0.113.7:8787', token: 'tok', name: 'Relay', key: KEY_A };
    expect(overlay(DEFAULT_NETWORK_CONFIG, [{ saved, info: null }])).toEqual(DEFAULT_NETWORK_CONFIG);
    await expect(discover(saved.base, saved.token, server.fetch, 1000, KEY_A))
      .rejects.toMatchObject({ kind: 'identity-changed' });
  });

  it('a pinned relay stays in use when only a refresh failed', async () => {
    setIdentityChecker(checker);
    const saved = { base: 'https://203.0.113.7:8787', token: 'tok', name: 'r', key: KEY_A };
    const good = identified({ key: KEY_A, token: 'tok' });
    const { info } = await discover(saved.base, saved.token, good.fetch, Date.now(), KEY_A);
    const down: FetchLike = async () => {
      throw new Error('offline');
    };
    const failed = await refresh(saved, info, down, Date.now());
    expect(failed.error).not.toBeNull();
    const net = overlay(DEFAULT_NETWORK_CONFIG, [{ saved, info: failed }]);
    expect(net.signaling.some((x) => x.kind === 'relay' && x.url.includes('203.0.113.7'))).toBe(true);
  });

  it('a refresh that finds a different server marks it changed and nothing of it is used', async () => {
    setIdentityChecker(checker);
    const saved = { base: 'https://203.0.113.7:8787', token: 'tok', name: '203.0.113.7:8787', key: KEY_A };
    const other = identified({ key: KEY_B, token: 'tok' });
    const info = await refresh(saved, null, other.fetch, 5000);
    expect(info.identity?.state).toBe('changed');
    expect(info.turn).toBeNull();
    const net = overlay(DEFAULT_NETWORK_CONFIG, [{ saved, info }]);
    expect(net.signaling.some((x) => x.kind === 'relay' && x.url.includes('203.0.113.7'))).toBe(false);
    expect(net.turn.length).toBe(DEFAULT_NETWORK_CONFIG.turn.length);
  });

  it('keeps a valid pinned key when saved servers are read back, and drops junk', () => {
    const out = parseSavedServers([
      { base: 'https://a.example', token: '', name: 'a', key: KEY_A.toUpperCase() },
      { base: 'https://b.example', token: '', name: 'b', key: 'not a key' },
    ]);
    expect(out[0]?.key).toBe(KEY_A);
    expect(out[1]?.key).toBeUndefined();
  });
});

describe('signed node capabilities', () => {
  function node(roles: { relay: boolean; turn: boolean }, valid = true) {
    const legacy = identified({ key: KEY_A, token: 'tok' });
    const paths: { path: string; auth?: string }[] = [];
    const fetch: FetchLike = async (url, init) => {
      const request = new URL(url);
      paths.push({ path: request.pathname, auth: init?.headers?.Authorization });
      if (request.pathname === '/.well-known/privcord-server') {
        return { ok: true, status: 200, json: async () => ({ ...ABOUT, capability_proof_version: 1 }) };
      }
      if (request.pathname === '/identity/capabilities') {
        const nonce = request.searchParams.get('nonce');
        return { ok: true, status: 200, json: async () => ({
          key: KEY_A, nonce, sig: valid ? `signed:${nonce}` : 'invalid',
          capabilities: { ...roles, requires_token: true },
        }) };
      }
      return legacy.fetch(url, init);
    };
    return { fetch, paths };
  }

  const capabilityChecker = {
    ...checker,
    verifyCapabilities: async (key: string, nonce: string, proof: string) => {
      const reply = JSON.parse(proof);
      return reply.key === key && reply.nonce === nonce && reply.sig === `signed:${nonce}`;
    },
  };

  it('provisions a trusted bootstrap pin before the first request and keeps it out of request URLs', async () => {
    setIdentityChecker(capabilityChecker);
    const link = `https://r.example.com/#privcord-node=${KEY_A.toUpperCase()}`;
    try {
      const n = node({ relay: true, turn: false });
      const fetch: FetchLike = (url, init) => {
        expect(new URL(url).hash).toBe('');
        return n.fetch(url, init);
      };
      const { saved, info } = await discover(link, 'tok', fetch);
      expect(saved).toMatchObject({ base: 'https://r.example.com', key: KEY_A, capabilitiesRequired: true });
      expect(info.identity?.state).toBe('verified');

      const older = identified({ key: KEY_A, token: 'tok' });
      await expect(discover(link, 'tok', older.fetch)).rejects.toMatchObject({ kind: 'identity-changed' });
      expect(older.log.every(({ auth }) => !auth)).toBe(true);

      const other = identified({ key: KEY_B, token: 'tok' });
      await expect(discover(link, 'tok', other.fetch)).rejects.toMatchObject({ kind: 'identity-changed' });
      expect(other.log.every(({ auth }) => !auth)).toBe(true);

      const priorRequestCount = n.paths.length;
      await expect(discover(link, 'tok', n.fetch, Date.now(), KEY_B)).rejects.toMatchObject({ kind: 'identity-changed' });
      await expect(discover(link.replace('https:', 'http:'), 'tok', n.fetch)).rejects.toMatchObject({ kind: 'invalid' });
      await expect(discover(link + '?token=invalid', 'tok', n.fetch)).rejects.toMatchObject({ kind: 'invalid' });
      expect(n.paths).toHaveLength(priorRequestCount);
    } finally {
      setIdentityChecker(null);
    }
  });

  it('uses signed roles, keeping the other configured relays when no native relay is advertised', async () => {
    setIdentityChecker(capabilityChecker);
    try {
      const n = node({ relay: false, turn: false });
      const { saved, info } = await discover('https://r.example.com', 'tok', n.fetch);
      expect(saved.capabilitiesRequired).toBe(true);
      expect(parseSavedServers([saved])).toEqual([saved]);
      expect(info.capabilitiesVerified).toBe(true);
      expect(info.relay).toBe(false);
      expect(info.turn).toBeNull();
      expect(n.paths.filter((p) => p.auth)).toHaveLength(0);
      expect(overlay(DEFAULT_NETWORK_CONFIG, [{ saved, info }]).signaling).toEqual(DEFAULT_NETWORK_CONFIG.signaling);
    } finally {
      setIdentityChecker(null);
    }
  });

  it('withholds credentials for invalid proofs and refuses fallback after saving a verified node', async () => {
    setIdentityChecker(capabilityChecker);
    try {
      const n = node({ relay: true, turn: true });
      const { saved } = await discover('https://r.example.com', 'tok', n.fetch);
      expect(n.paths.findIndex(({ auth }) => !!auth)).toBeGreaterThan(n.paths.findIndex(({ path }) =>
        path === '/identity/capabilities'));
      const bad = node({ relay: true, turn: true }, false);
      await expect(discover(saved.base, saved.token, bad.fetch, Date.now(), saved.key)).rejects.toMatchObject({
        kind: 'identity-changed',
      });
      expect(bad.paths.filter((p) => p.auth)).toHaveLength(0);
      const older = identified({ key: KEY_A, token: 'tok' });
      const after = await refresh(saved, null, older.fetch);
      expect(after.identity?.state).toBe('changed');
      expect(older.log.every(({ auth }) => !auth)).toBe(true);
      expect(overlay(DEFAULT_NETWORK_CONFIG, [{ saved, info: after }])).toEqual(DEFAULT_NETWORK_CONFIG);
    } finally {
      setIdentityChecker(null);
    }
  });
});
