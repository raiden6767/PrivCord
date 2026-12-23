import { useEffect, useRef, useState } from 'react';
import { loadNetworkConfig } from '../lib/network';
import type { AppSettings } from '../lib/settings';
import { RECHECK_MS, SNOOZE_MS, buildOf, checkForUpdate, dueForCheck, installUpdate, mayCheckForUpdates, shouldOffer, supportsInAppUpdates, type FoundUpdate } from '../lib/updates';

/** Installs a found update: the app closes and comes back as the new version. */
function InstallButton({ found, onBusyChange }: { found: FoundUpdate; onBusyChange?: (busy: boolean) => void }) {
  const [busy, setBusy] = useState(false);
  const pending = useRef(false);
  const [error, setError] = useState<string | null>(null);
  return (
    <>
      <button
        type="button"
        className="button primary small"
        disabled={busy}
        onClick={() => {
          if (pending.current) return;
          pending.current = true;
          setBusy(true);
          onBusyChange?.(true);
          setError(null);
          installUpdate(found.version).catch((e: unknown) => {
            pending.current = false;
            setBusy(false);
            onBusyChange?.(false);
            setError(String((e as Error)?.message ?? e));
          });
        }}
      >
        {busy ? 'Downloading…' : `Install ${found.version}`}
      </button>
      {error ? <p className="muted small">{error}</p> : null}
    </>
  );
}

/** Settings (About): "Check for updates now" with its result. The switch itself lives in the dialog. */
export function UpdateCheck() {
  const allowed = mayCheckForUpdates(loadNetworkConfig());
  const [checking, setChecking] = useState(false);
  const [status, setStatus] = useState<string | null>(null);
  const [found, setFound] = useState<FoundUpdate | null>(null);
  if (!supportsInAppUpdates()) {
    return <p className="muted small">Download Linux updates from the PrivCord GitHub releases page.</p>;
  }
  if (!allowed) {
    return <p className="muted small">Turn off Hide my IP and Tor mode to check for updates: a check contacts GitHub directly.</p>;
  }
  return (
    <>
      <div className="button-row">
        <button
          type="button"
          className="button secondary small"
          disabled={checking}
          onClick={() => {
            setChecking(true);
            setStatus(null);
            setFound(null);
            checkForUpdate()
              .then((update) => {
                setFound(update);
                setStatus(update ? `Version ${update.version} is available.` : 'You are up to date.');
              })
              .catch(() => setStatus('Could not check for updates. Try again later.'))
              .finally(() => setChecking(false));
          }}
        >
          {checking ? 'Checking…' : 'Check for updates now'}
        </button>
        {found ? <InstallButton found={found} /> : null}
      </div>
      {status ? <p className="muted small">{status}</p> : null}
    </>
  );
}

/**
 * A quiet banner when a newer build exists. The app usually stays running in the tray, so one look at start is not enough:
 * it looks again whenever the window comes back to the front, and on a timer, at most every six hours. A look that fails
 * (no network yet) is tried again next time. "Later" is remembered for three days.
 */
export function UpdateBanner({ settings, updateSettings }: { settings: AppSettings; updateSettings: (patch: Partial<AppSettings>) => void }) {
  const [found, setFound] = useState<FoundUpdate | null>(null);
  const wanted = settings.updateChecks && supportsInAppUpdates();
  // Read when a build is found, not when the effect starts: "Later" must not restart the checking.
  const snooze = useRef({ until: settings.updateSnoozedUntil, for: settings.updateSnoozedFor });
  snooze.current = { until: settings.updateSnoozedUntil, for: settings.updateSnoozedFor };
  useEffect(() => {
    if (!wanted) {
      setFound(null);
      return;
    }
    let live = true;
    let checking = false;
    let lastDone = 0;
    const look = () => {
      if (checking || !dueForCheck(lastDone) || !mayCheckForUpdates(loadNetworkConfig())) return;
      const started = Date.now();
      checking = true;
      checkForUpdate()
        .then((update) => {
          lastDone = started;
          if (live && mayCheckForUpdates(loadNetworkConfig())) {
            setFound(update && shouldOffer(update, snooze.current.until, snooze.current.for) ? update : null);
          }
        })
        .catch(() => undefined)
        .finally(() => { checking = false; });
    };
    const back = () => {
      if (document.visibilityState === 'visible') look();
    };
    look();
    document.addEventListener('visibilitychange', back);
    window.addEventListener('focus', back);
    const timer = window.setInterval(look, RECHECK_MS);
    return () => {
      live = false;
      document.removeEventListener('visibilitychange', back);
      window.removeEventListener('focus', back);
      window.clearInterval(timer);
    };
  }, [wanted]);
  if (!wanted || !found || !mayCheckForUpdates(loadNetworkConfig())) return null;
  return <UpdatePrompt key={found.version} found={found} onLater={() => {
    setFound(null);
    updateSettings({ updateSnoozedUntil: Date.now() + SNOOZE_MS, updateSnoozedFor: buildOf(found.version) });
  }} />;
}

/** The automatic prompt stays put until the installer starts or fails, with keyboard focus inside it. */
function UpdatePrompt({ found, onLater }: { found: FoundUpdate; onLater: () => void }) {
  const [installing, setInstalling] = useState(false);
  const busy = useRef(false);
  const dialog = useRef<HTMLDivElement>(null);
  const later = useRef<HTMLButtonElement>(null);
  const dismiss = useRef(onLater);
  dismiss.current = onLater;
  useEffect(() => {
    const previous = document.activeElement as HTMLElement | null;
    later.current?.focus();
    const handleKey = (event: KeyboardEvent) => {
      const box = dialog.current;
      if (!box) return;
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        if (!busy.current) dismiss.current();
        return;
      }
      if (event.key !== 'Tab') return;
      const controls = [...box.querySelectorAll<HTMLButtonElement>('button:not([disabled])')];
      if (!controls.length) {
        event.preventDefault();
        event.stopPropagation();
        box.focus();
      } else {
        const first = controls[0]!;
        const last = controls[controls.length - 1]!;
        if (!box.contains(document.activeElement) || document.activeElement === box
          || (event.shiftKey ? document.activeElement === first : document.activeElement === last)) {
          event.preventDefault();
          event.stopPropagation();
          (event.shiftKey ? last : first).focus();
        }
      }
    };
    document.addEventListener('keydown', handleKey, true);
    return () => {
      document.removeEventListener('keydown', handleKey, true);
      previous?.focus();
    };
  }, []);
  return (
    <div className="update-backdrop">
      <div ref={dialog} tabIndex={-1} className="update-dialog" role="alertdialog" aria-modal="true" aria-labelledby="update-title">
        <h2 id="update-title">Update available</h2>
        <p className="muted">PrivCord {found.version} is ready. Your messages and settings stay as they are.</p>
        <div className="update-actions">
          <InstallButton found={found} onBusyChange={value => {
            busy.current = value;
            setInstalling(value);
            if (value) dialog.current?.focus();
          }} />
          <button ref={later} type="button" className="button secondary small" disabled={installing}
            onClick={() => { if (!busy.current) onLater(); }}>
            Later
          </button>
        </div>
      </div>
    </div>
  );
}
