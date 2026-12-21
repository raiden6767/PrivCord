// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it } from 'vitest';
import { parseSettings } from '../lib/settings';
import { ThemeBrowser } from './ThemeBrowser';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it('keeps keyboard focus on an enabled paging control in both directions', () => {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  try {
    act(() => root.render(<ThemeBrowser settings={parseSettings(null)} onSelect={() => {}} />));
    act(() => host.querySelector<HTMLButtonElement>('.palette-trigger')!.click());
    const [previous, next] = [...host.querySelectorAll<HTMLButtonElement>('.palette-pages button')];
    if (!previous || !next) throw new Error("Paging controls missing");
    let steps = 0;
    while (!next.disabled && steps++ < 20) {
      next.focus();
      act(() => next.click());
    }
    expect(next.disabled).toBe(true);
    expect.soft(document.activeElement).toBe(previous);
    steps = 0;
    while (!previous.disabled && steps++ < 20) {
      previous.focus();
      act(() => previous.click());
    }
    expect(previous.disabled).toBe(true);
    expect(document.activeElement).toBe(next);
  } finally {
    act(() => root.unmount());
    host.remove();
  }
});
