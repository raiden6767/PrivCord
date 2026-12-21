import { useRef, useState } from 'react';
import type { InviteRequest } from '../lib/chatTypes';
import type { ChatEngineApi } from '../lib/engineApi';
import { Modal } from './Modal';
import { CheckIcon, ShieldIcon } from './Icons';

/** Somebody typed our six words and answered: we confirm who it is before adding them. */
export function RequestDialog({
  requests,
  engine,
  onAdded,
}: {
  requests: InviteRequest[];
  engine: ChatEngineApi | null;
  onAdded: (uid: string) => void;
}) {
  // Kept with the request it is about, so a failed add never shows on the next person's request.
  const [failed, setFailed] = useState<{ uid: string; message: string } | null>(null);
  const inFlight = useRef(new Set<string>());
  const [, renderPending] = useState(0);
  const request = requests[0];
  if (!request || !engine) return null;
  const error = failed?.uid === request.uid ? failed.message : null;
  const pending = inFlight.current.has(request.uid);
  const dismiss = () => {
    if (!inFlight.current.has(request.uid)) engine.dismissRequest(request.uid);
  };
  const accept = async () => {
    const { uid } = request;
    if (inFlight.current.has(uid)) return;
    inFlight.current.add(uid);
    renderPending((n) => n + 1);
    setFailed(null);
    try {
      const added = await engine.acceptRequest(uid);
      onAdded(added);
    } catch (caught) {
      setFailed({ uid, message: caught instanceof Error ? caught.message : 'Could not add them.' });
    } finally {
      inFlight.current.delete(uid);
      renderPending((n) => n + 1);
    }
  };

  return (
    <Modal open dismissible={!pending} onClose={dismiss} title={request.inGroup ? `${request.name} asked to chat` : `${request.name} used your invite`}>
      <div className="verify-panel">
        <ShieldIcon size={22} />
        <h3>Add {request.name}?</h3>
        <p className="muted">
          {request.inGroup ? `You know ${request.name} from a group. Accepting makes you friends, so you can message each other directly. ` : ''}
          Only add them if you expected this. To be sure it is really them, read these numbers to {request.name} on a
          call or in person; they should see the same ones.
        </p>
        <code className="safety-number selectable">{request.safetyNumber}</code>
        {error ? (
          <p className="status-text error" role="alert">
            {error}
          </p>
        ) : null}
        <div className="button-row">
          <button
            type="button"
            className="button primary"
            disabled={pending}
            onClick={() => void accept()}
          >
            <CheckIcon size={16} />
            {pending ? 'Adding…' : `Add ${request.name}`}
          </button>
          <button type="button" className="button ghost" disabled={pending} onClick={dismiss}>
            Not them
          </button>
        </div>
      </div>
    </Modal>
  );
}
