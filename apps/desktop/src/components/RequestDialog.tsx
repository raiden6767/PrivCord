import { useState } from 'react';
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
  const request = requests[0];
  if (!request || !engine) return null;
  const error = failed?.uid === request.uid ? failed.message : null;

  return (
    <Modal open onClose={() => engine.dismissRequest(request.uid)} title={request.inGroup ? `${request.name} asked to chat` : `${request.name} used your invite`}>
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
            onClick={() => {
              const { uid } = request;
              void engine
                .acceptRequest(uid)
                .then((added) => onAdded(added))
                .catch((caught) =>
                  setFailed({ uid, message: caught instanceof Error ? caught.message : 'Could not add them.' }),
                );
            }}
          >
            <CheckIcon size={16} />
            Add {request.name}
          </button>
          <button type="button" className="button ghost" onClick={() => engine.dismissRequest(request.uid)}>
            Not them
          </button>
        </div>
      </div>
    </Modal>
  );
}
