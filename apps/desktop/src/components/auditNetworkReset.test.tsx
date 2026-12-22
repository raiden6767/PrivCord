// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect,it,vi } from 'vitest';
import { DEFAULT_NETWORK_CONFIG } from '@duochat/protocol';
import type { ChatEngineApi } from '../lib/engineApi';

const save = vi.hoisted(()=>vi.fn());
vi.mock('../lib/network', async ()=>({
  BUILTIN_TURN: null,
  loadNetworkConfig:()=>({...DEFAULT_NETWORK_CONFIG, transportMode:'INTERNET_ONLY', stun:['stun:custom.example:3478']}),
  saveNetworkConfig:save,
  torModeActive:()=>false,
  setTorMode:vi.fn(),
}));
vi.mock('./MyServerSettings',()=>({MyServerSettings:()=>null}));
import { NetworkSettings } from './NetworkSettings';
(globalThis as {IS_REACT_ACT_ENVIRONMENT?:boolean}).IS_REACT_ACT_ENVIRONMENT=true;

it('keeps the save confirmation after resetting defaults, but clears it on a later edit', async()=>{
  const host=document.createElement('div');
  document.body.append(host);
  const root=createRoot(host);
  const reloadNetwork=vi.fn();
  try {
    await act(async()=>root.render(<NetworkSettings engine={{reloadNetwork} as unknown as ChatEngineApi} state={null}/>));
    const button=(name:string)=>[...host.querySelectorAll('button')].find(b=>b.textContent?.trim()===name)!;
    act(()=>button('Reset to defaults').click());
    expect(save).toHaveBeenCalledExactlyOnceWith(DEFAULT_NETWORK_CONFIG);
    expect(reloadNetwork).toHaveBeenCalledOnce();
    expect(button('Saved')).toBeDefined();
    act(()=>button('2. Bluetooth Only').click());
    expect(button('Save network settings')).toBeDefined();
  } finally { act(()=>root.unmount());host.remove(); }
});
