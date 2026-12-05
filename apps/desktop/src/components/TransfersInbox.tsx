import { useEffect, useState } from 'react';
import { Modal } from './Modal';
import type { ChatEngineApi } from '../lib/engineApi';
import type { ChatState } from '../lib/chatTypes';

type Transfer = { id: string; conversation: string; name: string; outgoing: boolean; state: string };
const labels: Record<string, string> = { sending: 'Sending', waiting: 'Waiting for a connection or another device', paused: 'Paused', wifi: 'Waiting for Wi-Fi', failed: 'Failed', complete: 'Complete' };

export function TransfersInbox({ engine, state, close, openChat }: {
  engine: ChatEngineApi; state: ChatState; close: () => void; openChat: (id: string) => void;
}) {
  const [items, setItems] = useState<Transfer[]>([]);
  const [error, setError] = useState('');
  const [loaded, setLoaded] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  const refresh = async () => setItems((await engine.chatTool!<{items: Transfer[]}>('transfers', '')).items);
  useEffect(() => {
    let active = true;
    const tick = () => void engine.chatTool!<{items: Transfer[]}>('transfers', '').then(({ items }) => {
      if (active) { setItems(items); setLoaded(true); }
    }, () => { if (active) setError('Could not load transfers.'); });
    tick();
    const timer = setInterval(tick, 2500);
    return () => { active = false; clearInterval(timer); };
  }, [engine]);
  const displayed = new Map(items.map((file) => [file.id, file]));
  const progress = new Map<string, number>();
  for (const [conversation, messages] of Object.entries(state.messages)) {
    for (const message of messages) {
      if (message.type !== 'file' || message.progress === undefined) continue;
      progress.set(message.messageId, message.progress);
      if (!displayed.has(message.messageId)) displayed.set(message.messageId, {
        id: message.messageId, conversation, name: message.file?.name ?? message.text, outgoing: message.own, state: 'sending',
      });
    }
  }
  function act(file: Transfer) {
    const action = file.state === 'failed' ? () => engine.retry(file.id) :
      () => engine.chatTool!(file.state === 'paused' ? 'resume' : 'pause', file.id);
    setBusy(file.id);
    setError('');
    void Promise.resolve(action()).then(refresh).catch(() => setError('Could not update that transfer.')).finally(() => setBusy(null));
  }
  return (
    <Modal open onClose={close} title="Transfers">
      {!displayed.size && loaded ? <p className="muted small">No file transfers yet.</p> : null}
      {error ? <p role="alert" className="error-text small">{error}</p> : null}
      <ul className="host-list">
        {[...displayed.values()].sort((a, b) => Number(a.state === 'complete') - Number(b.state === 'complete')).map((file) => {
          const pct = progress.get(file.id);
          return (
            <li key={file.id}>
              <div>
                <button type="button" className="button ghost small" onClick={() => openChat(file.conversation)}>{file.name}</button>
                <p className="muted small">{labels[file.state] ?? file.state}</p>
                {pct !== undefined && file.state === 'sending' ? <progress aria-label="Transfer progress" value={pct} max={1} /> : null}
              </div>
              {file.outgoing && file.state !== 'complete' && file.state !== 'wifi' ? (
                <button type="button" className="button secondary small" disabled={busy !== null} onClick={() => act(file)}>
                  {file.state === 'failed' ? 'Retry' : file.state === 'paused' ? 'Resume' : 'Pause'}
                </button>
              ) : null}
            </li>
          );
        })}
      </ul>
    </Modal>
  );
}
