import { useEffect, useState } from 'react';
import { loadNetworkConfig } from '../lib/network';
import { privacyCheckup, SECTION_OF, type CheckupItem } from '../lib/privacyCheckup';
import type { ChatEngineApi } from '../lib/engineApi';
import type { AppSettings } from '../lib/settings';
import type { ChatState } from '../lib/chatTypes';
import { isLockEnabled } from '../lib/appLock';
import { hidesIp } from '../lib/insightInputs';
import type { SettingsSection } from './SettingsDialog';
import { AlertIcon, CheckIcon } from './Icons';

export const LAST_BACKUP_KEY = 'duochat.lastBackupAt';

async function lastBackupAt(): Promise<number> {
  let best = 0;
  try {
    best = Number(localStorage.getItem(LAST_BACKUP_KEY)) || 0;
  } catch {
    /* no storage */
  }
  try {
    const { invoke } = await import('@tauri-apps/api/core');
    const s = await invoke<{ lastAt: number }>('auto_backup_status');
    if (s.lastAt > best) best = s.lastAt;
  } catch {
    /* not the desktop app */
  }
  return best;
}

/** A short list of privacy basics, how many hold, and a button to fix each one. Everything is read on this device. */
export function PrivacyCheckup({
  engine,
  settings,
  state,
  go,
}: {
  engine: ChatEngineApi | null;
  settings: AppSettings;
  state: ChatState;
  go: (section: SettingsSection) => void;
}) {
  const [backupAt, setBackupAt] = useState(0);
  useEffect(() => {
    void lastBackupAt().then(setBackupAt);
  }, []);
  const input = {
    app_lock: isLockEnabled(),
    last_backup_at: backupAt,
    hide_ip: hidesIp(loadNetworkConfig()),
    previews_off: !settings.notificationPreviews,
    group_only: settings.groupOnly,
    panic_wipe: settings.panicWipe,
    stale_devices: (state.devices ?? []).filter((d) => d.stale).length,
    now_ms: Date.now(),
  };
  // The packaged app asks the shared engine, so Windows and Android give the same answer. The browser-only development
  // engine has no Rust behind it and uses the TypeScript copy of the same rules.
  const [result, setResult] = useState<{
    engine: ChatEngineApi; key: string; items: CheckupItem[] | null;
  } | null>(null);
  const [attempt, setAttempt] = useState(0);
  const key = JSON.stringify({ ...input, now_ms: 0 });
  useEffect(() => {
    let live = true;
    if (!engine?.insight) return;
    setResult(null);
    void engine.insight('checkup', input).then(
      (raw) => {
        if (!live) return;
        if (!Array.isArray(raw) || !raw.length || !raw.every(r => r && typeof r.id === 'string'
          && typeof r.label === 'string' && typeof r.hint === 'string' && typeof r.ok === 'boolean')) {
          setResult({ engine, key, items: null });
          return;
        }
        setResult({ engine, key, items: raw.map((r) => ({ ...(r as Omit<CheckupItem, 'section'>), section: SECTION_OF[(r as { id: string }).id] ?? 'security' })) });
      },
      () => { if (live) setResult({ engine, key, items: null }); },
    );
    return () => {
      live = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [engine, key, attempt]);
  const current = result?.key === key && result.engine === engine ? result : null;
  const items = engine?.insight ? current?.items : privacyCheckup(input).items;
  if (!items) return (
    <div className="card-box checkup">
      <strong>Privacy checkup</strong>
      {current && current.items === null ? (
        <>
          <p className="status-text error" role="alert">Could not refresh privacy checkup.</p>
          <button type="button" className="button secondary small" onClick={() => { setResult(null); setAttempt(n => n + 1); }}>Retry</button>
        </>
      ) : <p className="muted small" role="status">Loading…</p>}
    </div>
  );
  const score = items.filter((x) => x.ok).length;
  const total = items.length;
  return (
    <div className="card-box checkup">
      <div className="card-title">
        <strong>Privacy checkup</strong>
        <span className="checkup-score" aria-label={`${score} of ${total} in place`}>
          {score}/{total}
        </span>
      </div>
      <div className="checkup-bar" role="presentation">
        <span style={{ width: `${(score / total) * 100}%` }} />
      </div>
      <ul className="checkup-list">
        {items.map((item) => (
          <li key={item.id} className={item.ok ? 'ok' : 'todo'}>
            <span className="checkup-mark">{item.ok ? <CheckIcon size={15} /> : <AlertIcon size={15} />}</span>
            <span className="checkup-text">
              <strong>{item.label}</strong>
              <span className="muted small">{item.hint}</span>
            </span>
            {item.ok ? null : (
              <button type="button" className="button ghost small" onClick={() => go(item.section)}>
                Fix
              </button>
            )}
          </li>
        ))}
      </ul>
    </div>
  );
}
