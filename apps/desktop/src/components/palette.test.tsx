// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it } from 'vitest';
import { ChatLayout } from './ChatLayout';
import { parseSettings } from '../lib/settings';
import { baseState, contact, fakeEngine } from '../test/fakeEngine';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const ctrlK = () => act(async () => { window.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', ctrlKey: true })); });
const labels = () => Array.from(document.querySelectorAll('.palette-item span')).map((s) => s.textContent);

it('Ctrl+K offers only chats the list has, and opens empty each time', async () => {
  const engine = fakeEngine(baseState({ contacts: [contact('ann', 'Ann'), contact('bob', 'Bob', { direct: false })] }));
  const host = document.createElement('div');
  document.body.appendChild(host);
  const root = createRoot(host);
  await act(async () => root.render(
    <ChatLayout state={engine.getState()} engine={engine} settings={{ ...parseSettings(null), panicWipe: false }} updateSettings={() => undefined} fatal={null} />,
  ));
  await ctrlK();
  expect(labels()).toContain('Ann');
  // Bob is group-only: there is no direct chat with them to open.
  expect(labels()).not.toContain('Bob');
  const input = document.querySelector<HTMLInputElement>('.palette-input')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, 'ann');
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
  await ctrlK();
  await ctrlK();
  expect(document.querySelector<HTMLInputElement>('.palette-input')!.value).toBe('');
  act(() => root.unmount());
  document.body.replaceChildren();
});

it('does not count archived-only unread chats in the main unread filter', async () => {
  const {NO_PREFS} = await import('../lib/chatTypes');
  const e = fakeEngine(baseState({contacts:[contact('ann','Ann',{unread:1}),contact('ben','Ben')], prefs:{...NO_PREFS,archived:['ann']}}));
  const host = document.createElement('div');
  document.body.appendChild(host);
  const root = createRoot(host);
  try {
    await act(async() => root.render(<ChatLayout state={e.getState()} engine={e} settings={parseSettings(null)} updateSettings={()=>undefined} fatal={null} />));
    const unread = Array.from(host.querySelectorAll('button')).find(b=>/^Unread/.test(b.textContent??''))!;
    await act(async() => unread.click());
    expect(host.querySelector('.chat-list-none')?.textContent).toContain('caught up');
  } finally { act(()=>root.unmount()); host.remove(); }
});
