import { useLayoutEffect, useRef, useState } from 'react';
import type { AppSettings } from '../lib/settings';
import { classicTheme, THEMES, type ThemeDef } from '../lib/themes';
import { CheckIcon, ChevronDownIcon } from './Icons';

function Sample({ theme }: { theme: ThemeDef }) {
  return (
    <span aria-hidden="true" className="palette-sample" style={{ background: theme.bg }}>
      <span style={{ background: theme.text }} />
      <span style={{ background: theme.accent }} />
    </span>
  );
}

const PAGE_SIZE = 6;

export function ThemeBrowser({ settings, onSelect }: { settings: AppSettings; onSelect: (id: string) => void }) {
  const trigger = useRef<HTMLButtonElement>(null);
  const previous = useRef<HTMLButtonElement>(null);
  const next = useRef<HTMLButtonElement>(null);
  const focusAfterPaging = useRef<'previous' | 'next' | null>(null);
  const [page, setPage] = useState<number | null>(null);
  const dark = settings.theme === 'dark' || (settings.theme === 'system' && window.matchMedia?.('(prefers-color-scheme: dark)').matches);
  const classic = classicTheme(!!dark, settings.accent);
  const options = [classic, ...THEMES];
  const selected = Math.max(0, options.findIndex(theme => theme.id === settings.palette));
  const active = options[selected] ?? classic;
  const total = Math.ceil(options.length / PAGE_SIZE);
  useLayoutEffect(() => {
    const target = focusAfterPaging.current;
    focusAfterPaging.current = null;
    if (target) (target === 'previous' ? previous : next).current?.focus();
  }, [page]);
  const close = () => {
    setPage(null);
    trigger.current?.focus();
  };

  return (
    <div className="palette-browser" onKeyDown={event => {
      if (event.key === 'Escape' && page !== null) {
        event.preventDefault();
        event.stopPropagation();
        close();
      }
    }}>
      <button type="button" ref={trigger} className="palette-trigger" aria-expanded={page !== null}
        onClick={() => setPage(page === null ? Math.floor(selected / PAGE_SIZE) : null)}>
        <Sample theme={active} />
        <span><strong>Color theme</strong><small>{active.name} · {options.length} choices</small></span>
        <ChevronDownIcon />
      </button>
      {page !== null && (
        <>
          <div className="palette-pages">
            <button type="button" ref={previous} disabled={!page} onClick={(event) => {
              if (page === 1 && document.activeElement === event.currentTarget) focusAfterPaging.current = 'next';
              setPage(page - 1);
            }}>Previous</button>
            <span aria-live="polite">Page {page + 1} of {total}</span>
            <button type="button" ref={next} disabled={page + 1 === total} onClick={(event) => {
              if (page + 2 === total && document.activeElement === event.currentTarget) focusAfterPaging.current = 'previous';
              setPage(page + 1);
            }}>Next</button>
          </div>
          <div key={page} className="palette-grid" role="group" aria-label="Choose a color theme">
            {options.slice(page * PAGE_SIZE, (page + 1) * PAGE_SIZE).map(theme => (
              <button type="button" key={theme.id} aria-pressed={theme.id === active.id}
                onClick={() => { onSelect(theme.id); close(); }}>
                <Sample theme={theme} />
                <span>{theme.name}</span>
                {theme.id === active.id && <CheckIcon size={16} />}
              </button>
            ))}
          </div>
        </>
      )}
    </div>
  );
}
