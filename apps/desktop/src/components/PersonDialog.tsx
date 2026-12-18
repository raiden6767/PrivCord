import { useEffect, useRef, useState } from 'react';
import type { ContactView } from '../lib/chatTypes';
import type { ChatEngineApi } from '../lib/engineApi';
import { Modal } from './Modal';
import { Avatar } from './Avatar';
import { CheckIcon, ShieldIcon } from './Icons';

export interface PersonDetailsProps {
  onClose: () => void;
  engine: ChatEngineApi | null;
  person: ContactView | null;
  onManual: (uid: string) => void;
  onRemoved: () => void;
}

/** One friend: name, "check it's really them", and the rarely used extras. Shown in a dialog or in the side panel. */
export function PersonDialog({ open, ...rest }: PersonDetailsProps & { open: boolean }) {
  if (!rest.person || !rest.engine) return null;
  return (
    <Modal open={open} onClose={rest.onClose} title={rest.person.name}>
      <PersonDetails {...rest} />
    </Modal>
  );
}

export function PersonDetails({ onClose, engine, person, onManual, onRemoved }: PersonDetailsProps) {
  const [safety, setSafety] = useState('');
  const [name, setName] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [confirmRemove, setConfirmRemove] = useState(false);
  const [resetting, setResetting] = useState(false);
  const [repairNote, setRepairNote] = useState<string | null>(null);
  const uid = person?.uid;
  // The panel is reused for the next friend; a late reset result must not land on them.
  const shownUid = useRef(uid);
  shownUid.current = uid;

  useEffect(() => {
    if (!engine || !uid) return;
    setError(null);
    setConfirmRemove(false);
    setResetting(false);
    setRepairNote(null);
    setSafety('');
    let live = true;
    void engine.safetyNumberFor(uid).then((n) => live && setSafety(n));
    return () => {
      live = false;
    };
  }, [engine, uid]);

  useEffect(() => {
    if (!resetting) return;
    const timer = window.setTimeout(() => setResetting(false), 15_000);
    return () => window.clearTimeout(timer);
  }, [resetting]);

  useEffect(() => setName(person?.name ?? ''), [person?.name]);

  if (!person || !engine) return null;

  return (
    <>
      <div className="profile-row">
        <Avatar name={person.name} size={52} online={person.conn === 'connected'} />
        <div>
          <strong>{person.name}</strong>
          <p className="muted small">{person.status}</p>
          {person.trust === 'introduced' ? (
            <p className="muted small">
              Introduced by {person.introducedByName ?? 'a friend'}
              {person.direct ? '' : ' · group only'}
            </p>
          ) : null}
          {!person.direct ? (
            <p className="muted small">
              You can talk in your shared groups, but not directly: one of you stays group-only. To message each
              other directly, ask to chat or add each other with an invite (Add a friend).
            </p>
          ) : null}
          {!person.direct && person.trust === 'introduced' ? (
            person.chatRequested ? (
              <p className="muted small">Request sent. {person.name} has a week to answer.</p>
            ) : (
              <button
                type="button"
                className="button secondary small"
                onClick={() => void engine.requestChat(person.uid).catch((e) => setError(e instanceof Error ? e.message : 'Could not send the request.'))}
              >
                Request to chat
              </button>
            )
          ) : null}
        </div>
      </div>
      <div className="field-row">
        <input value={name} maxLength={40} aria-label="Name" onChange={(event) => setName(event.target.value)} />
        <button
          type="button"
          className="button secondary small"
          disabled={!name.trim() || name.trim() === person.name}
          onClick={() => engine.setNickname(person.uid, name)}
        >
          Rename
        </button>
      </div>

      <section className="verify-panel">
        <ShieldIcon size={20} />
        <h3>{person.checked ? 'You checked these numbers' : "Check it's really them"}</h3>
        <p className="muted small">
          {person.trust === 'introduced'
            ? `${person.introducedByName ?? 'A friend'} introduced you, so this is only as safe as they are. `
            : ''}
          Read these numbers to {person.name} on a call or in person. If they match theirs, nobody is in the middle.
        </p>
        <code className="safety-number selectable">{safety}</code>
        {person.checked ? (
          <span className="muted small">
            <CheckIcon size={14} /> Verified
          </span>
        ) : (
          <button type="button" className="button primary small" onClick={() => engine.setChecked(person.uid)}>
            <CheckIcon size={15} />
            Numbers match
          </button>
        )}
      </section>

      <div className="button-row">
        <button
          type="button"
          className="button secondary small"
          onClick={() => {
            onClose();
            onManual(person.uid);
          }}
        >
          Connect without internet
        </button>
      </div>
      <section className="verify-panel">
        <h3>Connection</h3>
        <p className="muted small">
          If messages stay on “delivered” or {person.name} shows as offline while the app is open, start the connection over.
          Your chat and friendship stay. Both devices need PrivCord open.
        </p>
        <button
          type="button"
          className="button secondary small"
          disabled={resetting}
          onClick={() => {
            setResetting(true);
            setRepairNote('Resetting…');
            const target = person.uid;
            void engine.repairContact(target).then(
              () =>
                shownUid.current === target &&
                setRepairNote('Reset. It can take up to a minute to connect; no need to tap again.'),
              (caught) => shownUid.current === target && setRepairNote(String(caught?.message ?? caught)),
            );
          }}
        >
          {resetting ? 'Resetting…' : 'Reset the connection'}
        </button>
        {repairNote ? <p className="muted small" role="status">{repairNote}</p> : null}
      </section>
      {error ? (
        <p className="status-text error" role="alert">
          {error}
        </p>
      ) : null}

      <div className="danger-zone">
        {confirmRemove ? (
          <div className="button-row">
            <button
              type="button"
              className="button danger"
              onClick={() => {
                try {
                  engine.removeContact(person.uid);
                  onClose();
                  onRemoved();
                } catch (caught) {
                  setError(caught instanceof Error ? caught.message : String(caught));
                  setConfirmRemove(false);
                }
              }}
            >
              Yes, remove friend
            </button>
            <button type="button" className="button ghost" onClick={() => setConfirmRemove(false)}>
              Keep
            </button>
          </div>
        ) : (
          <button type="button" className="button danger ghost" onClick={() => setConfirmRemove(true)}>
            Remove friend
          </button>
        )}
      </div>
    </>
  );
}
