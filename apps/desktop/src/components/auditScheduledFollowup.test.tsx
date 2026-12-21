// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { Composer } from './Composer';
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
function mount(reply: { name: string; preview: string } | null = null) {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const scheduled = vi.fn(async (_text: string, _at: number) => ({ok:true as const}));
  const click = (button: HTMLButtonElement) => act(async () => button.click());
  const fill = (el: HTMLInputElement | HTMLTextAreaElement, value: string) => act(() => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), 'value')!.set!.call(el, value);
    el.dispatchEvent(new Event('input', {bubbles:true}));
  });
  act(() => root.render(<Composer onSend={async () => ({ok:true})} onSendFile={async () => ({ok:true})}
    disabled={false} placeholder="" reply={reply} onCancelReply={() => {}} onSchedule={scheduled} />));
  fill(host.querySelector('textarea')!, 'see you soon');
  return {host, scheduled, click, fill, close: () => { act(() => root.unmount()); host.remove(); }};
}
it('rejects a custom send-later time that has already passed', async () => {
  const a = mount();
  try {
    await a.click(a.host.querySelector('[aria-label="Send later"]')!);
    a.fill(a.host.querySelector('input[type=datetime-local]')!, '2020-01-01T12:00');
    await a.click(Array.from(a.host.querySelectorAll('button')).find(b => b.textContent?.trim() === 'Schedule')!);
    expect(a.scheduled).not.toHaveBeenCalled();
  } finally { a.close(); }
});
it('does not silently schedule an unquoted message while composing a reply', async () => {
  const a = mount({name:'Ada', preview:'original message'});
  try {
    expect(a.host.textContent).toContain('Replying to Ada');
    const button = a.host.querySelector<HTMLButtonElement>('[aria-label="Send later"]');
    if (!button || button.disabled) return;
    await a.click(button);
    a.fill(a.host.querySelector('input[type=datetime-local]')!, '2026-12-22T12:00');
    await a.click(Array.from(a.host.querySelectorAll('button')).find(b => b.textContent?.trim() === 'Schedule')!);
    expect(a.scheduled.mock.calls).not.toEqual([['see you soon', expect.any(Number)]]);
  } finally { a.close(); }
});
