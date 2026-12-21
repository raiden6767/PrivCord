// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { QuickSend } from './QuickSend';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const sendMessage = vi.hoisted(() => vi.fn());
vi.mock('../lib/appLock', () => ({ isLockEnabled: () => false }));
vi.mock('../lib/engineBridge', () => ({
  tauriEngineBridge: async () => ({}),
  HostedEngine: class {
    call() { return Promise.resolve(null); }
    sendRecipients() { return Promise.resolve([{ id: 'ann', name: 'Ann', group: false }, { id: 'ben', name: 'Ben', group: false }]); }
    sendMessage = sendMessage;
  },
}));

it('keeps a pending quick send attached to its recipient and permits changes after failure', async () => {
  const host = document.createElement('div');
  document.body.appendChild(host);
  const root = createRoot(host);
  let fail!: (error: Error) => void;
  sendMessage.mockReturnValueOnce(new Promise((_resolve, reject) => { fail = reject; }));
  const select = (name: string) => Array.from(host.querySelectorAll<HTMLButtonElement>('.quick-row')).find((row) => row.textContent?.includes(name))!;
  const key = (input: HTMLInputElement, isComposing = false) => {
    input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, isComposing }));
  };
  try {
    await act(async () => root.render(<QuickSend />));
    act(() => key(host.querySelector('input')!, true));
    expect.soft(host.querySelector('.quick-row')).not.toBeNull();
    if (select('Ann')) act(() => select('Ann').click());
    const input = host.querySelector<HTMLInputElement>('[aria-label=Message]')!;
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, 'hello');
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    act(() => { key(input); key(input); });
    const change = host.querySelector<HTMLButtonElement>('.quick-chip')!;
    expect.soft(change.disabled).toBe(true);
    expect.soft(sendMessage).toHaveBeenCalledExactlyOnceWith('ann', 'hello');
    await act(async () => fail(new Error('offline')));
    expect(change.disabled).toBe(false);
    expect(input.value).toBe('hello');
    expect(host.querySelector('[role=status]')?.textContent).toContain('Could not send');
  } finally {
    act(() => root.unmount());
    host.remove();
  }
});
