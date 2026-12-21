import { useEffect, useMemo, useState } from 'react';
import { Modal } from './Modal';
import './palette.css';

export interface PaletteItem {
  id: string;
  label: string;
  /** Small right-hand text: "Chat", "Settings"… */
  kind: string;
  run: () => void;
}

/** Ctrl+K: jump to a chat or an action by typing. Arrow keys move, Enter runs, Esc closes. */
export function CommandPalette({ open, onClose, items }: { open: boolean; onClose: () => void; items: PaletteItem[] }) {
  const [query, setQuery] = useState('');
  const [active, setActive] = useState(0);
  // Each Ctrl+K starts empty, not on the last search.
  useEffect(() => {
    if (!open) return;
    setQuery('');
    setActive(0);
  }, [open]);
  const shown = useMemo(() => {
    const q = query.trim().toLowerCase();
    return (q ? items.filter((i) => i.label.toLowerCase().includes(q) || i.kind.toLowerCase().includes(q)) : items).slice(0, 8);
  }, [items, query]);
  const activeIndex = Math.min(active, Math.max(0, shown.length - 1));
  const choose = (item: PaletteItem | undefined) => {
    if (!item) return;
    onClose();
    item.run();
  };
  return (
    <Modal open={open} onClose={onClose} title="Go to" className="palette">
      <input
        className="palette-input"
        data-autofocus
        role="combobox"
        aria-expanded="true"
        aria-controls="palette-list"
        aria-activedescendant={shown[activeIndex] ? `pal-${shown[activeIndex]!.id}` : undefined}
        aria-label="Go to a chat or setting"
        placeholder="Type a name or a setting"
        value={query}
        autoComplete="off"
        onChange={(e) => { setQuery(e.target.value); setActive(0); }}
        onKeyDown={(e) => {
          if (e.nativeEvent.isComposing) return;
          if (e.key === 'ArrowDown') { e.preventDefault(); setActive(Math.min(activeIndex + 1, Math.max(0, shown.length - 1))); }
          else if (e.key === 'ArrowUp') { e.preventDefault(); setActive(Math.max(activeIndex - 1, 0)); }
          else if (e.key === 'Enter') { e.preventDefault(); choose(shown[activeIndex]); }
        }}
      />
      <ul id="palette-list" role="listbox" className="palette-list" aria-label="Results">
        {shown.length === 0 ? <li className="muted small palette-empty">Nothing matches.</li> : null}
        {shown.map((item, i) => (
          <li
            key={item.id}
            id={`pal-${item.id}`}
            role="option"
            aria-selected={i === activeIndex}
            className={`palette-item ${i === activeIndex ? 'active' : ''}`}
            onMouseMove={() => setActive(i)}
            onMouseDown={(e) => { if (e.button === 0) e.preventDefault(); }}
            onClick={() => choose(item)}
          >
            <span>{item.label}</span>
            <small className="muted">{item.kind}</small>
          </li>
        ))}
      </ul>
    </Modal>
  );
}
