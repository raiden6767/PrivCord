import { useEffect, useState } from 'react';
import type { ChatEngineApi } from '../lib/engineApi';
import { loadNetworkConfig } from '../lib/network';
import { networkHosts, type HostRow } from '../lib/networkHosts';

/** Every internet host this device may contact, and why, straight from the settings that decide it. */
export function NetworkTransparency({ engine, updateChecks = false }: { engine: ChatEngineApi | null; updateChecks?: boolean }) {
  const net = loadNetworkConfig();
  const [rows, setRows] = useState<HostRow[]>(() => networkHosts(net, updateChecks));
  useEffect(() => {
    let live = true;
    if (!engine?.insight) {
      setRows(networkHosts(net, updateChecks));
      return;
    }
    // The shared engine works the list out, so it is the same on Windows and Android.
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
    void engine.insight('hosts', input).then(
      (raw) => {
        if (live && Array.isArray(raw)) setRows(raw as HostRow[]);
      },
      () => undefined,
    );
    return () => {
      live = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [engine, JSON.stringify(net), updateChecks]);
  return (
    <div className="card-box">
      <div className="card-title">
        <strong>What this app connects to</strong>
      </div>
      {rows.length === 0 ? (
        <p className="muted small">No relay, connection setup, or update hosts are enabled.</p>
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

    </div>
  );
}
