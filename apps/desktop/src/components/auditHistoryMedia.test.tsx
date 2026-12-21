// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { MessageList } from './MessageList';
import { message } from '../test/fakeEngine';
import type { UiMessage } from '../lib/chatTypes';
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it('rechecks a missing non-preview attachment when retry is pressed', async () => {
  const host = document.createElement('div');
  document.body.appendChild(host);
  const root = createRoot(host);
  const m = message('f1', 'ann', '', false, { type: 'file', file: { name: 'paper.pdf', mime: 'application/pdf', size: 12 } as UiMessage['file'] });
  const loadFile = vi.fn(async () => null);
  try {
    await act(async () => root.render(<MessageList convId="ann" messages={[m]} isGroup={false}
      empty="" onRetry={() => undefined} onReply={() => undefined} loadFile={loadFile} />));
    await act(async () => host.querySelector<HTMLButtonElement>('[aria-label="Save paper.pdf"]')!.click());
    await act(async () => [...host.querySelectorAll('button')].find(x => /^(Check again|Try saving again)$/.test(x.textContent ?? ''))!.click());
    expect(loadFile).toHaveBeenCalledTimes(2);
    expect(host.textContent).toContain('Not on this device yet');
  } finally { act(() => root.unmount()); host.remove(); }
});

it('does not undo a newer scroll during an older history read', async () => {
  const host = document.createElement('div');
  document.body.appendChild(host);
  const root = createRoot(host);
  const callbacks: FrameRequestCallback[] = [];
  vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => callbacks.push(callback));
  let resolve!: () => void;
  const pending = new Promise<void>(r => { resolve = r; });
  const m = message('m1', 'ann', 'hi', false);
  try {
    await act(async () => root.render(<MessageList convId="ann" messages={[m]} earlier={5} onLoadEarlier={() => pending}
      isGroup={false} empty="" onRetry={() => undefined} onReply={() => undefined} loadFile={async () => null} />));
    const s = host.querySelector<HTMLDivElement>('.message-scroll')!;
    Object.defineProperty(s, 'scrollHeight', { value: 800 });
    s.scrollTop = 80;
    act(() => host.querySelector<HTMLButtonElement>('.load-earlier')!.click());
    s.scrollTop = 280;
    s.dispatchEvent(new Event('scroll'));
    await act(async () => resolve());
    act(() => callbacks.splice(0).forEach(fn => fn(0)));
    expect(s.scrollTop).toBe(280);
  } finally { act(() => root.unmount()); host.remove(); vi.unstubAllGlobals(); }
});
