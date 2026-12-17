// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { Composer } from './Composer';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it('Enter that picks a word in an input method does not send the message', async () => {
  const host = document.createElement('div');
  document.body.appendChild(host);
  const root = createRoot(host);
  const onSend = vi.fn(async () => ({ ok: true as const }));
  await act(async () => root.render(
    <Composer onSend={onSend} onSendFile={async () => ({ ok: true as const })} disabled={false} placeholder="" reply={null} onCancelReply={() => undefined} />,
  ));
  const box = host.querySelector('textarea')!;
  await act(async () => {
    const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!;
    setter.call(box, 'にほん');
    box.dispatchEvent(new Event('input', { bubbles: true }));
  });
  await act(async () => { box.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', isComposing: true, bubbles: true })); });
  expect(onSend).not.toHaveBeenCalled();
  await act(async () => { box.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })); });
  expect(onSend).toHaveBeenCalledWith('にほん');
  act(() => root.unmount());
  host.remove();
});
