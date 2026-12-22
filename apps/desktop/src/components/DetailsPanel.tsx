import { useEffect, useRef, useState } from 'react';
import type { ContactView, GroupView } from '../lib/chatTypes';
import type { ChatEngineApi } from '../lib/engineApi';
import { Avatar } from './Avatar';
import { PersonDetails } from './PersonDialog';
import { XIcon } from './Icons';
import './detailsPanel.css';

/** The right-hand panel of a chat: who this is, whether you checked them, how you are connected, and the rarely used extras. */
export function DetailsPanel({
  engine,
  person,
  group,
  contacts = [],
  onClose,
  onManual,
  onRemoved,
  onGroupDetails,
}: {
  engine: ChatEngineApi | null;
  person: ContactView | null;
  group: GroupView | null;
  /** To tell who can be asked to chat. */
  contacts?: ContactView[];
  onClose: () => void;
  onManual: (uid: string) => void;
  onRemoved: () => void;
  onGroupDetails: () => void;
}) {
  const name = person?.name ?? group?.name ?? '';
  const [requests, setRequests] = useState<Record<string, { pending?: boolean; sent?: boolean; error?: string }>>({});
  const generation = useRef(0);
  useEffect(() => {
    generation.current += 1;
    setRequests({});
    return () => { generation.current += 1; };
  }, [engine]);
  useEffect(() => {
    setRequests((old) => {
      const acknowledged = contacts.filter((contact) => contact.chatRequested && old[contact.uid]?.sent);
      if (acknowledged.length === 0) return old;
      const next = { ...old };
      for (const contact of acknowledged) delete next[contact.uid];
      return next;
    });
  }, [contacts, requests]);
  async function requestChat(uid: string) {
    if (!engine || requests[uid]?.pending || requests[uid]?.sent) return;
    const started = generation.current;
    setRequests((old) => ({ ...old, [uid]: { pending: true } }));
    try {
      await engine.requestChat(uid);
      if (started === generation.current) setRequests((old) => ({ ...old, [uid]: { sent: true } }));
    } catch (error) {
      if (started === generation.current) setRequests((old) => ({ ...old, [uid]: { error: error instanceof Error ? error.message : 'Could not request a chat.' } }));
    }
  }
  return (
    <aside className="details-panel" aria-label={`Details of ${name}`}>
      <header className="details-head">
        <h2>Details</h2>
        <button type="button" className="icon-button subtle" aria-label="Close details" onClick={onClose}>
          <XIcon size={18} />
        </button>
      </header>
      <div className="details-body">
        <div className="details-hero">
          <Avatar name={name} size={72} group={!person} online={person?.conn === 'connected'} />
          <strong>{name}</strong>
        </div>
        {person?.stage ? (
          <section className="stage" aria-label="Connection" data-testid="stage">
            <ol className="stage-bar" aria-hidden="true">
              {[1, 2, 3].map((n) => <li key={n} className={person.stage!.step >= n ? 'on' : ''} />)}
            </ol>
            <strong role="status">{person.stage.label}</strong>
            <p className="muted small">{person.stage.hint}</p>
          </section>
        ) : null}
        {person ? (
          <PersonDetails engine={engine} person={person} onClose={onClose} onManual={onManual} onRemoved={onRemoved} />
        ) : group ? (
          <>
            <p className="muted small">{group.members.length} members · {group.connected} connected</p>
            <ul className="details-members">
              {group.members.map((m) => {
                const sub = [
                  m.role === 'admin' ? 'Admin' : null,
                  m.addedByName ? `Added by ${m.addedByName}` : null,
                  m.isMe ? null : m.conn === 'connected' ? 'Connected' : m.conn === 'connecting' ? 'Connecting…' : 'Not connected',
                ].filter(Boolean).join(' · ');
                const asked = contacts.find((c) => c.uid === m.uid);
                const request = requests[m.uid];
                const sent = asked?.chatRequested || request?.sent;
                return (
                  <li key={m.uid}>
                    <Avatar name={m.name} size={42} online={m.conn === 'connected'} />
                    <div className="details-member">
                      <strong>{m.isMe ? 'You' : m.name}</strong>
                      {sub ? <span className="muted small">{sub}</span> : null}
                      {!m.isMe && !m.canMessage ? <span className="muted small">{sent ? 'Request sent. They have a week to answer.' : 'Group only: no direct chat unless they accept a request or you swap invites'}</span> : null}
                      {!m.isMe && !m.canMessage && asked && asked.trust === 'introduced' && !sent && engine ? (
                        <button type="button" className="button secondary small" disabled={request?.pending} onClick={() => void requestChat(m.uid)}>
                          {request?.pending ? 'Sending request…' : 'Request to chat'}
                        </button>
                      ) : null}
                      {request?.error && !sent ? <span className="status-text error" role="alert">{request.error}</span> : null}
                    </div>
                  </li>
                );
              })}
            </ul>
            <button type="button" className="button secondary small" onClick={onGroupDetails}>
              Manage group
            </button>
          </>
        ) : null}
      </div>
    </aside>
  );
}
