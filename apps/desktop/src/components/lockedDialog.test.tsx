// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { LockScreen } from './LockScreen';
import { Modal } from './Modal';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

vi.mock('../lib/appLock', () => ({ unlock: () => new Promise<boolean>(() => undefined) }));

it('a dialog that opens while the app is locked takes no keys under the lock screen', async () => {
  const host = document.createElement('div');
  document.body.appendChild(host);
  const root = createRoot(host);
  const onClose = vi.fn();
  const render = (request: boolean) => root.render(
    <>
      <main>chats</main>
      <LockScreen onUnlocked={() => undefined} />
      {/* A friend request arriving after the lock went on. */}
      <Modal open={request} onClose={onClose} title="Ann used your invite"><button type="button">Add Ann</button></Modal>
    </>,
  );
  await act(async () => render(false));
  await act(async () => render(true));
  await act(async () => { await new Promise((r) => setTimeout(r, 0)); });
  const dialog = document.querySelector<HTMLElement>('.modal')!;
  expect(dialog.closest('.modal-backdrop')!.parentElement === document.body).toBe(true);
  expect((dialog.closest('.modal-backdrop') as HTMLElement).inert).toBe(true);
  await act(async () => { document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' })); });
  expect(onClose).not.toHaveBeenCalled();
  act(() => root.unmount());
  document.body.replaceChildren();
});
