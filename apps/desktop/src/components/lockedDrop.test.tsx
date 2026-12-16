// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it } from 'vitest';
import { ChatLayout } from './ChatLayout';
import { parseSettings } from '../lib/settings';
import { baseState, contact, fakeEngine } from '../test/fakeEngine';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function dropFile() {
  const event = new Event('drop', { bubbles: true, cancelable: true });
  const file = new File(['x'], 'secret.txt');
  Object.defineProperty(event, 'dataTransfer', { value: { types: ['Files'], files: [file] } });
  window.dispatchEvent(event);
}

it('a file dropped on the locked app opens no hidden "send to" dialog', async () => {
  const engine = fakeEngine(baseState({ contacts: [contact('ann', 'Ann')] }));
  const host = document.createElement('div');
  document.body.appendChild(host);
  const root = createRoot(host);
  const render = (locked: boolean) => root.render(
    <ChatLayout state={engine.getState()} engine={engine} settings={{ ...parseSettings(null), panicWipe: false }} updateSettings={() => undefined} fatal={null} locked={locked} />,
  );
  await act(async () => render(true));
  await act(async () => dropFile());
  expect(document.body.textContent).not.toContain('Send 1 file to');
  // Unlocked, the same drop asks who should get it.
  await act(async () => render(false));
  await act(async () => dropFile());
  expect(document.body.textContent).toContain('Send 1 file to');
  act(() => root.unmount());
  document.body.replaceChildren();
});
