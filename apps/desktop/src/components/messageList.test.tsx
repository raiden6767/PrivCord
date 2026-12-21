// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { MessageList } from './MessageList';
import { message } from '../test/fakeEngine';
import type { UiMessage } from '../lib/chatTypes';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it('counts every message that arrived together while the person reads older ones', async () => {
  const host = document.createElement('div');
  document.body.appendChild(host);
  const root = createRoot(host);
  // A saved position means the person had scrolled up in this chat.
  const positions = new Map([['ann', 10]]);
  const list = (messages: UiMessage[]) => (
    <MessageList convId="ann" scrollPositions={positions} messages={messages} isGroup={false} empty="" onRetry={() => undefined}
      onReply={() => undefined} loadFile={async () => null} />
  );
  const first = [message('m1', 'ann', 'hi', false)];
  await act(async () => root.render(list(first)));
  await act(async () => root.render(list([...first, message('m2', 'ann', 'a', false), message('m3', 'ann', 'b', false), message('m4', 'ann', 'c', false)])));
  expect(host.querySelector('.jump-latest')?.textContent).toContain('3 new messages');
  act(() => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
});

it('closes the full-screen picture with Escape', async () => {
  vi.stubGlobal('IntersectionObserver', undefined);
  const host = document.createElement('div');
  document.body.appendChild(host);
  const root = createRoot(host);
  const photo = message('p1', 'ann', '', false, { type: 'file', file: { name: 'cat.png', mime: 'image/png', size: 10 } as UiMessage['file'] });
  const loadFile = async () => ({ blob: new Blob([new Uint8Array(10)], { type: 'image/png' }), meta: photo.file! });
  await act(async () => root.render(
    <MessageList convId="ann" messages={[photo]} isGroup={false} empty="" onRetry={() => undefined} onReply={() => undefined} loadFile={loadFile} />,
  ));
  await act(async () => { await new Promise((r) => setTimeout(r, 0)); });
  await act(async () => host.querySelector<HTMLElement>('[aria-label="Open cat.png"]')!.click());
  expect(host.querySelector('.lightbox')).not.toBeNull();
  await act(async () => { document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' })); });
  expect(host.querySelector('.lightbox')).toBeNull();
  act(() => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
});

it('says a big file could not be saved, not that it is missing, when the write fails', async () => {
  vi.stubGlobal('IntersectionObserver', undefined);
  const host = document.createElement('div');
  document.body.appendChild(host);
  const root = createRoot(host);
  const big = message('f1', 'ann', '', false, { type: 'file', file: { name: 'film.zip', mime: 'application/zip', size: 100 * 1024 * 1024 } as UiMessage['file'] });
  const saveFile = vi.fn(async () => {
    throw 'bad file';
  });
  await act(async () => root.render(
    <MessageList convId="ann" messages={[big]} isGroup={false} empty="" onRetry={() => undefined} onReply={() => undefined}
      loadFile={async () => null} saveFile={saveFile} />,
  ));
  await act(async () => host.querySelector<HTMLElement>('[aria-label="Save film.zip"]')!.click());
  expect(saveFile).toHaveBeenCalled();
  expect(host.textContent).toContain('Could not save it there');
  expect(host.textContent).not.toContain('Not on this device yet');
  expect(host.querySelector('[aria-label="Save film.zip"]')).not.toBeNull();
  act(() => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
});

it('does not announce a new message when deleting the latest reveals an older one', async () => {
  const host = document.createElement('div');
  document.body.appendChild(host);
  const root = createRoot(host);
  const positions = new Map([['ann', 10]]);
  const list = (messages: UiMessage[]) => (
    <MessageList convId="ann" scrollPositions={positions} messages={messages} isGroup={false} empty="" onRetry={() => undefined}
      onReply={() => undefined} loadFile={async () => null} />
  );
  const history = [message('m1', 'ann', 'reading this', false), message('m2', 'ann', 'deleted now', false)];
  try {
    await act(async () => root.render(list(history)));
    await act(async () => root.render(list(history.slice(0, 1))));
    expect(host.querySelector('.jump-latest')).toBeNull();
    await act(async () => root.render(list([history[0]!, message('m3', 'ann', 'actually new', false)])));
    expect(host.querySelector('.jump-latest')?.textContent).toContain('1 new message');
  } finally {
    act(() => root.unmount());
    host.remove();
  }
});
