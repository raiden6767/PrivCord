// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { ChatLayout } from './ChatLayout';
import { parseSettings } from '../lib/settings';
import { baseState, contact, fakeEngine, message } from '../test/fakeEngine';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it('does not carry a pending history load or scroll restoration into another chat', async () => {
  let finishAnn!: () => void;
  const annLoad = new Promise<void>((resolve) => { finishAnn = resolve; });
  const callbacks: FrameRequestCallback[] = [];
  vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => callbacks.push(callback));
  const engine = fakeEngine(baseState({
    contacts: [contact('ann', 'Ann'), contact('ben', 'Ben')],
    messages: { ann: [message('a1', 'ann', 'Ann message', false)], ben: [message('b1', 'ben', 'Ben message', false)] },
    earlier: { ann: 1, ben: 2 },
  }), { loadEarlier: (id: string) => id === 'ann' ? annLoad : Promise.resolve() });
  const host = document.createElement('div');
  document.body.appendChild(host);
  const root = createRoot(host);
  const open = (name: string) => act(() => {
    Array.from(host.querySelectorAll<HTMLButtonElement>('.chat-row')).find((row) => row.textContent?.includes(name))!.click();
  });
  const earlier = () => host.querySelector<HTMLButtonElement>('.load-earlier')!;
  const scroll = () => host.querySelector<HTMLDivElement>('.message-scroll')!;
  try {
    await act(async () => root.render(
      <ChatLayout state={engine.getState()} engine={engine} settings={parseSettings(null)} updateSettings={() => undefined} fatal={null} locked={false} />,
    ));
    open('Ann');
    Object.defineProperty(scroll(), 'scrollHeight', { value: 500, configurable: true });
    scroll().scrollTop = 80;
    act(() => earlier().click());
    expect(earlier().disabled).toBe(true);

    open('Ben');
    expect.soft(earlier().disabled).toBe(false);
    expect.soft(earlier().textContent).toContain('(2)');
    Object.defineProperty(scroll(), 'scrollHeight', { value: 900, configurable: true });
    scroll().scrollTop = 350;
    await act(async () => finishAnn());
    act(() => callbacks.splice(0).forEach((callback) => callback(0)));
    expect(scroll().scrollTop).toBe(350);
  } finally {
    act(() => root.unmount());
    host.remove();
    vi.unstubAllGlobals();
  }
});
