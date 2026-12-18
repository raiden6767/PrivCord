// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it } from 'vitest';
import { ChatLayout } from './ChatLayout';
import { parseSettings } from '../lib/settings';
import { baseState, contact, fakeEngine } from '../test/fakeEngine';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it('a dismissed "What\'s new" stays away after a search is cleared', async () => {
  localStorage.setItem('duochat.whatsNewSeen', 'an-older-version');
  const engine = fakeEngine(baseState({ contacts: [contact('ann', 'Ann')] }), {
    insight: async (name: string) => (name === 'whats_new' ? { version: 'x', lines: ['Something new'] } : null),
  });
  const host = document.createElement('div');
  document.body.appendChild(host);
  const root = createRoot(host);
  const settle = () => act(async () => { for (let i = 0; i < 3; i++) await new Promise((r) => setTimeout(r, 0)); });
  await act(async () => root.render(
    <ChatLayout state={engine.getState()} engine={engine} settings={{ ...parseSettings(null), panicWipe: false }} updateSettings={() => undefined} fatal={null} />,
  ));
  await settle();
  expect(host.querySelector('.whats-new')).not.toBeNull();
  await act(async () => host.querySelector<HTMLElement>('.whats-new [aria-label="Dismiss"]')!.click());
  const search = host.querySelector<HTMLInputElement>('[aria-label="Search messages"]')!;
  const type = (text: string) => act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(search, text);
    search.dispatchEvent(new Event('input', { bubbles: true }));
  });
  await type('hello');
  await type('');
  await settle();
  expect(host.querySelector('.whats-new')).toBeNull();
  act(() => root.unmount());
  host.remove();
  localStorage.clear();
});
