import { useEffect, useState } from 'react';
import { Modal } from './Modal';
import type { ChatEngineApi } from '../lib/engineApi';
import type { ChatState } from '../lib/chatTypes';

type Transfer = { id: string; conversation: string; name: string; outgoing: boolean; state: string };
const labels: Record<string, string> = { sending: 'Sending', receiving: 'Receiving', waiting: 'Waiting for a connection or another device', paused: 'Paused', wifi: 'Waiting for Wi-Fi', failed: 'Failed', expired: 'Expired', cancelled: 'Stopped', complete: 'Complete' };

export function TransfersInbox({ engine, state, close, openChat }: {
  engine: ChatEngineApi; state: ChatState; close: () => void; openChat: (id: string) => void;
}) {
  const [snapshot, setSnapshot] = useState<{ engine: ChatEngineApi; items: Transfer[] | null; failed: boolean } | null>(null);
  const current = snapshot?.engine === engine ? snapshot : null;
  const [error, setError] = useState('');
  const [busy, setBusy] = useState<string | null>(null);
  useEffect(() => {
    if (busy !== null) return;
    let active = true;
    let timer: number | undefined;
    const tick = async () => {
      try {
        const { items } = await engine.chatTool!<{items: Transfer[]}>('transfers', '');
        if (active) setSnapshot({ engine, items, failed: false });
      } catch {
        if (active) setSnapshot((previous) => ({
          engine, items: previous?.engine === engine ? previous.items : null, failed: true,
        }));
      } finally {
        if (active) timer = window.setTimeout(tick, 2500);
      }
    };
    void tick();
    return () => { active = false; window.clearTimeout(timer); };
  }, [engine, busy]);
  const displayed = new Map(current?.items?.map((file) => [file.id, file]));
  const progress = new Map<string, number>();
  for (const [conversation, messages] of Object.entries(state.messages)) {
    for (const message of messages) {
      if (message.type !== 'file' || message.progress === undefined) continue;
      progress.set(message.messageId, message.progress);
      if (!displayed.has(message.messageId)) displayed.set(message.messageId, {
        id: message.messageId, conversation, name: message.file?.name ?? message.text, outgoing: message.own, state: message.own ? 'sending' : 'receiving',
      });
    }
  }
  function act(file: Transfer, retryable: boolean) {
    const action = retryable ? () => engine.retry(file.id) :
      () => engine.chatTool!(file.state === 'paused' ? 'resume' : 'pause', file.id);
    setBusy(file.id);
    setError('');
    void Promise.resolve().then(action).catch(() => setError('Could not update that transfer.')).finally(() => setBusy(null));
  }
  return (
    <Modal open onClose={close} title="Transfers" className="transfers-modal">
      {!current && !displayed.size ? <p role="status" className="muted small">Loading transfers…</p> : null}
      {!displayed.size && current?.items && !current.failed ? <p className="muted small">No file transfers yet.</p> : null}
      {current?.failed ? <p role="alert" className="error-text small">Could not load transfers.</p> : null}
      {error ? <p role="alert" className="error-text small">{error}</p> : null}
      <ul className="host-list">
        {[...displayed.values()].sort((a, b) => Number(a.state === 'complete') - Number(b.state === 'complete')).map((file) => {
          const pct = progress.get(file.id);
          const retryable = file.state === 'failed' || file.state === 'expired' || file.state === 'cancelled';
          return (
            <li key={file.id}>
              <div className="transfer-info">
                <button type="button" className="button ghost small transfer-name" onClick={() => openChat(file.conversation)}>{file.name}</button>
                <p className="muted small">{labels[file.state] ?? file.state}</p>
                {pct !== undefined && (file.state === 'sending' || file.state === 'receiving') ? <div className="transfer-progress">
                  <progress aria-label={`Transfer progress for ${file.name}`} value={pct} max={1} />
                  <span aria-hidden="true">{Math.round(Math.max(0, Math.min(1, pct)) * 100)}%</span>
                </div> : null}
              </div>
              {file.outgoing && file.state !== 'complete' && file.state !== 'wifi' ? (
                <button type="button" className="button secondary small" disabled={busy !== null} onClick={() => act(file, retryable)}>
                  {retryable ? 'Retry' : file.state === 'paused' ? 'Resume' : 'Pause'}
                </button>
              ) : null}
            </li>
          );
        })}
      </ul>
    </Modal>
  );
}
