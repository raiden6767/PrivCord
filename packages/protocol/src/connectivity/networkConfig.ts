import { DEFAULT_STUN_URLS } from '../constants';

export type TransportMode = 'AUTOMATIC' | 'BLUETOOTH_ONLY' | 'OFFLINE_ONLY' | 'INTERNET_ONLY' | 'BATTERY_SAVER' | 'PRIVATE_NETWORK';

export function allowsInternetTransport(mode: TransportMode | undefined): boolean {
  return mode !== 'BLUETOOTH_ONLY' && mode !== 'OFFLINE_ONLY' && mode !== 'PRIVATE_NETWORK';
}

export function allowsBluetoothTransport(mode: TransportMode | undefined): boolean {
  return mode !== 'INTERNET_ONLY' && mode !== 'PRIVATE_NETWORK';
}

export function allowsAutomaticBluetooth(mode: TransportMode | undefined): boolean {
  return allowsBluetoothTransport(mode) && mode !== 'BATTERY_SAVER';
}

export interface TurnServer {
  urls: string[];
  username: string;
  credential: string;
}

export type SignalingConfig =
  | { kind: 'nostr'; relays: string[] }
  | { kind: 'relay'; url: string };

export interface NetworkConfig {
  stun: string[];
  turn: TurnServer[];
  signaling: SignalingConfig[];
  /** Hold sealed messages on relays while the contact is offline. Off by default. */
  storeForward: boolean;
  /** Use only TURN (hides your IP from the peer; needs a TURN server). */
  forceRelay: boolean;
  /** Also look for the paired friend over Bluetooth LE (needs a Bluetooth-capable build). */
  bluetooth: boolean;
  /** User-selected transport mode. Defaults to automatic. */
  transportMode?: TransportMode;
  /** Use the TURN relay built into this release (if it has one) when a direct connection is not possible. */
  builtinTurn?: boolean;
  /** Private mode (set by the app at start, never saved): relays are reached through Tor, and no direct connections. */
  torMode?: boolean;
}

export const DEFAULT_NOSTR_RELAYS = ['wss://relay.damus.io', 'wss://nos.lol', 'wss://relay.primal.net'];

export const DEFAULT_NETWORK_CONFIG: NetworkConfig = {
  stun: [...DEFAULT_STUN_URLS],
  turn: [],
  signaling: [{ kind: 'nostr', relays: [...DEFAULT_NOSTR_RELAYS] }],
  // On: a message for a friend who is offline waits on the relay (sealed) until they open the app. Off only by choice.
  storeForward: true,
  forceRelay: false,
  bluetooth: true,
  transportMode: 'AUTOMATIC',
};

const isStr = (v: unknown): v is string => typeof v === 'string' && v.trim().length > 0 && v.length <= 512;
const strList = (v: unknown): string[] => (Array.isArray(v) ? v.filter(isStr).map((s) => s.trim()) : []);

export function isWsUrl(value: string): boolean {
  try {
    const u = new URL(value);
    return u.protocol === 'wss:' || u.protocol === 'ws:';
  } catch {
    return false;
  }
}

export function isIceUrl(value: string, schemes: string[]): boolean {
  const m = /^([a-z]+):[^\s]+$/i.exec(value.trim());
  return m !== null && schemes.includes(m[1]!.toLowerCase());
}

function unprovisionedPrivateNetwork(): NetworkConfig {
  return {
    stun: [], turn: [], signaling: [], storeForward: false, forceRelay: false,
    bluetooth: false, builtinTurn: false, transportMode: 'PRIVATE_NETWORK',
  };
}

/** Older clients understand the restrictive top-level mode even when they ignore the new policy. */
export function serializeNetworkConfig(config: NetworkConfig): string {
  const mode = config.transportMode;
  if (mode === 'PRIVATE_NETWORK') {
    return JSON.stringify({
      ...unprovisionedPrivateNetwork(),
      transportMode: 'BLUETOOTH_ONLY',
      transportPolicy: { version: 1, mode },
    });
  }
  if (mode === 'OFFLINE_ONLY' || mode === 'BATTERY_SAVER') {
    return JSON.stringify({
      ...config,
      transportMode: mode === 'OFFLINE_ONLY' ? 'BLUETOOTH_ONLY' : 'INTERNET_ONLY',
      transportPolicy: { version: 1, mode },
    });
  }
  return JSON.stringify(config);
}

/** Drop bad entries. An unreadable saved policy must never enable internet or LAN. */
export function parseNetworkConfig(raw: string | null | undefined): NetworkConfig {
  if (raw == null) return structuredClone(DEFAULT_NETWORK_CONFIG);
  const restricted = () => ({ ...structuredClone(DEFAULT_NETWORK_CONFIG), bluetooth: false, transportMode: 'BLUETOOTH_ONLY' as const });
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return restricted();
  }
  if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) return restricted();
  const p = parsed as Record<string, unknown>;
  const policy = p.transportPolicy as { version?: unknown; mode?: unknown } | null | undefined;
  const setting = policy === undefined ? p.transportMode : policy?.version === 1 ? policy.mode ?? null : null;
  if (setting === 'PRIVATE_NETWORK') return unprovisionedPrivateNetwork();
  const turn: TurnServer[] = Array.isArray(p.turn)
    ? p.turn.flatMap((t): TurnServer[] => {
        if (typeof t !== 'object' || t === null) return [];
        const o = t as Record<string, unknown>;
        const urls = strList(o.urls).filter((u) => isIceUrl(u, ['turn', 'turns']));
        if (urls.length === 0 || typeof o.username !== 'string' || typeof o.credential !== 'string') return [];
        return [{ urls, username: o.username, credential: o.credential }];
      })
    : [];
  const signaling: SignalingConfig[] = Array.isArray(p.signaling)
    ? p.signaling.flatMap((s): SignalingConfig[] => {
        if (typeof s !== 'object' || s === null) return [];
        const o = s as Record<string, unknown>;
        if (o.kind === 'nostr') {
          const relays = strList(o.relays).filter(isWsUrl);
          return relays.length > 0 ? [{ kind: 'nostr', relays }] : [];
        }
        if (o.kind === 'relay' && isStr(o.url) && isWsUrl(o.url)) return [{ kind: 'relay', url: o.url.trim() }];
        return [];
      })
    : structuredClone(DEFAULT_NETWORK_CONFIG.signaling);

  const known = setting === undefined || setting === 'AUTOMATIC' || setting === 'BLUETOOTH_ONLY' ||
    setting === 'OFFLINE_ONLY' || setting === 'INTERNET_ONLY' || setting === 'BATTERY_SAVER';
  const mode = known ? setting ?? 'AUTOMATIC' : 'BLUETOOTH_ONLY';

  return {
    stun: Array.isArray(p.stun) ? strList(p.stun).filter((u) => isIceUrl(u, ['stun', 'stuns'])) : [...DEFAULT_STUN_URLS],
    turn,
    signaling,
    storeForward: p.storeForward === undefined ? true : p.storeForward === true,
    forceRelay: p.forceRelay === true,
    bluetooth: known && p.bluetooth !== false,
    transportMode: mode,
    // Present only when switched off (absent means on), so saved settings and the shared vectors stay as they were.
    ...(p.builtinTurn === false ? { builtinTurn: false } : {}),
  };
}

export function iceServersFor(
  config: NetworkConfig,
  builtin: TurnServer | null = null,
): { urls: string[]; username?: string; credential?: string }[] {
  if (!allowsInternetTransport(config.transportMode)) return [];
  const servers: { urls: string[]; username?: string; credential?: string }[] = [];
  if (config.stun.length > 0) servers.push({ urls: config.stun });
  if (builtin && config.builtinTurn !== false) servers.push({ urls: builtin.urls, username: builtin.username, credential: builtin.credential });
  for (const t of config.turn) servers.push({ urls: t.urls, username: t.username, credential: t.credential });
  return servers;
}
