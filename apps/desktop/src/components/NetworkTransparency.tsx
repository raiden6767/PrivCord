import { useEffect, useState } from 'react';
import type { ChatEngineApi } from '../lib/engineApi';
import { loadNetworkConfig } from '../lib/network';
import { networkHosts, type HostRow } from '../lib/networkHosts';

/** Every internet host this device may contact, and why, straight from the settings that decide it. */
export function NetworkTransparency({ engine, updateChecks = false }: { engine: ChatEngineApi | null; updateChecks?: boolean }) {
  const net = loadNetworkConfig();
  const input = {
    mode: net.transportMode ?? 'AUTOMATIC',
    force_relay: net.forceRelay,
    nostr: net.signaling.flatMap((s) => (s.kind === 'nostr' ? s.relays : [])),
    relays: net.signaling.flatMap((s) => (s.kind === 'relay' ? [s.url] : [])),
    stun: net.stun,
    turn: net.turn.flatMap((t) => t.urls),
    tor: net.torMode === true,
    updates: updateChecks,
  };
  const key = JSON.stringify(input);
  const [result, setResult] = useState<{ engine: ChatEngineApi; key: string; rows: HostRow[] | null } | null>(null);
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let live = true;
    setResult(null);
    if (!engine?.insight) return;
    void engine.insight('hosts', input).then(
      (raw) => {
        if (live) setResult({ engine, key, rows: Array.isArray(raw) ? raw as HostRow[] : null });
      },
      () => { if (live) setResult({ engine, key, rows: null }); },
    );
    return () => { live = false; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [engine, key, attempt]);
  const current = result?.engine === engine && result.key === key ? result : null;
  const rows = engine?.insight ? current?.rows : networkHosts(net, updateChecks);
  return (
    <div className="card-box">
      <div className="card-title">
        <strong>What this app connects to</strong>
      </div>
      {!rows ? current?.rows === null ? (
        <><p role="alert">Could not refresh connection details.</p><button type="button" className="button secondary small" onClick={() => { setResult(null); setAttempt(n => n + 1); }}>Retry</button></>
      ) : <p className="muted small" role="status">Loading connection details…</p> : rows.length === 0 ? (
        <p className="muted small">Nothing. In this mode PrivCord only uses Bluetooth and the local network.</p>
      ) : (
        <ul className="host-list">
          {rows.map((r) => (
            <li key={`${r.host}|${r.why}`}>
              <code>{r.host}</code>
              <span className="muted small">{r.why}</span>
            </li>
          ))}
        </ul>
      )}
      {rows ? <p className="muted small">
        That is the whole list: no analytics, no ads, no account server. The one other host is github.com, only to look for a new
        version at start (Settings, About: you can turn that off, and it never runs with Hide my IP or Tor on). Your messages go
        device to device; the hosts above only help two devices find each other, and see sealed data they cannot read.
      </p> : null}
    </div>
  );
}
