// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect,it,vi } from 'vitest';
import { DEFAULT_NETWORK_CONFIG } from '@duochat/protocol';
import { NetworkTransparency } from './NetworkTransparency';
import type { ChatEngineApi } from '../lib/engineApi';
let current=DEFAULT_NETWORK_CONFIG;
vi.mock('../lib/network',()=>({loadNetworkConfig:()=>current}));
(globalThis as {IS_REACT_ACT_ENVIRONMENT?:boolean}).IS_REACT_ACT_ENVIRONMENT=true;

it('does not claim that there are no network hosts after a settings change that failed to refresh',async()=>{
 const host=document.createElement('div');document.body.append(host);const root=createRoot(host);
 const insight=vi.fn().mockResolvedValueOnce([]).mockRejectedValueOnce(new Error('Unavailable')).mockResolvedValueOnce([{host:'example.invalid',why:'test'}]);
 const engine={insight} as unknown as ChatEngineApi;
 try{
  current={...DEFAULT_NETWORK_CONFIG, transportMode:'BLUETOOTH_ONLY'};
  await act(async()=>root.render(<NetworkTransparency engine={engine}/>));
  expect(host.textContent).toContain('No relay, connection setup, or update hosts are enabled.');
  current={...DEFAULT_NETWORK_CONFIG,transportMode:'INTERNET_ONLY'};
  await act(async()=>root.render(<NetworkTransparency engine={engine}/>));
  expect(host.textContent).not.toContain('No relay, connection setup, or update hosts are enabled.');
  expect(host.textContent).toContain('Could not refresh connection details');
  await act(async()=>Array.from(host.querySelectorAll('button')).find(b=>b.textContent==='Retry')!.click());
  expect(host.textContent).toContain('example.invalid');
 }finally{act(()=>root.unmount());host.remove();}
});
