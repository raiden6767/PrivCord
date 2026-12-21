// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import type { ChatState, GroupView } from '../lib/chatTypes';
import type { ChatEngineApi } from '../lib/engineApi';
import { GroupDetailsDialog } from './GroupDialogs';
import { DiagLogCard } from './Insights';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
function mount() {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const click = async (label: string) => act(async () => [...document.querySelectorAll('button')].find((b) => b.textContent?.trim() === label)!.click());
  return {host, root, click, close: () => { act(() => root.unmount()); host.remove(); }};
}

it('retries only the group member that was not added, even before the roster refreshes', async () => {
  const a = mount();
  const addGroupMember = vi.fn().mockResolvedValueOnce(undefined).mockRejectedValueOnce(new Error('Temporary failure')).mockResolvedValue(undefined);
  const state = {contacts:[{uid:'ada',name:'Ada',direct:true},{uid:'ben',name:'Ben',direct:true}]} as unknown as ChatState;
  const group = {groupId:'family',name:'Family',status:'member',amAdmin:true,full:false,maxMembers:5,members:[]} as unknown as GroupView;
  const noop = () => {};
  try {
    act(() => a.root.render(<GroupDetailsDialog open onClose={noop} engine={{addGroupMember} as unknown as ChatEngineApi}
      state={state} group={group} onMessage={noop} onVerify={noop} />));
    await a.click('Add member');
    for (const item of [...document.querySelectorAll<HTMLInputElement>('[role=dialog] input[type=checkbox]')]) act(() => item.click());
    await a.click('Add 2');
    expect(document.querySelector('[role=dialog] [role=alert]')?.textContent ?? '').toContain('Temporary failure');
    const retry = [...document.querySelectorAll<HTMLButtonElement>('[role=dialog] button')].find((b) => /^Add [12]$/.test(b.textContent?.trim() ?? ''))!;
    await act(async () => retry.click());
    expect(addGroupMember.mock.calls).toEqual([['family','ada'], ['family','ben'], ['family','ben']]);
  } finally {a.close();}
});

function fakeLog(actions: Partial<ChatEngineApi>) {
  return {
    diagStatus: vi.fn(async () => ({enabled:true,entries:3})),
    diagExport: vi.fn(async () => ''),
    ...actions,
  } as unknown as ChatEngineApi;
}

it('tells the user when the diagnostic log could not be cleared', async () => {
  const a = mount();
  try {
    const clear = vi.fn().mockRejectedValue(new Error('Read-only store'));
    await act(async () => a.root.render(<DiagLogCard engine={fakeLog({diagClear:clear})} />));
    await a.click('Empty the log');
    expect(a.host.querySelector('[role=alert]')?.textContent ?? '').toContain('Could not empty the log');
    expect(a.host.textContent).toContain('3 entries');
  } finally {a.close();}
});

it('keeps the diagnostic switch on and shows a failure if turning it off was rejected', async () => {
  const a = mount();
  try {
    const change = vi.fn().mockRejectedValue(new Error('Temporary write error'));
    await act(async () => a.root.render(<DiagLogCard engine={fakeLog({setDiagEnabled:change})} />));
    const control = a.host.querySelector<HTMLInputElement>('[role=switch]')!;
    await act(async () => control.click());
    expect(change).toHaveBeenCalledWith(false);
    expect(control.checked).toBe(true);
    expect(a.host.querySelector('[role=alert]')?.textContent ?? '').toContain('Could not change diagnostic logging');
  } finally {a.close();}
});
