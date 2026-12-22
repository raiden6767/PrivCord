// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import type { ChatEngineApi } from '../lib/engineApi';
import { baseState } from '../test/fakeEngine';
import { ManualConnectDialog } from './ManualConnectDialog';
vi.mock('../lib/clipboard', () => ({ copySensitive: vi.fn().mockResolvedValue(false) }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
function mount() {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const state = baseState();
  const onClose=vi.fn();
  return {
    async render(engine: ChatEngineApi, uid='peer1', open=true) {
      await act(async () => root.render(<ManualConnectDialog engine={engine} uid={uid} open={open} state={state} onClose={onClose}/>));
    },
    close() { act(() => root.unmount()); host.remove(); },
  };
}
const button = (text:string) => [...document.querySelectorAll('button')].find(b=>b.textContent?.includes(text))!;
function type(input:HTMLTextAreaElement,value:string) {
  const setter=Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value')!.set!;
  setter.call(input,value);
  input.dispatchEvent(new Event('input',{bubbles:true}));
}
it('does not leave a previous friend’s generated offer in a reused connection dialog', async () => {
  const v=mount();
  let finish!:(value:string)=>void;
  const engine={cancelManual:vi.fn(),createManualOffer:vi.fn(()=>new Promise(resolve=>{finish=resolve;}))} as unknown as ChatEngineApi;
  try {
    await v.render(engine,'peer1');
    act(()=>button('Create a connection code').click());
    act(()=>button('Generate offer code').click());
    await v.render(engine,'peer2');
    await act(async()=>finish('synthetic-old-offer'));
    expect(document.querySelector('[aria-label="Offer code"]')).toBeNull();
    expect(button('Create a connection code')).toBeDefined();
  } finally {v.close();}
});
it('cannot apply an answer until its corresponding offer has been created', async () => {
  const v=mount();
  const engine={cancelManual:vi.fn(),applyManualAnswer:vi.fn()} as unknown as ChatEngineApi;
  try {
    await v.render(engine);
    act(()=>button('Create a connection code').click());
    act(()=>type(document.querySelector<HTMLTextAreaElement>('[aria-label="Answer code"]')!,'synthetic-answer'));
    expect(button('Apply answer').disabled).toBe(true);
    expect(engine.applyManualAnswer).not.toHaveBeenCalled();
  } finally {v.close();}
});
it('reports when copying an offer fails instead of silently doing nothing', async () => {
  const v=mount();
  const engine={cancelManual:vi.fn(),createManualOffer:vi.fn().mockResolvedValue('synthetic-offer')} as unknown as ChatEngineApi;
  try {
    await v.render(engine);
    act(()=>button('Create a connection code').click());
    await act(async()=>button('Generate offer code').click());
    await act(async()=>button('Copy offer code').click());
    expect(document.querySelector('[role="alert"]')?.textContent).toContain('Could not copy');
  } finally {v.close();}
});
