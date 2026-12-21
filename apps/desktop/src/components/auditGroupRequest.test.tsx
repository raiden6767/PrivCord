// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import type { ContactView, GroupView } from '../lib/chatTypes';
import type { ChatEngineApi } from '../lib/engineApi';
import { DetailsPanel } from './DetailsPanel';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
it('shows a rejected chat request next to the group member and allows retry', async () => {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const requestChat = vi.fn().mockRejectedValueOnce(new Error('Engine busy')).mockResolvedValueOnce(undefined);
  const group = { name:'Study group', connected:0, members:[{uid:'ada', name:'Ada', canMessage:false, conn:'offline'}] } as unknown as GroupView;
  const contacts = [{uid:'ada', trust:'introduced', chatRequested:false}] as unknown as ContactView[];
  const noop = () => {};
  const click = async () => act(async () => Array.from(host.querySelectorAll('button')).find((b) => b.textContent?.trim() === 'Request to chat')!.click());
  try {
    act(() => root.render(<DetailsPanel engine={{requestChat} as unknown as ChatEngineApi} person={null}
      group={group} contacts={contacts} onClose={noop} onManual={noop} onRemoved={noop} onGroupDetails={noop} />));
    await click();
    expect(host.querySelector('[role=alert]')?.textContent ?? '').toContain('Engine busy');
    await click();
    expect(requestChat.mock.calls).toEqual([['ada'], ['ada']]);
    expect(host.textContent).toContain('Request sent.');
  } finally {
    act(() => root.unmount());
    host.remove();
  }
});
