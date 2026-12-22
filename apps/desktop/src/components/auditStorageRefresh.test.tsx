// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import type { ChatState } from '../lib/chatTypes';
import type { ChatEngineApi } from '../lib/engineApi';
import { StorageByChat } from './StorageByChat';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const state = { messages: {}, contacts: [], groups: [] } as unknown as ChatState;
const row = (id: string, fileIds = ['file1']) => ({
  id, bytes: 100, files: fileIds.length, fileIds, fileBytes: 100,
});
function mount() {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  return {
    host,
    async render(engine: ChatEngineApi, snapshot = state) {
      await act(async () => root.render(<StorageByChat state={snapshot} engine={engine} />));
    },
    close() { act(() => root.unmount()); host.remove(); },
  };
}
const buttons = (host: HTMLElement) => Array.from(host.querySelectorAll('button'));
it('does not leave old storage entries actionable after the engine changes', async () => {
  const v = mount();
  try {
    const old = { storageByChat: vi.fn().mockResolvedValue([row('chan:old')]), deleteMessage: vi.fn() } as unknown as ChatEngineApi;
    const replacement = { storageByChat: vi.fn(() => new Promise(() => {})), deleteMessage: vi.fn() } as unknown as ChatEngineApi;
    await v.render(old);
    act(() => buttons(v.host)[0]!.click());
    expect(v.host.textContent).toContain('Delete 1 file message');
    await v.render(replacement);
    expect(v.host.textContent).not.toContain('# old');
    expect(buttons(v.host).some(b => /Delete 1 file message/.test(b.textContent ?? ''))).toBe(false);
    expect(replacement.deleteMessage).not.toHaveBeenCalled();
  } finally { v.close(); }
});
it('asks again when the set of files changes after confirmation was opened', async () => {
  const v = mount();
  try {
    const engine = {
      storageByChat: vi.fn().mockResolvedValueOnce([row('chan:test')]).mockResolvedValueOnce([row('chan:test', ['file1','file2'])]),
      deleteMessage: vi.fn(),
    } as unknown as ChatEngineApi;
    await v.render(engine);
    act(() => buttons(v.host)[0]!.click());
    expect(v.host.textContent).toContain('Delete 1 file message');
    await v.render(engine, {...state});
    expect(v.host.textContent).not.toContain('Delete 2 file messages');
    expect(buttons(v.host).some(b => /Free /.test(b.textContent ?? ''))).toBe(true);
    expect(engine.deleteMessage).not.toHaveBeenCalled();
  } finally { v.close(); }
});
