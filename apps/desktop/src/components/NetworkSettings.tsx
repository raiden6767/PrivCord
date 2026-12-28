import { useRef, useState } from 'react';
import {
  DEFAULT_NETWORK_CONFIG,
  DEFAULT_NOSTR_RELAYS,
  isIceUrl,
  parseTurnShare,
  isWsUrl,
  type NetworkConfig,
  type TransportMode,
} from '@duochat/protocol';
import type { ChatState } from '../lib/chatTypes';
import type { ChatEngineApi } from '../lib/engineApi';
import { BUILTIN_TURN, loadNetworkConfig, saveNetworkConfig, setTorMode, torModeActive } from '../lib/network';
import { CheckIcon, InfoIcon } from './Icons';
import { MyServerSettings } from './MyServerSettings';

const lines = (text: string) =>
  text
    .split('\n')
    .map((l) => l.trim())
    .filter(Boolean);

function Toggle({ checked, onChange, label, hint }: { checked: boolean; onChange: (v: boolean) => void; label: string; hint: string }) {
  return (
    <div className="toggle-row">
      <div>
        <strong>{label}</strong>
        <p className="muted small">{hint}</p>
      </div>
      <button type="button" role="switch" aria-checked={checked} aria-label={label} className={`switch ${checked ? 'on' : ''}`} onClick={() => onChange(!checked)}>
        <span />
      </button>
    </div>
  );
}

/** STUN, TURN, signaling, relays, and transport mode selector. */
export function NetworkSettings({ engine, state }: { engine: ChatEngineApi | null; state: ChatState | null }) {
  const [initial] = useState(loadNetworkConfig);
  const [stun, setStun] = useState(initial.stun.join('\n'));
  const [turnUrls, setTurnUrls] = useState(initial.turn.map((t) => t.urls.join(',')).join('\n'));
  const [turnUser, setTurnUser] = useState(initial.turn[0]?.username ?? '');
  const [turnPass, setTurnPass] = useState(initial.turn[0]?.credential ?? '');
  const [nostr, setNostr] = useState((initial.signaling.find((s) => s.kind === 'nostr')?.relays ?? []).join('\n'));
  const [relays, setRelays] = useState(
    initial.signaling.flatMap((s) => (s.kind === 'relay' ? [s.url] : [])).join('\n'),
  );
  const [storeForward, setStoreForward] = useState(initial.storeForward);
  const [forceRelay, setForceRelay] = useState(initial.forceRelay);
  const [builtinTurn, setBuiltinTurn] = useState(initial.builtinTurn !== false);
  const [bluetooth, setBluetooth] = useState(initial.bluetooth);
  const [transportMode, setTransportMode] = useState<TransportMode>(initial.transportMode ?? 'AUTOMATIC');
  const [problems, setProblems] = useState<string[]>([]);
  const [saved, setSaved] = useState(false);
  const [saving, setSaving] = useState(false);
  const savePending = useRef(false);
  const formVersion = useRef(0);
  async function persist(config: NetworkConfig) {
    if (savePending.current) return;
    savePending.current = true;
    const version = formVersion.current;
    setSaving(true);
    setSaved(false);
    try {
      const storage = saveNetworkConfig(config);
      engine?.reloadNetwork();
      const stored = await storage;
      if (version === formVersion.current) {
        setSaved(stored);
        if (!stored) setProblems(['Network settings were applied for this run, but could not be saved. Try again before restarting.']);
      }
    } finally {
      savePending.current = false;
      setSaving(false);
    }
  }
  function edit<T>(setter: (value: T) => void, value: T) {
    formVersion.current += 1;
    setSaved(false);
    setter(value);
  }

  function validate(): { config: NetworkConfig; errors: string[] } {
    const errors: string[] = [];
    const stunList = lines(stun).flatMap((l) => l.split(',')).map((s) => s.trim()).filter(Boolean);
    const badStun = stunList.filter((u) => !isIceUrl(u, ['stun', 'stuns']));
    if (badStun.length > 0) errors.push(`Invalid STUN URL: ${badStun[0]}`);

    const turnList: NetworkConfig['turn'] = [];
    const rawTurn = lines(turnUrls);
    if (rawTurn.length > 0) {
      if (!turnUser || !turnPass) {
        errors.push('TURN username and password are required when TURN servers are configured.');
      }
      for (const line of rawTurn) {
        const urls = line.split(',').map((u) => u.trim()).filter(Boolean);
        const bad = urls.filter((u) => !isIceUrl(u, ['turn', 'turns']));
        if (bad.length > 0) errors.push(`Invalid TURN URL: ${bad[0]}`);
        if (urls.length > 0) turnList.push({ urls, username: turnUser, credential: turnPass });
      }
    }

    const signaling: NetworkConfig['signaling'] = [];
    const nostrList = lines(nostr);
    const badNostr = nostrList.filter((u) => !isWsUrl(u));
    if (badNostr.length > 0) errors.push(`Invalid Nostr relay URL: ${badNostr[0]}`);
    if (nostrList.length > 0) signaling.push({ kind: 'nostr', relays: nostrList });

    const relayList = lines(relays);
    const badRelays = relayList.filter((u) => !isWsUrl(u));
    if (badRelays.length > 0) errors.push(`Invalid PrivCord relay URL: ${badRelays[0]}`);
    for (const u of relayList) signaling.push({ kind: 'relay', url: u });

    if (forceRelay && turnList.length === 0 && !(BUILTIN_TURN && builtinTurn)) {
      errors.push('To force TURN relay you must configure at least one working TURN server.');
    }

    return {
      config: {
        stun: stunList,
        turn: turnList,
        signaling,
        storeForward,
        forceRelay,
        bluetooth,
        transportMode,
        builtinTurn,
      },
      errors,
    };
  }

  function save() {
    const { config, errors } = validate();
    setProblems(errors);
    if (errors.length > 0) return;
    void persist(config);
  }

  function reset() {
    const d = DEFAULT_NETWORK_CONFIG;
    setStun(d.stun.join('\n'));
    setTurnUrls('');
    setTurnUser('');
    setTurnPass('');
    setNostr((d.signaling.find((s) => s.kind === 'nostr')?.relays ?? []).join('\n'));
    setRelays('');
    setStoreForward(d.storeForward);
    setForceRelay(d.forceRelay);
    setBluetooth(d.bluetooth);
    setTransportMode(d.transportMode ?? 'AUTOMATIC');
    setBuiltinTurn(true);
    setProblems([]);
    formVersion.current += 1;
    void persist(d);
  }

  const status = state?.signaling ?? 'idle';
  return (
    <section className="settings-section">
      <header>
        <h3>Network & Communication Mode</h3>
        <p className="muted">
          PrivCord operates peer-to-peer without central accounts. Select your preferred transport mode below.
        </p>
      </header>

      <MyServerSettings engine={engine} />

      <div className="field">
        <span>Communication mode</span>
        <div className="button-group" style={{ display: 'flex', flexWrap: 'wrap', gap: '8px', marginTop: '6px' }}>
          <button
            type="button"
            className={`button ${transportMode === 'AUTOMATIC' ? 'primary' : 'secondary'} small`}
            aria-pressed={transportMode === 'AUTOMATIC'}
            onClick={() => edit(setTransportMode, 'AUTOMATIC')}
          >
            Automatic
          </button>
          <button
            type="button"
            className={`button ${transportMode === 'BATTERY_SAVER' ? 'primary' : 'secondary'} small`}
            aria-pressed={transportMode === 'BATTERY_SAVER'}
            onClick={() => edit(setTransportMode, 'BATTERY_SAVER')}
          >
            Battery saver
          </button>
          <button
            type="button"
            className={`button ${transportMode === 'OFFLINE_ONLY' ? 'primary' : 'secondary'} small`}
            aria-pressed={transportMode === 'OFFLINE_ONLY'}
            onClick={() => edit(setTransportMode, 'OFFLINE_ONLY')}
          >
            Offline only
          </button>
          <button
            type="button"
            className={`button ${transportMode === 'BLUETOOTH_ONLY' ? 'primary' : 'secondary'} small`}
            aria-pressed={transportMode === 'BLUETOOTH_ONLY'}
            onClick={() => edit(setTransportMode, 'BLUETOOTH_ONLY')}
          >
            Bluetooth only
          </button>
          <button
            type="button"
            className={`button ${transportMode === 'INTERNET_ONLY' ? 'primary' : 'secondary'} small`}
            aria-pressed={transportMode === 'INTERNET_ONLY'}
            onClick={() => edit(setTransportMode, 'INTERNET_ONLY')}
          >
            Internet only
          </button>
        </div>
        <p className="muted small" style={{ marginTop: '4px' }}>
          {transportMode === 'AUTOMATIC' && 'Tries direct Bluetooth, then WebRTC P2P, then the relay outbox.'}
          {transportMode === 'BATTERY_SAVER' && 'Pauses automatic Bluetooth searches and reduces idle connection attempts. You can still connect over Bluetooth manually.'}
          {transportMode === 'OFFLINE_ONLY' && 'Uses paired Bluetooth and local Wi-Fi between linked devices. Internet messaging is paused.'}
          {transportMode === 'BLUETOOTH_ONLY' && 'Uses Bluetooth for messaging. Local Wi-Fi and internet messaging are paused.'}
          {transportMode === 'INTERNET_ONLY' && 'Disables Bluetooth completely; uses WebRTC P2P and configured relays.'}
        </p>
      </div>

      <label className="field">
        <span>Signaling: Nostr relays (finds your friend; decentralized, one per line)</span>
        <textarea rows={3} value={nostr} onChange={(e) => edit(setNostr, e.target.value)} placeholder="wss://relay.example" />
      </label>
      <label className="field">
        <span>Signaling: your own PrivCord relay (optional, one per line)</span>
        <textarea rows={2} value={relays} onChange={(e) => edit(setRelays, e.target.value)} placeholder="wss://my-relay.example.org" />
      </label>
      <p className="muted small">
        Signaling status: <strong>{status}</strong>.
      </p>

      <label className="field">
        <span>STUN servers (learn your public address; no messages pass through)</span>
        <textarea rows={2} value={stun} onChange={(e) => edit(setStun, e.target.value)} placeholder="stun:stun.example.org:3478" />
      </label>

      <label className="field">
        <span>Paste a relay setup line (from a friend or from your own relay) to fill in the three boxes below</span>
        <input
          aria-label="Relay setup line"
          placeholder="PRIVCORD-TURN1:..."
          autoComplete="off"
          onChange={(e) => {
            const t = parseTurnShare(e.target.value);
            if (!t) return;
            setSaved(false);
            setTurnUrls(t.urls.join(','));
            setTurnUser(t.username);
            setTurnPass(t.credential);
            e.target.value = '';
          }}
        />
      </label>
      <label className="field">
        <span>TURN servers (relay traffic when no direct path exists; one per line, comma-separate alternatives)</span>
        <textarea rows={2} value={turnUrls} onChange={(e) => edit(setTurnUrls, e.target.value)} placeholder="turn:turn.example.org:3478" />
      </label>
      <div className="field-row">
        <label className="field">
          <span>TURN username</span>
          <input value={turnUser} onChange={(e) => edit(setTurnUser, e.target.value)} autoComplete="off" />
        </label>
        <label className="field">
          <span>TURN password</span>
          <input type="password" value={turnPass} onChange={(e) => edit(setTurnPass, e.target.value)} autoComplete="off" />
        </label>
      </div>

      <Toggle
        label="Bluetooth (works with no internet)"
        hint="Also look for your friend over Bluetooth LE when you are close by. Needs a Bluetooth-capable build."
        checked={bluetooth}
        onChange={(v) => edit(setBluetooth, v)}
      />
      {BUILTIN_TURN ? (
        <Toggle
          label="PrivCord relay when a direct link fails"
          hint="Some networks block direct connections. The relay then passes the encrypted traffic on; it cannot read it."
          checked={builtinTurn}
          onChange={(v) => edit(setBuiltinTurn, v)}
        />
      ) : null}
      <Toggle
        label="Hide my IP address from friends"
        hint="Hides your IP address from your friend. Slower, and needs a TURN server."
        checked={forceRelay}
        onChange={(v) => edit(setForceRelay, v)}
      />
      <Toggle
        label="Private mode (Tor)"
        hint="Connects to the relays through Tor (the Tor service must be running on port 9050) and makes no direct connections, so neither friends nor relays see your IP address. Messages arrive through the relays, more slowly. PrivCord restarts to apply this."
        checked={torModeActive()}
        onChange={(on) => {
          if (!window.confirm(on ? 'Turn on private mode? PrivCord will restart.' : 'Turn off private mode? PrivCord will restart.')) return;
          setTorMode(on).catch((e: unknown) => setProblems([`Could not change private mode: ${String((e as Error)?.message ?? e)}`]));
        }}
      />
      <Toggle
        label="Store-and-forward relay (messages while your friend is offline)"
        hint="Sends each message, encrypted for your friend, to the relays above so it arrives when they come online. On by default: without it a message only arrives while both of you are online at once."
        checked={storeForward}
        onChange={(v) => edit(setStoreForward, v)}
      />

      {problems.length > 0 ? (
        <div className="callout warning" role="alert">
          <InfoIcon size={17} />
          <div>
            {problems.map((p) => (
              <p key={p}>{p}</p>
            ))}
          </div>
        </div>
      ) : null}
      <div className="button-row">
        <button type="button" className="button primary" disabled={saving} onClick={save}>
          <CheckIcon size={15} />
          {saving ? 'Saving…' : saved ? 'Saved' : 'Save network settings'}
        </button>
        <button type="button" className="button ghost" disabled={saving} onClick={reset}>
          Reset to defaults
        </button>
      </div>
      <div className="callout subtle">
        <InfoIcon size={17} />
        <p>
          Default STUN and Nostr servers are public third-party services. They see connection metadata (your IP
          address and when you connect), never message content. Run your own relay or TURN server to avoid that.
        </p>
      </div>
    </section>
  );
}
