import { useEffect, useRef, useState } from 'react';
import type { ChatState } from '../lib/chatTypes';
import { NO_PREFS } from '../lib/chatTypes';
import type { ChatEngineApi } from '../lib/engineApi';
import { activeMutes, engineSignaling, markWhatsNewSeen, quietNow, whatsNewPending } from '../lib/insightInputs';
import { loadNetworkConfig, torModeActive } from '../lib/network';
import { config, isTauri } from '../config';
import { Modal } from './Modal';
import { aboutThisApp, desktopPlatform, diag, setDiagOn } from '../lib/diag';
import { AlertIcon, CheckIcon, LockIcon, XIcon } from './Icons';
import type { SettingsSection } from './SettingsDialog';

/** Ask a shared-engine insight; null while loading, when the engine has none (browser dev engine) or when it fails. */
function useInsight<T>(engine: ChatEngineApi | null, name: string, input: unknown, enabled = true) {
  const [result, setResult] = useState<{ engine: ChatEngineApi; name: string; key: string; value: T | null; failed: boolean } | null>(null);
  const [attempt, setAttempt] = useState(0);
  const key = JSON.stringify(input);
  useEffect(() => {
    let live = true;
    setResult(null);
    if (!enabled || !engine?.insight) return;
    void engine.insight(name, input).then(
      (raw) => { if (live) setResult({ engine, name, key, value: raw as T, failed: false }); },
      () => { if (live) setResult({ engine, name, key, value: null, failed: true }); },
    );
    return () => { live = false; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [engine, name, key, enabled, attempt]);
  const current = enabled && result?.engine === engine && result.name === name && result.key === key ? result : null;
  return { value: current?.value ?? null, failed: current?.failed === true, retry: () => { setResult(null); setAttempt(n => n + 1); } };
}

interface Lines {
  headline: string;
  lines: string[];
}

/** The small lock chip in the chat header: what protects this kind of chat, in the engine's words. */
export function SealedBadge({ engine, kind }: { engine: ChatEngineApi | null; kind: 'direct' | 'group' | 'channel' }) {
  const [open, setOpen] = useState(false);
  const { value: info, failed, retry } = useInsight<Lines>(engine, 'chat_security', kind, open);
  if (!engine?.insight) return null;
  const label = kind === 'direct' ? 'Person' : kind === 'group' ? 'Group' : 'Channel';
  return (
    <>
      <button type="button" className="sealed-chip" onClick={() => setOpen(true)} aria-label={`${label} chat: how it is protected`}>
        <LockIcon size={12} />
        Sealed
      </button>
      <Modal open={open} onClose={() => setOpen(false)} title="How this chat is protected">
        {info ? (
          <div className="settings-section">
            <p><strong>{info.headline}</strong></p>
            <ul className="plain-list">
              {info.lines.map((l) => (
                <li key={l} className="muted small">{l}</li>
              ))}
            </ul>
          </div>
        ) : failed ? (
          <div><p role="alert">Could not load the chat details.</p><button type="button" className="button secondary small" onClick={retry}>Retry</button></div>
        ) : (
          <p className="muted small">Loading…</p>
        )}
      </Modal>
    </>
  );
}

interface Health {
  items: Array<{ id: string; ok: boolean; title: string; hint: string; fix?: string | null }>;
  verdict: { ok: boolean; id: string; text: string; fix?: string | null };
}

/** Settings > Notifications: is everything in place for messages to reach this device? */
export function DeliveryHealth({
  engine,
  state,
  notificationsEnabled,
  go,
}: {
  engine: ChatEngineApi | null;
  state: ChatState;
  notificationsEnabled: boolean;
  go: (section: SettingsSection) => void;
}) {
  const [background, setBackground] = useState<boolean | null>(null);
  const [why, setWhy] = useState(false);
  useEffect(() => {
    if (!isTauri()) return;
    let latest = 0;
    const read = () => {
      const request = ++latest;
      void import('@tauri-apps/api/core')
        .then(({ invoke }) => invoke<{ closeToTray: boolean }>('background_settings'))
        .then((v) => { if (request === latest) setBackground(v.closeToTray); })
        .catch(() => { if (request === latest) setBackground(null); });
    };
    read();
    // Turned on or off with the switch above this card: a slow older answer must not replace a newer answer.
    window.addEventListener('privcord:background-settings', read);
    return () => {
      ++latest;
      window.removeEventListener('privcord:background-settings', read);
    };
  }, []);
  const prefs = state.prefs ?? NO_PREFS;
  const input = {
    platform: desktopPlatform(),
    signaling: engineSignaling(state.signaling),
    notifications_enabled: notificationsEnabled,
    notification_permission: null,
    battery_unrestricted: null,
    background_allowed: background,
    quiet_hours_now: quietNow(prefs.quiet),
    muted_chats: activeMutes(prefs.muteUntil),
  };
  const { value: health, failed, retry } = useInsight<Health>(engine, 'health', input);
  if (!health) return failed ? (
    <div className="card-box"><strong>Delivery health</strong><p role="alert">Could not refresh delivery health.</p><button type="button" className="button secondary small" onClick={retry}>Retry</button></div>
  ) : null;
  const fix = (id: string | null | undefined) => {
    if (id === 'background_settings') document.getElementById('keep-running')?.scrollIntoView({ block: 'center', behavior: 'smooth' });
    else if (id === 'connection_settings') go('connection');
  };
  return (
    <div className="card-box checkup">
      <div className="card-title">
        <strong>Delivery health</strong>
      </div>
      <ul className="checkup-list">
        {health.items.map((item) => (
          <li key={item.id} className={item.ok ? 'ok' : 'todo'}>
            <span className="checkup-mark">{item.ok ? <CheckIcon size={15} /> : <AlertIcon size={15} />}</span>
            <span className="checkup-text">
              <strong>{item.title}</strong>
              <span className="muted small">{item.hint}</span>
            </span>
            {!item.ok && item.fix ? (
              <button type="button" className="button ghost small" onClick={() => fix(item.fix)}>
                Fix
              </button>
            ) : null}
          </li>
        ))}
      </ul>
      <div className="button-row">
        <button type="button" className="button secondary small" aria-expanded={why} onClick={() => setWhy(!why)}>
          Why am I not receiving?
        </button>
      </div>
      {why ? (
        <p className="small" role="status">
          {health.verdict.text}{' '}
          {!health.verdict.ok && health.verdict.fix ? (
            <button type="button" className="button ghost small" onClick={() => fix(health.verdict.fix)}>
              Fix
            </button>
          ) : null}
        </p>
      ) : null}
    </div>
  );
}

/** One line at the top of Settings > Devices. */
export function DevicesStrip({ engine, state }: { engine: ChatEngineApi | null; state: ChatState }) {
  const devices = (state.devices ?? []).map((d) => ({ name: d.name, last_seen: d.lastSeen ?? null, this_device: d.thisDevice, stale: d.stale === true }));
  const { value: sum } = useInsight<{ line: string }>(engine, 'devices_summary', { devices, now_ms: Math.floor(Date.now() / 60_000) * 60_000 }, devices.length > 0);
  return sum ? <p className="devices-strip">{sum.line}</p> : null;
}

export function WhatsNew({ engine, onDismiss }: { engine: ChatEngineApi | null; onDismiss?: () => void }) {
  const { value: w } = useInsight<{ version: string; lines: string[] }>(engine, 'whats_new', config.appVersion);
  if (!w?.lines?.length) return null;
  return (
    <div className={onDismiss ? 'whats-new banner' : 'card-box'}>
      <div className="card-title">
        <strong>What's new</strong>
        {onDismiss ? (
          <button type="button" className="icon-button" aria-label="Dismiss" onClick={onDismiss}>
            <XIcon size={14} />
          </button>
        ) : null}
      </div>
      <ul className="plain-list">
        {w.lines.map((l) => (
          <li key={l} className="muted small">{l}</li>
        ))}
      </ul>
    </div>
  );
}

/** Banner at the top of the chat list, once after an update. */
export function WhatsNewBanner({ engine }: { engine: ChatEngineApi | null }) {
  // Mounted again after a search clears: once dismissed it stays dismissed.
  const [shown, setShown] = useState(() => whatsNewPending(config.appVersion));
  if (!shown || !engine?.insight) return null;
  return (
    <WhatsNew
      engine={engine}
      onDismiss={() => {
        markWhatsNewSeen(config.appVersion);
        setShown(false);
      }}
    />
  );
}

/** Settings > About: diagnostics file and the self-test. Both hidden when the engine cannot do them. */
/** Downloads text as a file (nothing is uploaded: the browser saves it where the person says). */
function saveFile(name: string, data: BlobPart, type: string): void {
  const url = URL.createObjectURL(new Blob([data], { type }));
  const a = document.createElement('a');
  a.href = url;
  a.download = name;
  document.body.appendChild(a);
  a.click();
  a.remove();
  window.setTimeout(() => URL.revokeObjectURL(url), 10_000);
}

/** Settings > Diagnostic log: what the app did, kept on this computer, saved as a Markdown file (or compressed) on request. */
export function DiagLogCard({ engine }: { engine: ChatEngineApi | null }) {
  const [status, setStatus] = useState<{ enabled: boolean; entries: number } | null>(null);
  const [statusError, setStatusError] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const generation = useRef(0);
  const readVersion = useRef(0);
  const inFlight = useRef(false);
  const refresh = () => {
    const started = generation.current;
    const read = ++readVersion.current;
    setStatusError(false);
    void engine?.diagStatus?.().then(value => {
      if (started !== generation.current || read !== readVersion.current) return;
      if (!value || typeof value.enabled !== 'boolean' || !Number.isFinite(value.entries)) {
        setStatus(null);
        setStatusError(true);
      } else setStatus(value);
    }, () => {
      if (started !== generation.current || read !== readVersion.current) return;
      setStatus(null);
      setStatusError(true);
    });
  };
  useEffect(() => {
    generation.current += 1;
    inFlight.current = false;
    setStatus(null);
    setStatusError(false);
    setBusy(false);
    setNote(null);
    setError(null);
    refresh();
    return () => { generation.current += 1; inFlight.current = false; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [engine]);
  if (!engine?.diagExport) return null;
  const stamp = () => new Date().toISOString().slice(0, 16).replace(/[-:]/g, '').replace('T', '-');
  const canGzip = typeof CompressionStream !== 'undefined';

  async function act(action: (isCurrent: () => boolean) => Promise<void>, failure: string) {
    if (inFlight.current) return;
    inFlight.current = true;
    const started = generation.current;
    const isCurrent = () => started === generation.current;
    setBusy(true);
    setError(null);
    setNote(null);
    try {
      await action(isCurrent);
    } catch {
      if (isCurrent()) setError(failure);
    } finally {
      if (isCurrent()) { inFlight.current = false; setBusy(false); }
    }
  }

  async function changeEnabled(value: boolean) {
    if (!engine?.setDiagEnabled || !status) return;
    await act(async isCurrent => {
      await engine.setDiagEnabled!(value);
      if (!isCurrent()) return;
      setDiagOn(value);
      setStatus((old) => ({ enabled: value, entries: value ? (old?.entries ?? 0) : 0 }));
      refresh();
    }, 'Could not change diagnostic logging. Try again.');
  }

  async function clear() {
    if (!engine?.diagClear || !status?.enabled) return;
    await act(async isCurrent => {
      await engine.diagClear!();
      if (!isCurrent()) return;
      setNote('Log emptied.');
      refresh();
    }, 'Could not empty the log. Try again.');
  }

  async function save(compressed: boolean) {
    if (!engine?.diagExport || !status?.enabled) return;
    await act(async isCurrent => {
      diag('ui', compressed ? 'save the diagnostic log (compressed)' : 'save the diagnostic log');
      const text = await engine.diagExport!(aboutThisApp(config.appVersion));
      if (!isCurrent()) return;
      if (compressed) {
        const stream = new Blob([text]).stream().pipeThrough(new CompressionStream('gzip'));
        const blob = await new Response(stream).blob();
        if (!isCurrent()) return;
        saveFile(`privcord-log-${stamp()}.md.gz`, blob, 'application/gzip');
      } else {
        saveFile(`privcord-log-${stamp()}.md`, text, 'text/markdown');
      }
      setNote('Log saved.');
    }, 'Could not save the log. Try again.');
  }

  return (
    <div className="card-box">
      <div className="card-title">
        <strong>Diagnostic log</strong>
      </div>
      <p className="muted small">
        Writes down what the app did (connections, messages going out, buttons pressed, errors) so a problem can be found. No
        message text, names, keys or addresses go in it, and nothing is uploaded: it stays on this computer until you save it.
      </p>
      <label className="toggle-row">
        <span>Keep a diagnostic log</span>
        <input
          type="checkbox"
          role="switch"
          checked={status?.enabled ?? false}
          disabled={busy || !status || !engine.setDiagEnabled}
          onChange={(e) => void changeEnabled(e.target.checked)}
        />
      </label>
      <p className="muted small">{status ? (status.enabled ? `${status.entries} entries kept.` : 'Off. Turning it off emptied it.') : ''}</p>
      {statusError ? <><p role="alert">Could not load diagnostic log status.</p><button type="button" className="button secondary small" disabled={busy} onClick={refresh}>Retry diagnostic status</button></> : null}
      {status?.enabled ? (
        <div className="button-row">
          <button type="button" className="button secondary small" disabled={busy} onClick={() => void save(false)}>
            Save the log (.md)
          </button>
          {canGzip ? (
            <button type="button" className="button secondary small" disabled={busy} onClick={() => void save(true)}>
              Save it compressed (.md.gz)
            </button>
          ) : null}
          <button
            type="button"
            className="button secondary small"
            disabled={busy || !engine.diagClear}
            onClick={() => void clear()}
          >
            Empty the log
          </button>
        </div>
      ) : null}
      {error ? <p className="status-text error" role="alert">{error}</p> : null}
      {note ? <p className="small" role="status">{note}</p> : null}
      <p className="muted small">To report a problem, save the log and send the file along with what went wrong and roughly when.</p>
    </div>
  );
}

export function SupportTools({ engine }: { engine: ChatEngineApi | null }) {
  const [tests, setTests] = useState<Array<{ name: string; ok: boolean; detail: string }> | null>(null);
  const [busy, setBusy] = useState(false);
  const [exporting, setExporting] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const generation = useRef(0);
  const running = useRef(false);
  const saving = useRef(false);
  useEffect(() => {
    generation.current += 1;
    running.current = false;
    saving.current = false;
    setTests(null);
    setBusy(false);
    setExporting(false);
    setNote(null);
    return () => { generation.current += 1; running.current = false; saving.current = false; };
  }, [engine]);
  if (!engine?.diagnostics && !engine?.selfTest) return null;

  async function save() {
    if (!engine?.diagnostics || saving.current) return;
    saving.current = true;
    const started = generation.current;
    setExporting(true);
    setNote(null);
    try {
      const net = loadNetworkConfig();
      const text = await engine.diagnostics({
        version: config.appVersion,
        platform: desktopPlatform(),
        transport_mode: net.transportMode ?? 'AUTOMATIC',
        relay_count: net.signaling.reduce((n, s) => n + (s.kind === 'relay' ? 1 : s.kind === 'nostr' ? s.relays.length : 0), 0),
        tor: torModeActive(),
      });
      if (started !== generation.current) return;
      saveFile(`duocord-diagnostics-${new Date().toISOString().slice(0, 10)}.json`, text, 'application/json');
      setNote('Report saved.');
    } catch (e) {
      if (started === generation.current) setNote(`Could not make the report: ${String((e as Error)?.message ?? e)}`);
    } finally {
      if (started === generation.current) { saving.current = false; setExporting(false); }
    }
  }

  async function run() {
    if (!engine?.selfTest || running.current) return;
    running.current = true;
    const started = generation.current;
    setBusy(true);
    setTests(null);
    try {
      const result = await engine.selfTest();
      if (started === generation.current) setTests(result.length ? result : [{ name: 'Self-test', ok: false, detail: 'No results returned.' }]);
    } catch {
      if (started === generation.current) setTests([{ name: 'Self-test', ok: false, detail: 'Could not run.' }]);
    } finally {
      if (started === generation.current) { running.current = false; setBusy(false); }
    }
  }

  return (
    <div className="card-box">
      <div className="card-title">
        <strong>Support</strong>
      </div>
      <div className="button-row">
        {engine.diagnostics ? (
          <button type="button" className="button secondary small" disabled={exporting} onClick={() => void save()}>
            Save a diagnostics report
          </button>
        ) : null}
        {engine.selfTest ? (
          <button type="button" className="button secondary small" disabled={busy} onClick={() => void run()}>
            Run a self-test
          </button>
        ) : null}
      </div>
      <p className="muted small">The report contains counts only: no messages, names or keys.</p>
      {note ? <p className="small" role="status">{note}</p> : null}
      {tests ? (
        <ul className="checkup-list" aria-label="Self-test results">
          {tests.map((t) => (
            <li key={t.name} className={t.ok ? 'ok' : 'todo'}>
              <span className="checkup-mark">{t.ok ? <CheckIcon size={15} /> : <AlertIcon size={15} />}</span>
              <span className="checkup-text">
                <strong>{t.name}</strong>
                <span className="muted small">{t.detail}</span>
              </span>
            </li>
          ))}
        </ul>
      ) : null}
    </div>
  );
}
