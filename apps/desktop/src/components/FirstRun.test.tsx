// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { FirstRun } from './FirstRun';
import { parseSettings } from '../lib/settings';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
});

function mount(onLinkDevice?: () => void) {
  const host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  act(() => root!.render(<FirstRun settings={parseSettings(null)} updateSettings={vi.fn()} onIdentityReady={vi.fn()} onLinkDevice={onLinkDevice} />));
  return host;
}
const click = (el: Element | null | undefined) => act(() => (el as HTMLElement).click());
const byText = (host: HTMLElement, tag: string, text: string) =>
  [...host.querySelectorAll(tag)].find((e) => e.textContent?.includes(text));

describe('first run', () => {
  it('opens on a welcome with a rail and a way to restore', () => {
    const host = mount();
    expect(host.querySelector('h1')?.textContent).toBeTruthy();
    expect(host.querySelector('[aria-current="step"]')).not.toBeNull();
    expect(byText(host, 'button', 'twelve words')).toBeTruthy();
  });

  it('offers linking a device only when the engine can', () => {
    expect(byText(mount(), 'button', 'my phone')).toBeFalsy();
    act(() => root?.unmount());
    document.body.replaceChildren();
    expect(byText(mount(() => undefined), 'button', 'my phone')).toBeTruthy();
  });
});
