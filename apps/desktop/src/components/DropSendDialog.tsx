import { useMemo, useRef, useState } from 'react';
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
  const sending = useRef(false);
  const [resume, setResume] = useState<{ target: string; queued: number } | null>(null);
  const remaining = files.length - (resume?.queued ?? 0);
  const [error, setError] = useState<string | null>(null);
  const [staging, setStaging] = useState<{ name: string; sent: number; total: number } | null>(null);
  const shown = useMemo(() => filterTargets(sendTargets(state), query), [state, query]);

  async function sendTo(convId: string) {
    if (!engine || sending.current || (resume && resume.target !== convId)) return;
    const start = resume?.queued ?? 0;
    // Validate the unsent suffix before queueing any of it.
    const limit = engine.sendBigFile ? MAX_DIRECT_FILE_BYTES : MAX_FILE_BYTES;
    const tooBig = files.slice(start).find((file) => file.size > limit);
    if (tooBig) {
      setError(`${tooBig.name}: files can be at most ${formatBytes(limit)}.`);
      return;
    }
    sending.current = true;
    setBusy(true);
    setError(null);
    try {
      for (let index = start; index < files.length; index++) {
        const file = files[index]!;
        // File reads and either engine path can fail. Keep prior successes and let the remainder be retried.
        const r = await (async () => file.size > MAX_FILE_BYTES && engine.sendBigFile
          ? engine.sendBigFile(convId, file, undefined, { onProgress: (sent, total) => setStaging({ name: file.name, sent, total }) })
          : engine.sendFile(convId, { name: file.name, mime: file.type, bytes: new Uint8Array(await file.arrayBuffer()) })
        )().catch(() => ({ ok: false as const, error: 'could not be read or sent.' }));
        setStaging(null);
        if (!r.ok) {
          setError(`${file.name}: ${r.error}`);
          return;
        }
        setResume({ target: convId, queued: index + 1 });
      }
      onSent(convId);
    } finally {
      sending.current = false;
      setBusy(false);
    }
  }

  return (
    <Modal open={files.length > 0} onClose={onClose} title={`Send ${remaining} ${resume ? 'remaining ' : ''}file${remaining === 1 ? '' : 's'} to…`}>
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
              <button type="button" className="drop-send-row" disabled={busy || (resume !== null && resume.target !== t.id)} onClick={() => void sendTo(t.id)}>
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
        {error && resume ? <p className="small">Retry with the same chat to send only the remaining files.</p> : null}
      </div>
    </Modal>
  );
}
