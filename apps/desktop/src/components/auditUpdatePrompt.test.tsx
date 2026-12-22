// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach,expect,it,vi } from 'vitest';
import { parseSettings } from '../lib/settings';
const install=vi.hoisted(()=>vi.fn());
vi.mock('../lib/updates',async original=>({
 ...await original<typeof import('../lib/updates')>(),
 supportsInAppUpdates:()=>true,mayCheckForUpdates:()=>true,
 checkForUpdate:async()=>({version:'0.1.999',notes:null}),
 installUpdate:install,
}));
import { UpdateBanner } from './UpdateControl';
(globalThis as {IS_REACT_ACT_ENVIRONMENT?:boolean}).IS_REACT_ACT_ENVIRONMENT=true;
function mount(){
 const outside=document.createElement('button');outside.textContent='Outside';document.body.append(outside);outside.focus();
 const host=document.createElement('div');document.body.append(host);const root=createRoot(host), update=vi.fn();
 return {host,outside,update,async render(){await act(async()=>root.render(<UpdateBanner settings={parseSettings(null)} updateSettings={update}/>));},close(){act(()=>root.unmount());host.remove();outside.remove();}};
}
afterEach(()=>install.mockReset());
it('moves keyboard focus into the update prompt and wraps Tab inside it',async()=>{
 const v=mount();
 try{
  await v.render();
  const dialog=v.host.querySelector<HTMLElement>('[role="alertdialog"]')!;
  const later=Array.from(dialog.querySelectorAll('button')).find(b=>b.textContent==='Later')!;
  const installButton=Array.from(dialog.querySelectorAll('button')).find(b=>b.textContent?.startsWith('Install'))!;
  expect(dialog.contains(document.activeElement)).toBe(true);
  later.focus();
  const tab=new KeyboardEvent('keydown',{key:'Tab',bubbles:true,cancelable:true});
  act(()=>later.dispatchEvent(tab));
  expect(tab.defaultPrevented).toBe(true);
  expect(document.activeElement).toBe(installButton);
 }finally{v.close();}
});
it('keeps the update prompt visible while an install is underway and allows Later on failure',async()=>{
 const v=mount();let reject!:(e:Error)=>void;
 install.mockImplementation(()=>new Promise((_,r)=>{reject=r;}));
 try{
  await v.render();
  const button=(text:string)=>Array.from(v.host.querySelectorAll('button')).find(b=>b.textContent?.includes(text))!;
  act(()=>button('Install').click());
  expect(button('Later').disabled).toBe(true);
  act(()=>button('Later').click());
  expect(v.host.querySelector('[role="alertdialog"]')).not.toBeNull();
  expect(v.update).not.toHaveBeenCalled();
  await act(async()=>reject(new Error('Temporary failure')));
  expect(button('Later').disabled).toBe(false);
  act(()=>button('Later').click());
  expect(v.update).toHaveBeenCalledTimes(1);
 }finally{v.close();}
});
