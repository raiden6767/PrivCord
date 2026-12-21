// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import type { InviteRequest } from '../lib/chatTypes';
import type { ChatEngineApi } from '../lib/engineApi';
import { RequestDialog } from './RequestDialog';
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it('does not send multiple accepts or dismiss a request being accepted', async () => {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  let deny!: (error: Error) => void;
  const pending = new Promise<string>((_resolve, reject) => { deny = reject; });
  const acceptRequest = vi.fn().mockReturnValueOnce(pending).mockReturnValueOnce(pending);
  const dismissRequest = vi.fn();
  const engine = {acceptRequest,dismissRequest} as unknown as ChatEngineApi;
  const request = {uid:'ada',name:'Ada',safetyNumber:'sample',inGroup:false} as InviteRequest;
  const button = (label:string) => [...document.querySelectorAll<HTMLButtonElement>('[role=dialog] button')].find(x => x.textContent?.trim()===label);
  try {
    act(() => root.render(<RequestDialog requests={[request]} engine={engine} onAdded={() => {}}/>));
    const accept = button('Add Ada')!;
    act(() => { accept.click(); accept.click(); });
    const decline = button('Not them');
    act(() => decline?.click());
    act(() => document.dispatchEvent(new KeyboardEvent('keydown', {key:'Escape',bubbles:true,cancelable:true})));
    expect.soft(acceptRequest).toHaveBeenCalledExactlyOnceWith('ada');
    expect.soft(dismissRequest).not.toHaveBeenCalled();
    await act(async () => deny(new Error('Offline')));
    expect(document.querySelector('[role=alert]')?.textContent ?? '').toContain('Offline');
    expect(button('Add Ada')?.disabled).toBe(false);
  } finally {
    act(() => root.unmount());
    host.remove();
  }
});
