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
  onClose,
  onManual,
  onRemoved,
  onGroupDetails,
}: {
  engine: ChatEngineApi | null;
  person: ContactView | null;
  group: GroupView | null;
  onClose: () => void;
  onManual: (uid: string) => void;
  onRemoved: () => void;
  onGroupDetails: () => void;
}) {
  const name = person?.name ?? group?.name ?? '';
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
              {group.members.map((m) => (
                <li key={m.uid}>
                  <Avatar name={m.name} size={32} online={m.conn === 'connected'} />
                  <span>{m.isMe ? `${m.name} (you)` : m.name}</span>
                  {m.role === 'admin' ? <small className="muted">Admin</small> : null}
                </li>
              ))}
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
