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
