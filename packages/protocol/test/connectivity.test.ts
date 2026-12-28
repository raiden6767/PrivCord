import { describe, expect, it } from 'vitest';
import {
  DEFAULT_NETWORK_CONFIG,
  allowsAutomaticBluetooth,
  allowsBluetoothTransport,
  allowsInternetTransport,
  classifyPath,
  decodeBlob,
  validateBlob,
  decodeContactCard,
  deriveIdentityFromPhrase,
  encodeBlob,
  encodeContactCard,
  generateRecoveryPhrase,
  iceServersFor,
  mailboxFor,
  open,
  parseNetworkConfig,
  serializeNetworkConfig,
  seal,
  SecureChannel,
  selectedPairFromStats,
  uidFromKeys,
} from '../src';

async function person() {
  const phrase = generateRecoveryPhrase();
  const { identity } = await deriveIdentityFromPhrase(phrase);
  const uid = await uidFromKeys(identity.signKey.pubJwk, identity.dhKey.pubJwk);
  const card = {
    v: 1 as const,
    sign: identity.signKey.pubJwk,
    dh: identity.dhKey.pubJwk,
    proof: identity.identityProof,
  };
  return { phrase, identity, uid, card };
}

describe('contact cards', () => {
  it('round-trips and yields the same uid on both sides', async () => {
    const a = await person();
    const decoded = await decodeContactCard(encodeContactCard({ ...a.card, name: 'Ann' }));
    expect(decoded?.uid).toBe(a.uid);
    expect(decoded?.card.name).toBe('Ann');
  });

  it('the same phrase always gives the same uid (recovery)', async () => {
    const a = await person();
    const again = await deriveIdentityFromPhrase(a.phrase);
    expect(await uidFromKeys(again.identity.signKey.pubJwk, again.identity.dhKey.pubJwk)).toBe(a.uid);
  });

  it('rejects a card whose keys were swapped for another identity', async () => {
    const a = await person();
    const b = await person();
    const forged = encodeContactCard({ ...a.card, dh: b.card.dh });
    expect(await decodeContactCard(forged)).toBeNull();
    expect(await decodeContactCard('DUOID1:not-base64!!')).toBeNull();
    expect(await decodeContactCard('hello')).toBeNull();
  });
});

describe('sealed blobs', () => {
  async function pair() {
    const a = await person();
    const b = await person();
    return { a, b };
  }

  it('delivers a payload only the recipient can read, signed by the sender', async () => {
    const { a, b } = await pair();
    const blob = await seal({
      payload: { t: 'msg', text: 'plaintext-marker-7731' },
      fromUid: a.uid,
      toUid: b.uid,
      toDh: b.card.dh,
      signPriv: a.identity.signKey.privJwk,
    });
    const wire = decodeBlob(encodeBlob(blob));
    expect(wire).not.toBeNull();
    expect(JSON.stringify(wire)).not.toContain('plaintext-marker-7731');
    const opened = await open({
      blob: wire!,
      ownUid: b.uid,
      ownDhPriv: b.identity.dhKey.privJwk,
      senderSign: a.card.sign,
      senderUid: a.uid,
    });
    expect(opened).toEqual({ t: 'msg', text: 'plaintext-marker-7731' });
  });

  it('drops blobs for someone else, from someone else, or tampered', async () => {
    const { a, b } = await pair();
    const c = await person();
    const blob = await seal({
      payload: { t: 'offer' },
      fromUid: a.uid,
      toUid: b.uid,
      toDh: b.card.dh,
      signPriv: a.identity.signKey.privJwk,
    });
    const base = { ownUid: b.uid, ownDhPriv: b.identity.dhKey.privJwk, senderSign: a.card.sign, senderUid: a.uid };
    expect(await open({ ...base, blob })).not.toBeNull();
    // wrong recipient
    expect(await open({ ...base, ownUid: c.uid, ownDhPriv: c.identity.dhKey.privJwk, blob })).toBeNull();
    // impostor signs as a
    const forged = await seal({
      payload: { t: 'offer' },
      fromUid: a.uid,
      toUid: b.uid,
      toDh: b.card.dh,
      signPriv: c.identity.signKey.privJwk,
    });
    expect(await open({ ...base, blob: forged })).toBeNull();
    // flipped ciphertext
    const flipped = { ...blob, ct: blob.ct.slice(0, -2) + (blob.ct.endsWith('AA') ? 'BB' : 'AA') };
    expect(await open({ ...base, blob: flipped })).toBeNull();
    // header rewritten to another sender uid
    expect(await open({ ...base, blob: { ...blob, from: c.uid } })).toBeNull();
  });

  it('derives a stable mailbox that does not contain the uid', async () => {
    const a = await person();
    const m = await mailboxFor(a.uid);
    expect(m).toMatch(/^[0-9a-f]{64}$/);
    expect(m).not.toContain(a.uid.slice(0, 16));
    expect(await mailboxFor(a.uid)).toBe(m);
  });
});

describe('network config', () => {
  it('carries every kind of sealed blob between the relay and the engine, and nothing that is not one', () => {
    // The engine seals to the account key (1), to a one-time key (2) and in an anonymous envelope (3). The page only passes
    // them along: dropping the newer kinds made reconnecting impossible once keys had been exchanged.
    const jwk = { kty: 'EC', crv: 'P-256', x: 'a'.repeat(43), y: 'b'.repeat(43) };
    const base = { to: '', from: '', epk: jwk, iv: 'x', ct: 'y', sig: '' };
    for (const v of [1, 2, 3]) expect(validateBlob({ v, ...base })).toBe(true);
    expect(validateBlob({ v: 4, ...base })).toBe(false);
    expect(validateBlob({ v: 3, ...base, to: 5 })).toBe(false);
    const wire = encodeBlob({ v: 3, ...base } as never);
    expect(decodeBlob(wire)?.v).toBe(3);
  });

  it('defaults to public STUN and Nostr signaling, no TURN, and messages waiting on the relay', () => {
    const c = parseNetworkConfig(null);
    expect(c).toEqual(DEFAULT_NETWORK_CONFIG);
    expect(c.turn).toEqual([]);
    expect(c.storeForward).toBe(true);
    // Switched off by choice, it stays off.
    expect(parseNetworkConfig(JSON.stringify({ storeForward: false })).storeForward).toBe(false);
  });

  it('keeps valid entries and drops bad ones', () => {
    const c = parseNetworkConfig(
      JSON.stringify({
        stun: ['stun:a.example:3478', 'http://nope', ''],
        turn: [
          { urls: ['turn:t.example:3478'], username: 'u', credential: 'p' },
          { urls: ['stun:wrong'], username: 'u', credential: 'p' },
        ],
        signaling: [
          { kind: 'relay', url: 'wss://r.example' },
          { kind: 'relay', url: 'https://not-ws' },
          { kind: 'nostr', relays: ['wss://n.example', 'x'] },
        ],
        storeForward: true,
        forceRelay: true,
      }),
    );
    expect(c.stun).toEqual(['stun:a.example:3478']);
    expect(c.turn).toHaveLength(1);
    expect(c.signaling).toEqual([
      { kind: 'relay', url: 'wss://r.example' },
      { kind: 'nostr', relays: ['wss://n.example'] },
    ]);
    expect(c.storeForward && c.forceRelay).toBe(true);
    expect(iceServersFor(c)).toHaveLength(2);
  });

  it('allows turning everything off (manual codes only)', () => {
    const c = parseNetworkConfig(JSON.stringify({ stun: [], turn: [], signaling: [] }));
    expect(c.stun).toEqual([]);
    expect(c.signaling).toEqual([]);
    expect(iceServersFor(c)).toEqual([]);
  });

  it('uses defaults for fresh installs and blocks internet on unreadable or unknown saved policy', () => {
    expect(parseNetworkConfig(null)).toEqual(DEFAULT_NETWORK_CONFIG);
    for (const raw of ['', '{nope', 'null', '[]', '{"transportMode":"PRIVATE_FUTURE"}', '{"transportMode":null}']) {
      const config = parseNetworkConfig(raw);
      expect(config).toMatchObject({ transportMode: 'BLUETOOTH_ONLY', bluetooth: false });
      expect(iceServersFor(config)).toEqual([]);
    }
  });

  it('blocks unscoped routes and strips copied public settings in private network mode', () => {
    const input = { ...DEFAULT_NETWORK_CONFIG, transportMode: 'PRIVATE_NETWORK' as const,
      turn: [{ urls: ['turn:public.example'], username: 'u', credential: 'p' }], torMode: true };
    const wire = JSON.parse(serializeNetworkConfig(input));
    expect(wire).toMatchObject({
      transportMode: 'BLUETOOTH_ONLY', transportPolicy: { version: 1, mode: 'PRIVATE_NETWORK' },
      stun: [], turn: [], signaling: [], bluetooth: false, builtinTurn: false, storeForward: false,
    });
    expect(wire).not.toHaveProperty('torMode');
    const config = parseNetworkConfig(JSON.stringify({ ...input, transportPolicy: wire.transportPolicy }));
    expect(config).toEqual(parseNetworkConfig(JSON.stringify(wire)));
    expect(config.transportMode).toBe('PRIVATE_NETWORK');
    expect(allowsInternetTransport(config.transportMode)).toBe(false);
    expect(allowsBluetoothTransport(config.transportMode)).toBe(false);
    expect(allowsAutomaticBluetooth(config.transportMode)).toBe(false);
    expect(iceServersFor(config, input.turn[0])).toEqual([]);
  });

  it('writes a restrictive legacy transport mode alongside versioned offline settings', () => {
    const raw = serializeNetworkConfig({ ...DEFAULT_NETWORK_CONFIG, transportMode: 'OFFLINE_ONLY' });
    const payload = JSON.parse(raw);
    expect(payload.transportMode).toBe('BLUETOOTH_ONLY');
    expect(parseNetworkConfig(raw).transportMode).toBe('OFFLINE_ONLY');
    payload.transportPolicy.version = 2;
    expect(parseNetworkConfig(JSON.stringify(payload))).toMatchObject({ transportMode: 'BLUETOOTH_ONLY', bluetooth: false });
  });
});

describe('connection path', () => {
  it('classifies from candidate types, never from config', () => {
    expect(classifyPath('host', 'host').kind).toBe('direct-lan');
    expect(classifyPath('srflx', 'host').kind).toBe('direct-nat');
    expect(classifyPath('prflx', 'srflx').kind).toBe('direct-nat');
    expect(classifyPath('relay', 'srflx').kind).toBe('relayed');
    expect(classifyPath('host', 'relay').kind).toBe('relayed');
    expect(classifyPath('unknown', 'host').kind).toBe('unknown');
    expect(classifyPath('relay', 'unknown').kind).toBe('relayed');
    expect(classifyPath('unknown', 'relay').kind).toBe('relayed');
  });

  it('reads the selected pair out of getStats', () => {
    const reports = [
      { id: 'T', type: 'transport', selectedCandidatePairId: 'P' },
      { id: 'P', type: 'candidate-pair', state: 'succeeded', localCandidateId: 'L', remoteCandidateId: 'R' },
      { id: 'L', type: 'local-candidate', candidateType: 'relay' },
      { id: 'R', type: 'remote-candidate', candidateType: 'srflx' },
      { id: 'X', type: 'candidate-pair', state: 'succeeded', nominated: true, localCandidateId: 'R', remoteCandidateId: 'R' },
    ];
    expect(selectedPairFromStats({ forEach: (cb) => reports.forEach(cb) })).toEqual({ local: 'relay', remote: 'srflx' });
    const fallback = [
      { id: 'P', type: 'candidate-pair', state: 'succeeded', nominated: true, localCandidateId: 'L', remoteCandidateId: 'R' },
      { id: 'L', type: 'local-candidate', candidateType: 'host' },
      { id: 'R', type: 'remote-candidate', candidateType: 'host' },
    ];
    expect(selectedPairFromStats({ forEach: (cb) => fallback.forEach(cb) })).toEqual({ local: 'host', remote: 'host' });
    expect(selectedPairFromStats({ forEach: () => undefined })).toBeNull();
  });
});

describe('secure channel (Bluetooth link encryption)', () => {
  async function pairUp() {
    const a = await person();
    const b = await person();
    const mk = (me: typeof a, other: typeof a) =>
      SecureChannel.create({ ownUid: me.uid, peerUid: other.uid, signPriv: me.identity.signKey.privJwk, peerSign: other.card.sign });
    const ca = await mk(a, b);
    const cb = await mk(b, a);
    await ca.accept(await cb.hello());
    await cb.accept(await ca.hello());
    return { a, b, ca, cb };
  }

  it('encrypts both directions between the paired contacts', async () => {
    const { ca, cb } = await pairUp();
    const frame = await ca.encrypt({ kind: 'message', text: 'secret over bluetooth' });
    expect(JSON.stringify(frame)).not.toContain('secret');
    expect(await cb.decrypt(frame)).toEqual({ kind: 'message', text: 'secret over bluetooth' });
    expect(await ca.decrypt(await cb.encrypt({ ok: 1 }))).toEqual({ ok: 1 });
  });

  it('rejects tampering and replay', async () => {
    const { ca, cb } = await pairUp();
    const f1 = await ca.encrypt({ n: 1 });
    await expect(cb.decrypt({ ...f1, ct: f1.ct.slice(0, -2) + (f1.ct.endsWith('AA') ? 'BB' : 'AA') })).rejects.toThrow();
    expect(await cb.decrypt(f1)).toEqual({ n: 1 });
    await expect(cb.decrypt(f1)).rejects.toThrow(/replayed/i);
  });

  it('refuses a handshake not signed by the pinned contact', async () => {
    const a = await person();
    const b = await person();
    const evil = await person();
    const ca = await SecureChannel.create({ ownUid: a.uid, peerUid: b.uid, signPriv: a.identity.signKey.privJwk, peerSign: b.card.sign });
    const impostor = await SecureChannel.create({ ownUid: b.uid, peerUid: a.uid, signPriv: evil.identity.signKey.privJwk, peerSign: a.card.sign });
    await expect(ca.accept(await impostor.hello())).rejects.toThrow(/not signed/i);
  });

  it('derives fresh keys every session (forward secrecy)', async () => {
    const one = await pairUp();
    const f = await one.ca.encrypt({ same: true });
    const two = await pairUp();
    await expect(two.cb.decrypt(f)).rejects.toThrow();
  });

  it('cannot be used before the handshake finishes', async () => {
    const a = await person();
    const b = await person();
    const ca = await SecureChannel.create({ ownUid: a.uid, peerUid: b.uid, signPriv: a.identity.signKey.privJwk, peerSign: b.card.sign });
    await expect(ca.encrypt({})).rejects.toThrow();
  });
});
