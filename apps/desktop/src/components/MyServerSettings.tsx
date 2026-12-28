import { useRef, useState } from 'react';
import { candidates, discover, MAX_SERVERS, MyServerError, type SavedServer, type ServerInfo } from '../lib/myServer';
import { fetchSavedServer, loadMyServers, saveMyServers, serverDiscoveryAllowed, serverInfo, setServerInfo } from '../lib/network';
import { refreshMyServers } from '../lib/myServerLoop';
import type { ChatEngineApi } from '../lib/engineApi';

function connectionStatus(info: ServerInfo | null): string {
  if (!info) return 'Checking…';
  if (info.error) return info.error;
  if (!info.capabilitiesVerified) return info.turn ? 'Connected. Calls can use its relay.' : 'Connected. Messages only.';
  const roles = [info.relay && 'messages', info.turn && 'calls'].filter(Boolean).join(' and ');
  return roles ? `Verified server. Available for ${roles}.` : 'Verified server. No messaging or call relay.';
}

/** One address (and a token if the server wants one): the relay, STUN and TURN come from the server itself. */
export function MyServerSettings({ engine }: { engine: ChatEngineApi | null }) {
  const [servers, setServers] = useState<SavedServer[]>(loadMyServers);
  const [address, setAddress] = useState('');
  const [token, setToken] = useState('');
  const [needsToken, setNeedsToken] = useState(false);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const inFlight = useRef(false);
  const formVersion = useRef(0);
  const [, bump] = useState(0);
  const canDiscover = serverDiscoveryAllowed();

  async function add(e: React.FormEvent) {
    e.preventDefault();
    if (inFlight.current || !serverDiscoveryAllowed() || !address.trim()) return;
    inFlight.current = true;
    const submittedVersion = formVersion.current;
    setError('');
    setBusy(true);
    try {
      const origins = candidates(address);
      const prior = loadMyServers().find((s) => origins.includes(s.base));
      const found = await discover(address, token.trim(), fetchSavedServer,
        Date.now(), prior?.key, prior?.capabilitiesRequired, prior?.base);
      const current = loadMyServers();
      const match = current.find((s) => s.base === found.saved.base);
      if ((match?.key && match.key !== found.saved.key) || (match?.capabilitiesRequired && !found.saved.capabilitiesRequired)) {
        throw new MyServerError('The saved server changed during this check. Try again.', 'identity-changed');
      }
      const next = [...current.filter((s) => s.base !== found.saved.base), found.saved].slice(-MAX_SERVERS);
      saveMyServers(next);
      setServerInfo(found.saved.base, found.info);
      setServers(next);
      if (formVersion.current === submittedVersion) {
        setAddress('');
        setToken('');
        setNeedsToken(false);
      }
      engine?.reloadNetwork();
    } catch (err) {
      if (formVersion.current === submittedVersion) {
        if (err instanceof MyServerError && (err.kind === 'needs-token' || err.kind === 'unauthorized')) setNeedsToken(true);
        setError(err instanceof Error ? err.message : 'Could not add that server.');
      }
    } finally {
      inFlight.current = false;
      setBusy(false);
    }
  }

  function remove(base: string) {
    const next = loadMyServers().filter((s) => s.base !== base);
    saveMyServers(next);
    setServers(next);
    engine?.reloadNetwork();
  }

  async function check() {
    if (inFlight.current || !serverDiscoveryAllowed()) return;
    inFlight.current = true;
    setBusy(true);
    setError('');
    try {
      await refreshMyServers(true, () => {
        setServers(loadMyServers());
        engine?.reloadNetwork();
      });
      bump((n) => n + 1);
    } catch {
      setError('Could not check servers.');
    } finally {
      inFlight.current = false;
      setBusy(false);
    }
  }

  return (
    <div className="field">
      <strong>Use my server</strong>
      <p className="muted small">
        Type the address of a PrivCord server you or a friend runs. The relay and call servers come from it, so there is
        nothing else to fill in. Your messages stay sealed: the server only carries them.
      </p>
      {servers.map((s) => {
        const info = serverInfo(s.base);
        return (
          <div key={s.base} className="toggle-row">
            <div>
              <strong>{s.name}</strong>
              <p className={info?.identity?.state === 'changed' ? 'error small' : 'muted small'} role={info?.identity?.state === 'changed' ? 'alert' : 'status'}>
                {connectionStatus(info)}
              </p>
              {info?.identity && info.identity.state !== 'changed' && (
                <p className="muted small">
                  {info.identity.state === 'unverified'
                    ? 'This server does not prove who it is (an older server).'
                    : `Identity ${info.identity.fingerprint}${info.identity.state === 'new' ? ': remembered now. Check it matches what its owner told you.' : ': checked, same server as when you added it.'}`}
                </p>
              )}
            </div>
            <button type="button" className="button secondary small" onClick={() => remove(s.base)} aria-label={`Remove ${s.name}`}>
              Remove
            </button>
          </div>
        );
      })}
      {servers.length > 0 && (
        <button type="button" className="button secondary small" onClick={() => void check()} disabled={busy || !canDiscover}>
          Check again
        </button>
      )}
      {servers.length < MAX_SERVERS && (
        <form onSubmit={(e) => void add(e)}>
          <label className="field">
            <span>Server address or bootstrap link</span>
            <input value={address} onChange={(e) => { formVersion.current += 1; setAddress(e.target.value); setError(''); setNeedsToken(false); setToken(''); }} placeholder="relay.example.com" autoCapitalize="off" spellCheck={false} aria-invalid={Boolean(error)} />
          </label>
          {(needsToken || token) && (
            <label className="field">
              <span>Access token</span>
              <input type="password" value={token} onChange={(e) => { formVersion.current += 1; setToken(e.target.value); setError(''); }} autoComplete="off" spellCheck={false} />
            </label>
          )}
          {!canDiscover && <p className="muted small">The current connection mode pauses server discovery.</p>}
          <button type="submit" className="button primary small" disabled={busy || !canDiscover || !address.trim()}>
            {busy ? 'Looking…' : 'Add server'}
          </button>
        </form>
      )}
      {error && <p className="error small" role="alert">{error}</p>}
    </div>
  );
}
