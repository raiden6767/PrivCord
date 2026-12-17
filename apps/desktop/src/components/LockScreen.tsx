import { useCallback, useEffect, useRef, useState } from 'react';
import { unlock } from '../lib/appLock';
import { BrandMark } from './Avatar';

/** Covers the whole app until the user passes Windows Hello (or the device passkey prompt). */
export function LockScreen({ onUnlocked }: { onUnlocked: () => void }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const asked = useRef(false);
  const root = useRef<HTMLDivElement>(null);

  // The chats stay mounted under the cover, so they are made inert while locked: no focus left in the composer to type
  // into, no select-all and copy of the messages, no keys reaching a dialog that was open when the app locked.
  useEffect(() => {
    const self = root.current;
    if (!self) return;
    (document.activeElement as HTMLElement | null)?.blur?.();
    const touched: HTMLElement[] = [];
    const cover = (el: Node) => {
      if (!(el instanceof HTMLElement) || el.inert || el.contains(self)) return;
      el.inert = true;
      touched.push(el);
    };
    // A dialog that opens while locked (a friend request, an update) is added after this ran: cover it too, or it takes
    // the keyboard under the lock screen.
    const added = new MutationObserver((records) => {
      for (const record of records) record.addedNodes.forEach(cover);
    });
    for (let node: HTMLElement | null = self; node && node !== document.body; node = node.parentElement) {
      const parent: HTMLElement | null = node.parentElement;
      if (!parent) break;
      for (const sibling of Array.from(parent.children)) cover(sibling);
      added.observe(parent, { childList: true });
    }
    window.getSelection()?.removeAllRanges();
    return () => {
      added.disconnect();
      for (const el of touched) el.inert = false;
    };
  }, []);

  const ask = useCallback(async () => {
    setBusy(true);
    setError(null);
    try {
      if (await unlock()) onUnlocked();
      else setError('That did not work. Try again.');
    } catch {
      setError('Unlocking was cancelled. Try again.');
    } finally {
      setBusy(false);
    }
  }, [onUnlocked]);

  useEffect(() => {
    if (asked.current) return;
    asked.current = true;
    void ask();
  }, [ask]);

  return (
    <div ref={root} className="lock-screen" role="dialog" aria-modal="true" aria-label="PrivCord is locked">
      <div className="splash">
        <BrandMark size={72} />
        <h1>PrivCord is locked</h1>
        <p className="muted">Use Windows Hello (face, fingerprint or PIN) to open your chats.</p>
        <button type="button" className="button primary" onClick={() => void ask()} disabled={busy}>
          Unlock
        </button>
        {error ? (
          <p className="status-text error" role="alert">
            {error}
          </p>
        ) : null}
      </div>
    </div>
  );
}
