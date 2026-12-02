import { useEffect, useId, useMemo, useRef, useState } from 'react';
import { Head, Next } from './Pages.jsx';
import log from './changelog.json';

const FILTERS = [['all', 'All'], ['android', 'Android'], ['windows', 'Windows'], ['linux', 'Linux'], ['server', 'Server'], ['security', 'Security'], ['site', 'Website'], ['fix', 'Fixes']];
const LABEL = { android: 'Android', windows: 'Windows', linux: 'Linux', server: 'Server', security: 'Security', site: 'Website', fix: 'Fix' };
const DAYS_PAGE = 24;

// Every moment is stored in UTC and shown in the visitor's own time zone, so a "day" is the visitor's day.
const pad = (n) => String(n).padStart(2, '0');
const day = (iso) => { const d = new Date(iso); return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`; };
const at = (k) => { const [y, m, d] = k.split('-').map(Number); return new Date(y, m - 1, d, 12); };
const tile = (k) => at(k).toLocaleDateString('en-GB', { day: 'numeric', month: 'short', year: 'numeric' });
const month = (k) => at(k).toLocaleDateString('en-GB', { month: 'long', year: 'numeric' });
const clock = (iso) => new Date(iso).toLocaleTimeString('en-GB', { hour: '2-digit', minute: '2-digit' });
const zone = (iso) => new Intl.DateTimeFormat('en-US', { timeZoneName: 'short' }).formatToParts(new Date(iso)).find((p) => p.type === 'timeZoneName')?.value ?? '';
function Tags({ e }) {
  return e.areas.length ? <span className="cl-tags">{e.areas.map((t) => <span key={t} className={`cl-tag t-${t}`}>{LABEL[t]}</span>)}</span> : null;
}

/** One day. A button opens it; the body slides open (and the steps rise in one by one) unless the visitor asked for less motion. */
function DayTile({ d, items, last, plain, onOpenNote }) {
  const [open, setOpen] = useState(false);
  const id = useId();
  const head = items.find((entry) => !entry.maintenance) ?? items[0];
  const more = items.length - 1;
  const changeCount = items.reduce((total, entry) => total + (entry.count ?? 1), 0);
  const changeLabel = changeCount === 1 ? '1 change' : `${changeCount} changes`;
  return (
    <div className="cl-tile" data-open={open ? '' : undefined}>
      <button type="button" className="cl-open" aria-expanded={open} aria-controls={id} onClick={() => setOpen(!open)}>
        <time dateTime={d} className="cl-tdate">{tile(d)}{!open && <span className="cl-time">{clock(items[0].date)}</span>}{d === last && plain ? <span className="cl-new">Latest</span> : null}</time>
        {!open && <span className="cl-head">{head.title}</span>}
        <span className="cl-meta">{!open && <Tags e={head} />}<span>{!open && more > 0 ? `+${more} more · ` : ''}{changeLabel}</span></span>
      </button>
      <div className="cl-reveal" id={id} role="region" aria-label={`Everything on ${tile(d)}`} inert={open ? undefined : ''} aria-hidden={!open}>
        <div className="cl-clip">
          <div className="cl-body" tabIndex={open ? 0 : -1}>
            <ul>
              {items.map((e, i) => (
                <li key={e.id} style={{ '--i': Math.min(i, 8) }}>
                  <p className="cl-at"><time dateTime={e.date}>{clock(e.date)} {zone(e.date)}</time></p>
                  <button type="button" className="cl-note" aria-haspopup="dialog" onClick={() => onOpenNote(e)}>{e.title}</button>
                  <Tags e={e} />
                </li>
              ))}
            </ul>
          </div>
        </div>
      </div>
    </div>
  );
}

function UpdateDialog({ note, onClose }) {
  const dialog = useRef(null);
  const heading = useId();

  useEffect(() => {
    if (note && !dialog.current.open) dialog.current.showModal();
  }, [note]);

  return (
    <dialog
      ref={dialog}
      className="arch-card cl-dialog"
      aria-labelledby={heading}
      onClose={onClose}
      onClick={(event) => {
        if (event.target !== event.currentTarget) return;
        const { left, right, top, bottom } = event.currentTarget.getBoundingClientRect();
        if (event.clientX < left || event.clientX > right || event.clientY < top || event.clientY > bottom) {
          event.currentTarget.close();
        }
      }}
    >
      {note && (
        <>
          <button type="button" className="close round" aria-label="Close" autoFocus onClick={() => dialog.current.close()}>×</button>
          <p className="eyebrow"><time dateTime={note.date}>{tile(day(note.date))}</time></p>
          <h2 id={heading}>{note.title}</h2>
          <Tags e={note} />
          <div className="cl-explanation">
            <h3>What changed</h3>
            <p>{note.changed}</p>
            <h3>Why it changed</h3>
            <p>{note.why}</p>
          </div>
          <button type="button" className="btn-close" onClick={() => dialog.current.close()}>Close</button>
        </>
      )}
    </dialog>
  );
}

export function ChangelogPage({ Go }) {
  const [note, setNote] = useState(null);
  const [filter, setFilter] = useState('all');
  const [from, setFrom] = useState('');
  const [to, setTo] = useState('');
  const [shown, setShown] = useState(DAYS_PAGE);

  const all = log.entries;
  const first = all.length ? day(all[all.length - 1].date) : '';
  const last = all.length ? day(all[0].date) : '';
  const reset = (fn) => (v) => { fn(v); setShown(DAYS_PAGE); };

  const days = useMemo(() => {
    const out = [];
    for (const e of all) {
      if (filter !== 'all' && !e.areas.includes(filter)) continue;
      const d = day(e.date);
      if ((from && d < from) || (to && d > to)) continue;
      if (!out.length || out[out.length - 1].d !== d) out.push({ d, items: [], maintenance: 0 });
      const group = out[out.length - 1];
      if (e.maintenance) {
        group.maintenance += 1;
        if (!group.maintenanceDate) group.maintenanceDate = e.date;
      } else group.items.push(e);
    }
    for (const group of out) {
      if (!group.maintenance) continue;
      group.items.push({
        id: `maintenance-${group.d}`,
        title: 'Other project updates',
        date: group.maintenanceDate,
        areas: [],
        count: group.maintenance,
        maintenance: true,
        changed: `${group.maintenance} smaller ${group.maintenance === 1 ? 'change was' : 'changes were'} made to the project that day. These can include upkeep, checks, and documentation.`,
        why: 'This work helps keep PrivCord maintained between the changes you see in the app.',
      });
    }
    return out;
  }, [all, filter, from, to]);

  const count = days.reduce((total, group) => total + group.items.reduce((sum, entry) => sum + (entry.count ?? 1), 0), 0);
  const visible = days.slice(0, shown);
  const months = [];
  for (const x of visible) {
    const m = month(x.d);
    if (!months.length || months[months.length - 1].m !== m) months.push({ m, days: [] });
    months[months.length - 1].days.push(x);
  }

  return (
    <>
      <Head eyebrow="Changelog" title="What changed, and when" />
      <section className="page-sec">
        <div className="wrap">
          <div className="cl-bar">
            <div className="cl-filters" role="group" aria-label="Show changes for">
              {FILTERS.map(([id, t]) => <button key={id} type="button" className="chip" aria-pressed={filter === id} onClick={() => reset(setFilter)(id)}>{t}</button>)}
            </div>
            <div className="cl-dates">
              <label>From <input type="date" value={from} min={first} max={to || last} onChange={(e) => reset(setFrom)(e.target.value)} /></label>
              <label>To <input type="date" value={to} min={from || first} max={last} onChange={(e) => reset(setTo)(e.target.value)} /></label>
              {from || to ? <button type="button" className="chip" onClick={() => { setFrom(''); setTo(''); setShown(DAYS_PAGE); }}>Clear dates</button> : null}
            </div>
          </div>
          <p className="fine cl-count" role="status">{count} {count === 1 ? 'change' : 'changes'} on {days.length} {days.length === 1 ? 'day' : 'days'}{last ? <> · latest {tile(last)}</> : null}</p>
          <p className="fine cl-tz">Times are shown in your time zone.</p>

          {months.length === 0 ? <p className="fine">Nothing matches. Try another filter or clear the dates.</p> : months.map(({ m, days: list }) => (
            <section key={m} className="cl-month" aria-label={m}>
              <h2 className="cl-mhead">{m}</h2>
              <div className="cl-grid">
                {list.map(({ d, items }) => <DayTile key={d} d={d} items={items} last={last} plain={filter === 'all' && !from && !to} onOpenNote={setNote} />)}
              </div>
            </section>
          ))}
          {days.length > shown ? <p className="more-row"><button type="button" className="chip" onClick={() => setShown(shown + DAYS_PAGE)}>Show older days ({days.length - shown} more)</button></p> : null}
        </div>
      </section>
      <UpdateDialog note={note} onClose={() => setNote(null)} />
      <Next Go={Go} items={[['download', 'Get the latest build'], ['features', 'Every feature'], ['architecture', 'How it is built']]} />
    </>
  );
}
