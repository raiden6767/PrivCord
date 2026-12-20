import { useState } from 'react';
import type { DeviceInfo } from '../lib/chatTypes';
import type { ChatEngineApi } from '../lib/engineApi';

function when(ms: number): string {
  return new Date(ms).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' });
}

/**
 * One device of the account in Settings › Devices, with removal (docs/design/syncengine.md §2): asked for from any
 * device, it happens in 24 hours unless taken back; with the recovery phrase, at once.
 */
export function DeviceRow({ device, engine, checkedAt }: { device: DeviceInfo; engine: ChatEngineApi | null; checkedAt?: number }) {
  const [open, setOpen] = useState(false);
  const [phrase, setPhrase] = useState('');
  const [passphrase, setPassphrase] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const canRemove = !device.thisDevice && !!engine?.requestDeviceRemoval;

  const close = () => {
    setOpen(false);
    setPhrase('');
    setPassphrase('');
    setError(null);
  };

  const run = async (action: () => Promise<void> | undefined) => {
    setBusy(true);
    setError(null);
    try {
      await action();
      close();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <li className="device-row">
      <div className="device-row-main">
        <span>
          {device.name}
          {device.thisDevice ? <span className="muted small"> (this device)</span> : null}
        </span>
        <span className="muted small">since {new Date(device.addedAt).toLocaleDateString()}</span>
      </div>
      {!device.thisDevice && !device.stale && !device.removalAt ? (
        <p className="muted small device-row-note">
          {device.syncConfirmed === true
            ? (checkedAt ? `Chat history matched · ${when(checkedAt)}` : 'Chat history matched at last check')
            : device.syncConfirmed === false
              ? 'Chat history still catching up'
              : 'Waiting for sync confirmation. Open PrivCord on this device to check.'}
        </p>
      ) : null}
      {!device.stale && !device.removalAt ? (
        <p className="muted small device-row-note">
          {device.mediaSyncEnabled === undefined
            ? 'Media status has not been reported by this device yet.'
            : !device.mediaSyncEnabled
              ? 'File and voice message sync is off on this device.'
              : device.mediaPendingFiles === 0
                ? `No media is currently waiting on this device${device.mediaReportedAt ? ` · reported ${when(device.mediaReportedAt)}` : ''}.`
              : `${device.mediaPendingFiles ?? 'Some'} media item${device.mediaPendingFiles === 1 ? '' : 's'} still waiting on this device${device.mediaPendingBytes ? ` · attachments total ${Math.ceil(device.mediaPendingBytes / 1_000_000)} MB` : ''}${device.mediaReportedAt ? ` · reported ${when(device.mediaReportedAt)}` : ''}.`}
        </p>
      ) : null}
      {device.removalAt ? (
        <div className="device-row-note">
          <span className="small">Will be removed {when(device.removalAt)}.</span>
          <button
            type="button"
            className="button ghost small"
            disabled={busy}
            onClick={() => void run(() => engine?.cancelDeviceRemoval?.(device.id))}
          >
            Keep it
          </button>
        </div>
      ) : device.stale && !device.thisDevice ? (
        <p className="muted small device-row-note">
          Not seen for 90 days{device.lastSeen ? ` (last ${new Date(device.lastSeen).toLocaleDateString()})` : ''}. Remove
          it, or open the app on it to reconnect.
        </p>
      ) : null}
      {canRemove && !device.removalAt && !open ? (
        <div className="button-row">
          <button type="button" className="button ghost small" onClick={() => setOpen(true)}>
            Remove…
          </button>
        </div>
      ) : null}
      {open ? (
        <div className="device-remove">
          <p className="small">
            {device.name} stops getting your messages and is told to erase everything on it the next time it connects
            (that cannot be guaranteed if it never does). Your chats on your other devices stay as they are.
          </p>
          <div className="button-row">
            <button
              type="button"
              className="button danger"
              disabled={busy || !!phrase.trim() || !!passphrase}
              onClick={() => void run(() => engine?.requestDeviceRemoval?.(device.id))}
            >
              Remove in 24 hours
            </button>
            <button type="button" className="button ghost" disabled={busy} onClick={close}>
              Cancel
            </button>
          </div>
          <p className="muted small">
            Every device sees the request and can take it back for a day, so a stolen device cannot quietly remove the
            others. To remove it right away, enter your recovery phrase (it is not kept).
          </p>
          <label className="field">
            <span className="small">Recovery phrase (12 words)</span>
            <input
              type="password"
              value={phrase}
              autoComplete="off"
              spellCheck={false}
              onPaste={(event) => {
                // Password inputs silently join words separated by line breaks.
                const text = event.clipboardData.getData('text/plain');
                if (!/[\r\n]/.test(text)) return;
                event.preventDefault();
                const { selectionStart, selectionEnd } = event.currentTarget;
                setPhrase(phrase.slice(0, selectionStart ?? phrase.length) +
                  text.replace(/\s+/g, ' ') + phrase.slice(selectionEnd ?? phrase.length));
              }}
              onChange={(e) => setPhrase(e.target.value)}
            />
          </label>
          <label className="field">
            <span className="small">Passphrase (only if your account was set up with one)</span>
            <input
              type="password"
              value={passphrase}
              autoComplete="off"
              onChange={(e) => setPassphrase(e.target.value)}
            />
          </label>
          <div className="button-row">
            <button
              type="button"
              className="button danger"
              disabled={busy || phrase.trim().split(/\s+/).length !== 12 || !engine?.removeDeviceNow}
              onClick={() => void run(() => engine?.removeDeviceNow?.(device.id, phrase.trim().replace(/\s+/g, ' '), passphrase))}
            >
              Remove now
            </button>
          </div>
          {error ? <p className="error-text small">{error}</p> : null}
        </div>
      ) : null}
      {error && !open ? <p className="error-text small">{error}</p> : null}
    </li>
  );
}
