/**
 * "Use my server": one address (and a token, when the server asks for one) is all a person types. Everything else comes from
 * the server itself: where its relay is, which STUN/TURN addresses it offers, and a short-lived TURN login that is fetched
 * again before it runs out. The result is laid over the saved network settings when they are read (never written into them),
 * so the settings form cannot save an old login back, and removing a server takes all of it away.
 *
 * What the server answers (see crates/privcord-server/src/net.rs):
 *   GET /.well-known/privcord-server -> { name: "privcord-server", requires_token, relay: {...}|null,
 *                                         turn: { urls: [...], credentials: "/turn", ttl_secs }|null, ... }
 *   GET /turn (Authorization: Bearer <token>) -> { urls, username, credential, ttl }
 */

import type { NetworkConfig } from '@duochat/protocol';

/** What is kept (encrypted, with the other settings): enough to find the server again. */
export interface SavedServer {
  /** `https://relay.example.com` or `http://192.168.1.5:8787`: no path. */
  base: string;
  token: string;
  /** The host, shown to the person. */
  name: string;
  /** The server's identity key (64 hexadecimal characters) pinned when it was added; empty for a server that has none (an older one). */
  key?: string;
  capabilitiesRequired?: boolean;
}

/**
 * Who the server proved it is. `verified`: it holds the key pinned when it was added. `new`: first time, key not pinned yet (it
 * is pinned now). `unverified`: an older server that has no identity, or this build cannot check. `changed`: it is NOT the server
 * that was added, so nothing is sent to it.
 */
export type IdentityState = 'verified' | 'new' | 'unverified' | 'changed';
export interface ServerIdentity {
  state: IdentityState;
  key: string;
  fingerprint: string;
}

/** What checks a server's identity. The Rust crypto does the work (`server_verify_proof`); a build that cannot has none. */
export interface IdentityChecker {
  verify(key: string, nonce: string, sig: string): Promise<boolean>;
  verifyCapabilities?(key: string, nonce: string, proof: string): Promise<boolean>;
  verifyPrivateProfile?(key: string, nonce: string, network: string, proof: string): Promise<string | null>;
  fingerprint(key: string): Promise<string>;
}

let checker: IdentityChecker | null = null;
export function setIdentityChecker(c: IdentityChecker | null): void {
  checker = c;
}

/** What was learned from the server: not saved (the login lasts an hour; it is fetched again at start). */
export interface ServerInfo {
  stun: string[];
  turn: { urls: string[]; username: string; credential: string; expiresAt: number } | null;
  relay: boolean;
  requiresToken: boolean;
  checkedAt: number;
  error: string | null;
  identity?: ServerIdentity;
  capabilitiesVerified?: boolean;
}

export const MAX_SERVERS = 4;
/** The login is fetched again when less than this is left on it. */
export const REFRESH_BEFORE_MS = 15 * 60_000;
/** Whether a server still answers is looked at again after this long, login or not. */
export const RECHECK_MS = 6 * 3_600_000;
const TIMEOUT_MS = 8_000;

export class MyServerError extends Error {
  constructor(
    message: string,
    readonly kind: 'unreachable' | 'unauthorized' | 'not-privcord' | 'needs-token' | 'invalid' | 'identity-changed',
  ) {
    super(message);
  }
}

/** The addresses to try for what a person typed: with a scheme as given, otherwise https first, then http. */
export function candidates(input: string): string[] {
  const text = input.trim();
  if (!text || text.length > 300 || /\s/.test(text)) return [];
  const m = /^([a-z][a-z0-9+.-]*):\/\/(.*)$/i.exec(text);
  const scheme = m ? m[1]!.toLowerCase() : null;
  const rest = m ? m[2]! : text;
  const host = rest.split(/[/?#]/)[0]!;
  if (!host || host.includes('@')) return [];
  if (scheme === null) return [`https://${host}`, `http://${host}`];
  if (scheme === 'https' || scheme === 'wss') return [`https://${host}`];
  if (scheme === 'http' || scheme === 'ws') return [`http://${host}`];
  return [];
}

/** A provisioned bootstrap address carries the expected public key in a local URL fragment. */
function bootstrapAddress(input: string): { base: string; key: string } | null {
  if (!/#privcord-node/i.test(input)) return null;
  const match = /^(https:\/\/[^/?#@\\\s]+)\/?#privcord-node=([0-9a-fA-F]{64})$/.exec(input.trim());
  if (!match) {
    throw new MyServerError('Use an HTTPS bootstrap address with a valid server public key.', 'invalid');
  }
  return { base: match[1]!, key: match[2]!.toLowerCase() };
}

/** Plain http is for this machine and private networks only: a token must never cross the internet unencrypted. */
export function isPrivateHost(base: string): boolean {
  const host = base.replace(/^https?:\/\//i, '').replace(/:\d+$/, '').replace(/^\[|\]$/g, '').toLowerCase();
  if (host === 'localhost' || host.endsWith('.local') || host.endsWith('.localhost') || host === '::1') return true;
  const m = /^(\d+)\.(\d+)\.\d+\.\d+$/.exec(host);
  if (!m) return false;
  const [a, b] = [Number(m[1]), Number(m[2])];
  return a === 10 || a === 127 || (a === 192 && b === 168) || (a === 172 && b >= 16 && b <= 31) || (a === 100 && b >= 64 && b <= 127);
}

/** The relay's WebSocket address for a base address (no token). */
export function wsBase(base: string): string {
  return base.replace(/^http/i, 'ws');
}

/** The relay address the apps connect to, with the token on it when there is one (the way the server reads it). */
export function relayUrl(s: SavedServer): string {
  return s.token ? `${wsBase(s.base)}/?token=${encodeURIComponent(s.token)}` : wsBase(s.base);
}

/** A server's TURN address without `?transport=` is also its STUN address (the same port answers both). */
export function stunFromTurn(urls: string[]): string[] {
  return urls.filter((u) => /^turn:[^\s?]+$/i.test(u)).map((u) => u.replace(/^turn:/i, 'stun:'));
}

export function parseSavedServers(raw: unknown): SavedServer[] {
  if (!Array.isArray(raw)) return [];
  const out: SavedServer[] = [];
  for (const item of raw) {
    const o = (item ?? {}) as Record<string, unknown>;
    const base = typeof o.base === 'string' ? candidates(o.base)[0] : undefined;
    if (!base || out.some((s) => s.base === base)) continue;
    const token = typeof o.token === 'string' ? o.token.slice(0, 512) : '';
    const name = typeof o.name === 'string' && o.name.trim() ? o.name.trim().slice(0, 80) : base.replace(/^https?:\/\//, '');
    const key = typeof o.key === 'string' && /^[0-9a-f]{64}$/i.test(o.key) ? o.key.toLowerCase() : undefined;
    if (o.capabilitiesRequired === true && !key) continue;
    out.push(key ? { base, token, name, key, ...(o.capabilitiesRequired === true ? { capabilitiesRequired: true } : {}) } : { base, token, name });
    if (out.length >= MAX_SERVERS) break;
  }
  return out;
}

export type FetchLike = (
  url: string,
  init?: { headers?: Record<string, string>; signal?: AbortSignal; redirect?: RequestRedirect },
) => Promise<{ ok: boolean; status: number; json(): Promise<unknown> }>;

async function getJson(fetchImpl: FetchLike, url: string, token: string): Promise<unknown> {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), TIMEOUT_MS);
  try {
    const res = await fetchImpl(url, {
      headers: token ? { Authorization: `Bearer ${token}` } : {},
      signal: controller.signal,
      redirect: 'error',
    });
    if (res.status === 401) {
      throw token
        ? new MyServerError('The server did not accept the token.', 'unauthorized')
        : new MyServerError('This server needs an access token. Ask the person who runs it.', 'needs-token');
    }
    if (!res.ok) throw new MyServerError(`The server answered ${res.status}.`, 'not-privcord');
    try {
      return await res.json();
    } catch {
      throw new MyServerError('That address answers, but it does not look like a PrivCord server.', 'not-privcord');
    }
  } catch (e) {
    if (e instanceof MyServerError) throw e;
    throw new MyServerError('Could not reach that address. Check it, and that the server is running.', 'unreachable');
  } finally {
    clearTimeout(timer);
  }
}

interface About {
  capability_proof_version?: unknown;
  requires_token?: boolean;
  relay?: unknown;
  turn?: { urls?: unknown; credentials?: unknown; ttl_secs?: unknown } | null;
}

function parseAbout(v: unknown): About | null {
  const o = v as Record<string, unknown> | null;
  return o && typeof o === 'object' && o.name === 'privcord-server' ? (o as About) : null;
}

const strings = (v: unknown): string[] => (Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string' && x.length > 0 && x.length < 300) : []);

async function loadTurn(fetchImpl: FetchLike, base: string, token: string, path: string, now: number): Promise<ServerInfo['turn']> {
  const where = path.startsWith('/') ? path : '/turn';
  const t = (await getJson(fetchImpl, `${base}${where}`, token)) as Record<string, unknown>;
  const urls = strings(t.urls);
  const username = typeof t.username === 'string' ? t.username : '';
  const credential = typeof t.credential === 'string' ? t.credential : '';
  const ttl = typeof t.ttl === 'number' && t.ttl > 0 ? t.ttl : 3600;
  if (urls.length === 0 || !username || !credential) {
    throw new MyServerError('The server sent a TURN login that cannot be used.', 'invalid');
  }
  return { urls, username, credential, expiresAt: now + ttl * 1000 };
}

function randomNonce(): string {
  const b = new Uint8Array(16);
  crypto.getRandomValues(b);
  return Array.from(b, (x) => x.toString(16).padStart(2, '0')).join('');
}

/** Credential-free private provisioning probe. The expected scope comes from the operator. */
export async function verifyPrivateRelay(
  provisionedAddress: string, network: string, fetchImpl: typeof fetch = fetch,
): Promise<{ base: string; key: string; network: string; profileNamespace: string }> {
  const pin = bootstrapAddress(provisionedAddress);
  const validNetwork = network.trim() === network && /^[a-z0-9](?:[a-z0-9-]{0,62}[a-z0-9])?$/.test(network);
  let base: string | undefined;
  try {
    if (pin) base = new URL(pin.base).origin;
  } catch {
    // Invalid authority.
  }
  if (!pin || !base || !validNetwork) {
    throw new MyServerError('Use a pinned HTTPS address and the private network ID from your operator.', 'invalid');
  }
  const check = checker;
  const reject = () => new MyServerError('The relay could not prove membership in the expected private network.', 'identity-changed');
  if (!check?.verifyPrivateProfile) throw reject();
  const nonce = randomNonce();
  const controller = new AbortController();
  const timeout = setTimeout(() => controller.abort(), TIMEOUT_MS);
  try {
    const response = await fetchImpl(`${base}/identity/capabilities?nonce=${nonce}`, {
      credentials: 'omit', redirect: 'error', cache: 'no-store', signal: controller.signal,
    });
    const reader = response.body?.getReader();
    if (!reader) throw reject();
    const bytes = new Uint8Array(4096);
    let length = 0;
    try {
      if (!response.ok) throw reject();
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        if (length + value.length > bytes.length) throw reject();
        bytes.set(value, length);
        length += value.length;
      }
    } finally {
      controller.abort();
      reader.releaseLock();
    }
    const proof = new TextDecoder('utf-8', { fatal: true }).decode(bytes.subarray(0, length));
    const profileNamespace = await check.verifyPrivateProfile(pin.key, nonce, network, proof);
    if (!profileNamespace || !/^private-v1-[0-9a-f]{64}$/.test(profileNamespace)) throw reject();
    return { base, key: pin.key, network, profileNamespace };
  } catch (error) {
    if (error instanceof MyServerError) throw error;
    throw reject();
  } finally {
    clearTimeout(timeout);
  }
}

/**
 * Checks who is answering, BEFORE a token or a login is sent to it: the server shows its key and signs a fresh challenge with it.
 * A server added before has its key pinned, and a different key (or a server that stops proving anything) is refused: an imposter
 * at the same address cannot answer for a key it does not hold.
 */
async function checkIdentity(fetchImpl: FetchLike, base: string, pinned: string | undefined): Promise<ServerIdentity> {
  const none = (): ServerIdentity => ({ state: 'unverified', key: '', fingerprint: '' });
  if (!checker) {
    if (pinned) throw new MyServerError('This app cannot verify the saved server identity.', 'identity-changed');
    return none();
  }
  let id: Record<string, unknown> | null = null;
  try {
    id = (await getJson(fetchImpl, `${base}/identity`, '')) as Record<string, unknown>;
  } catch (e) {
    if (e instanceof MyServerError && e.kind === 'unreachable') throw e;
    id = null; // an older server has no /identity
  }
  const key = typeof id?.key === 'string' && /^[0-9a-f]{64}$/i.test(id.key) ? id.key.toLowerCase() : '';
  if (!key) {
    if (pinned) throw new MyServerError('This server no longer proves who it is, although it did when you added it. It may not be your server. Nothing was sent to it.', 'identity-changed');
    return none();
  }
  const fingerprint = await checker.fingerprint(key);
  if (pinned && key !== pinned) {
    throw new MyServerError(`This is a different server from the one you added (its fingerprint is ${fingerprint}, not ${await checker.fingerprint(pinned)}). It may be an imposter. Nothing was sent to it.`, 'identity-changed');
  }
  const nonce = randomNonce();
  let proof: Record<string, unknown> = {};
  try {
    proof = (await getJson(fetchImpl, `${base}/identity/prove?nonce=${nonce}`, '')) as Record<string, unknown>;
  } catch {
    /* handled below as a failed proof */
  }
  const sig = typeof proof.sig === 'string' ? proof.sig : '';
  if (proof.key !== key || proof.nonce !== nonce || !(await checker.verify(key, nonce, sig))) {
    throw new MyServerError('This server showed an identity but could not prove it holds it. It may not be your server. Nothing was sent to it.', 'identity-changed');
  }
  return { state: pinned ? 'verified' : 'new', key, fingerprint };
}

type VerifiedRoles = { relay: boolean; turn: boolean; requires_token: boolean };

async function checkCapabilities(
  fetchImpl: FetchLike, base: string, identity: ServerIdentity, version: unknown, required: boolean,
): Promise<VerifiedRoles | null> {
  if (version === undefined && !required) return null;
  const check = checker;
  const reject = () => new MyServerError('The server could not verify its advertised network capabilities.', 'identity-changed');
  if ((version !== undefined && version !== 1) || !identity.key || !check?.verifyCapabilities) throw reject();
  const nonce = randomNonce();
  let reply: unknown;
  try {
    reply = await getJson(fetchImpl, `${base}/identity/capabilities?nonce=${nonce}`, '');
  } catch (e) {
    if (e instanceof MyServerError && e.kind === 'unreachable') throw e;
    throw reject();
  }
  if (!(await check.verifyCapabilities(identity.key, nonce, JSON.stringify(reply)))) throw reject();
  return (reply as { capabilities: VerifiedRoles }).capabilities;
}

/** Looks the server up from what was typed. Throws a [`MyServerError`] in words a person can act on. */
export async function discover(
  input: string,
  token: string,
  fetchImpl: FetchLike,
  now = Date.now(),
  pinned?: string,
  capabilitiesRequired = false,
  configuredBase?: string,
): Promise<{ saved: SavedServer; info: ServerInfo }> {
  const bootstrap = bootstrapAddress(input);
  if (bootstrap && pinned && bootstrap.key !== pinned) {
    throw new MyServerError('This bootstrap address specifies a different key from the saved server.', 'identity-changed');
  }
  const expectedKey = bootstrap?.key ?? pinned;
  const tries = candidates(bootstrap?.base ?? configuredBase ?? input);
  if (tries.length === 0) throw new MyServerError('Type the server’s address, for example relay.example.com.', 'invalid');
  let last: MyServerError | null = null;
  for (const base of tries) {
    try {
      if (token && base.startsWith('http://') && !isPrivateHost(base)) {
        throw new MyServerError('An access token is only sent over https. Use an https address (or a private network address).', 'invalid');
      }
      // What the server offers is public, so it is read without the token; who is answering is checked before the token goes anywhere.
      const about = parseAbout(await getJson(fetchImpl, `${base}/.well-known/privcord-server`, ''));
      if (!about) throw new MyServerError('That address answers, but it is not a PrivCord server.', 'not-privcord');
      if ('private_network_id' in about) {
        throw new MyServerError('This relay requires a Private Network profile.', 'identity-changed');
      }
      const identity = await checkIdentity(fetchImpl, base, expectedKey);
      const roles = await checkCapabilities(fetchImpl, base, identity, about.capability_proof_version, capabilitiesRequired || bootstrap !== null);
      const requiresToken = roles?.requires_token ?? (about.requires_token === true);
      if (requiresToken && !token) {
        throw new MyServerError('This server needs an access token. Ask the person who runs it.', 'needs-token');
      }
      const turnPath = !roles && typeof about.turn?.credentials === 'string' ? about.turn.credentials : '/turn';
      const turn = (roles?.turn ?? Boolean(about.turn)) ? await loadTurn(fetchImpl, base, token, turnPath, now) : null;
      const key = identity.key || expectedKey || '';
      const saved: SavedServer = { base, token, name: base.replace(/^https?:\/\//, ''), ...(key ? { key } : {}),
        ...(roles ? { capabilitiesRequired: true } : {}) };
      return {
        saved,
        info: { stun: turn ? stunFromTurn(turn.urls) : [], turn, relay: roles?.relay ?? Boolean(about.relay),
          requiresToken, checkedAt: now, error: null, identity, ...(roles ? { capabilitiesVerified: true } : {}) },
      };
    } catch (e) {
      last = e instanceof MyServerError ? e : new MyServerError('Could not reach that address.', 'unreachable');
      // A wrong token or a missing one is the answer: another scheme would not change it.
      // A server that is not the one that was added is the answer too: another scheme would not make it the right one.
      if (last.kind === 'unauthorized' || last.kind === 'needs-token' || last.kind === 'identity-changed') break;
    }
  }
  throw last ?? new MyServerError('Could not reach that address.', 'unreachable');
}

/** Asks a saved server again (what it offers and a new login). On a failure the old answer stays usable and says why. */
export async function refresh(saved: SavedServer, previous: ServerInfo | null, fetchImpl: FetchLike, now = Date.now()): Promise<ServerInfo> {
  try {
    const found = await discover(saved.base, saved.token, fetchImpl, now, saved.key,
      saved.capabilitiesRequired || previous?.capabilitiesVerified === true);
    return found.info;
  } catch (e) {
    const why = e instanceof Error ? e.message : 'Could not reach the server.';
    // A different server at this address: nothing of it is used (no relay, no login) until the person looks at it.
    const identity: ServerIdentity | undefined =
      e instanceof MyServerError && e.kind === 'identity-changed' ? { state: 'changed', key: saved.key ?? '', fingerprint: '' } : previous?.identity;
    const base: ServerInfo = previous ? { ...previous, error: why } : { stun: [], turn: null, relay: true, requiresToken: false, checkedAt: now, error: why };
    return identity ? { ...base, ...(identity.state === 'changed' ? { turn: null, stun: [] } : {}), identity } : base;
  }
}

export function needsRefresh(info: ServerInfo | null, now = Date.now()): boolean {
  if (!info) return true;
  if (info.turn && info.turn.expiresAt - now < REFRESH_BEFORE_MS) return true;
  return now - info.checkedAt > (info.error ? 60_000 : RECHECK_MS);
}

type Known = { saved: SavedServer; info: ServerInfo | null };

/** The saved network settings with what the servers offer laid over them. */
export function overlay(net: NetworkConfig, servers: Known[]): NetworkConfig {
  if (servers.length === 0) return net;
  const out: NetworkConfig = { ...net, stun: [...net.stun], turn: [...net.turn], signaling: [...net.signaling] };
  for (const { saved, info } of servers) {
    // A server that is not the one that was added gets nothing: no relay address (it would carry the token), no login.
    if (info?.identity?.state === 'changed' || (saved.capabilitiesRequired && !info?.capabilitiesVerified)) continue;
    // A refresh that only failed to reach the server (`info.error`) keeps the identity it proved before: the relay stays in use
    // until that proof is older than RECHECK_MS, so one dropped request does not take the relay away for minutes.
    if (saved.key && (info?.identity?.key !== saved.key
        || (info.identity.state !== 'verified' && info.identity.state !== 'new')
        || Date.now() - info.checkedAt >= RECHECK_MS)) continue;
    const url = relayUrl(saved);
    // The relay is added from the saved address alone: it works before the first answer, and offline-first.
    if ((!info?.capabilitiesVerified || info.relay) &&
        !out.signaling.some((s) => s.kind === 'relay' && s.url === url)) out.signaling.push({ kind: 'relay', url });
    if (!info) continue;
    for (const s of info.stun) if (!out.stun.includes(s)) out.stun.unshift(s);
    if (info.turn && info.turn.expiresAt > Date.now()) {
      out.turn.push({ urls: info.turn.urls, username: info.turn.username, credential: info.turn.credential });
    }
  }
  return out;
}

/** Takes the servers' own entries out again (what the settings form hands back must not be saved as if typed by hand). */
export function strip(net: NetworkConfig, servers: Known[]): NetworkConfig {
  if (servers.length === 0) return net;
  const bases = servers.map((s) => wsBase(s.saved.base));
  const stun = new Set(servers.flatMap((s) => s.info?.stun ?? []));
  const turnUrls = new Set(servers.flatMap((s) => s.info?.turn?.urls ?? []));
  const turnHost = (u: string) => turnUrls.has(u);
  return {
    ...net,
    stun: net.stun.filter((u) => !stun.has(u)),
    turn: net.turn.filter((t) => !t.urls.some(turnHost)),
    signaling: net.signaling.filter((s) => !(s.kind === 'relay' && bases.some((b) => s.url === b || s.url.startsWith(`${b}/`)))),
  };
}
