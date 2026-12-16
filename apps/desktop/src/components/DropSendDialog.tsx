import { useMemo, useState } from 'react';
import { MAX_DIRECT_FILE_BYTES, MAX_FILE_BYTES, formatBytes } from '@duochat/protocol';
import type { ChatState } from '../lib/chatTypes';
import type { ChatEngineApi } from '../lib/engineApi';
import { filterTargets, sendTargets } from '../lib/quickSend';
import { Avatar } from './Avatar';
import { Modal } from './Modal';

/** Files dropped on the window while no chat is open: pick who gets them. */
export function DropSendDialog({
  files,
  state,
  engine,
  onClose,
  onSent,
}: {
  files: File[];
  state: ChatState;
  engine: ChatEngineApi | null;
  onClose: () => void;
  onSent: (convId: string) => void;
}) {
  const [query, setQuery] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [staging, setStaging] = useState<{ name: string; sent: number; total: number } | null>(null);
  const shown = useMemo(() => filterTargets(sendTargets(state), query), [state, query]);

  async function sendTo(convId: string) {
    if (!engine || busy) return;
    // Every file is checked before any goes: one too big halfway would leave the first ones sent and the rest not, and
    // picking someone again would send the first ones twice.
    const limit = engine.sendBigFile ? MAX_DIRECT_FILE_BYTES : MAX_FILE_BYTES;
    const tooBig = files.find((file) => file.size > limit);
    if (tooBig) {
      setError(`${tooBig.name}: files can be at most ${formatBytes(limit)}.`);
      return;
    }
    setBusy(true);
    setError(null);
    for (const file of files) {
      const big = file.size > MAX_FILE_BYTES && !!engine.sendBigFile;
      // A file that cannot be read (moved or deleted after the drop) must end as an error, not leave the buttons disabled.
      const r = await (big
        ? engine.sendBigFile!(convId, file, undefined, { onProgress: (sent, total) => setStaging({ name: file.name, sent, total }) })
        : (async () => engine.sendFile(convId, { name: file.name, mime: file.type, bytes: new Uint8Array(await file.arrayBuffer()) }))()
      ).catch(() => ({ ok: false as const, error: 'could not be read or sent.' }));
      setStaging(null);
      if (!r.ok) {
        setError(`${file.name}: ${r.error}`);
        setBusy(false);
        return;
      }
    }
    setBusy(false);
    onSent(convId);
  }

  return (
    <Modal open={files.length > 0} onClose={onClose} title={`Send ${files.length} file${files.length === 1 ? '' : 's'} to…`}>
      <div className="drop-send">
        <input
          type="search"
          className="drop-send-search"
          aria-label="Search friends and groups"
          placeholder="Search friends and groups"
          value={query}
          onChange={(event) => setQuery(event.target.value)}
        />
        <ul className="drop-send-list">
          {shown.length === 0 ? <li className="muted small">Nobody found.</li> : null}
          {shown.map((t) => (
            <li key={t.id}>
              <button type="button" className="drop-send-row" disabled={busy} onClick={() => void sendTo(t.id)}>
                <Avatar name={t.name} size={32} group={t.group} />
                <span>{t.name}</span>
              </button>
            </li>
          ))}
        </ul>
        {staging ? (
          <p className="small" role="status">
            Preparing {staging.name}: {formatBytes(staging.sent)} of {formatBytes(staging.total)}
            <progress max={staging.total} value={staging.sent} aria-label={`Preparing ${staging.name}`} />
          </p>
        ) : null}
        {error ? <p className="small" role="alert">{error}</p> : null}
      </div>
    </Modal>
  );
}
