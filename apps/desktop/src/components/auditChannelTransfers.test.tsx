// @vitest-environment happy-dom
import { act, type ReactNode } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import type { ChannelView, ChatState } from '../lib/chatTypes';
import type { ChatEngineApi } from '../lib/engineApi';
import { ChannelsDialog } from './ChannelsDialog';
import { TransfersInbox } from './TransfersInbox';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const state = { messages: {} } as ChatState;
function ui() {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  return {
    async render(node: ReactNode) { await act(async () => root.render(node)); },
    remove() { act(() => root.unmount()); host.remove(); },
  };
}
const button = (name: string) => [...document.querySelectorAll('button')].find((b) => b.textContent?.trim() === name)!;
const dialog = () => document.querySelector('[role=dialog]')!;

it('does not let a pending join dismiss the dialog or switch to another channel', async () => {
  const view = ui();
  let resolve!: (id: string) => void;
  const joinChannel = vi.fn(() => new Promise<string>((done) => { resolve = done; }));
  const onJoined = vi.fn();
  const onClose = vi.fn();
  try {
    await view.render(<ChannelsDialog open onClose={onClose} onJoined={onJoined}
      channels={[{ id: 'chan:other', name: 'other' } as ChannelView]} engine={{ joinChannel } as unknown as ChatEngineApi} />);
    act(() => { const join = button('#general'); join.click(); join.click(); });
    act(() => button('Open').click());
    act(() => document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })));
    expect.soft(joinChannel).toHaveBeenCalledTimes(1);
    expect.soft(onClose).not.toHaveBeenCalled();
    expect.soft(onJoined).not.toHaveBeenCalled();
    await act(async () => resolve('chan:general'));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(onJoined).toHaveBeenCalledExactlyOnceWith('chan:general');
  } finally { view.remove(); }
});

it('does not display the empty-state message when a transfer refresh fails', async () => {
  vi.useFakeTimers();
  const view = ui();
  const chatTool = vi.fn().mockResolvedValueOnce({items: []}).mockRejectedValue(new Error('offline'));
  try {
    await view.render(<TransfersInbox state={state} close={() => {}} openChat={() => {}}
      engine={{ chatTool } as unknown as ChatEngineApi}/>);
    expect(dialog().textContent).toContain('No file transfers yet.');
    await act(async () => { await vi.advanceTimersByTimeAsync(2500); });
    expect(dialog().textContent).toContain('Could not load transfers.');
    expect(dialog().textContent).not.toContain('No file transfers yet.');
  } finally { view.remove(); vi.useRealTimers(); }
});

it('does not retain the previous engine transfer rows while the replacement loads', async () => {
  const view = ui();
  const first = { chatTool: vi.fn().mockResolvedValue({items: [
    { id: 'x', name: 'Old recording', conversation: 'other', state: 'complete', outgoing: false }
  ]}) } as unknown as ChatEngineApi;
  const replacement = { chatTool: vi.fn(() => new Promise(() => {})) } as unknown as ChatEngineApi;
  const screen = (engine: ChatEngineApi) => <TransfersInbox state={state} close={() => {}} openChat={() => {}} engine={engine}/>;
  try {
    await view.render(screen(first));
    expect(dialog().textContent).toContain('Old recording');
    await view.render(screen(replacement));
    expect(dialog().textContent).not.toContain('Old recording');
    expect(dialog().textContent).toContain('Loading transfers');
  } finally { view.remove(); }
});
