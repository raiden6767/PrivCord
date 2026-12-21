// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { FilterPills } from './FilterPills';
import { StorageByChat } from './StorageByChat';
import type { ChatState } from '../lib/chatTypes';
import type { ChatEngineApi } from '../lib/engineApi';
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
function mount() {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  return {host, root, close: () => { act(() => root.unmount()); host.remove(); }};
}
it('lets the keyboard switch sidebar tabs with Right Arrow', () => {
  const a = mount();
  try {
    const change = vi.fn();
    act(() => a.root.render(<FilterPills value="all" onChange={change} unread={0} />));
    act(() => a.host.querySelector('[role=tab]')!.dispatchEvent(new KeyboardEvent('keydown', {key:'ArrowRight',bubbles:true})));
    expect(change).toHaveBeenCalledWith('unread');
  } finally { a.close(); }
});
it('allows storage cleanup beyond the top twelve chats', async () => {
  const a = mount();
  try {
    const state = {messages:{},contacts:[],groups:[]} as unknown as ChatState;
    const rows = Array.from({length:13}, (_, i) => ({id:'chan:folder'+i, bytes:270 - i, files:1, fileIds:['file'+i], fileBytes:100}));
    const engine = {storageByChat: async () => rows} as unknown as ChatEngineApi;
    await act(async () => a.root.render(<StorageByChat state={state} engine={engine} />));
    const control = [...a.host.querySelectorAll('button')].find(b => /show|more|next/i.test(b.textContent ?? ''));
    if (control) await act(async () => control.click());
    expect([...a.host.querySelectorAll('.storage-top span')].some(x => x.textContent === '# folder12')).toBe(true);
  } finally { a.close(); }
});
