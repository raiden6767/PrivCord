// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect,it,vi } from 'vitest';
import { SettingsDialog } from './SettingsDialog';
import { baseState,fakeEngine } from '../test/fakeEngine';
import type { ChatEngineApi } from '../lib/engineApi';
import { parseSettings } from '../lib/settings';

(globalThis as {IS_REACT_ACT_ENVIRONMENT?:boolean}).IS_REACT_ACT_ENVIRONMENT=true;
const noop=()=>{};
function view(){
 const host=document.createElement('div');document.body.append(host);const root=createRoot(host);
 const state=baseState(), settings=parseSettings(null);
 return {host:document.body,async render(engine:ChatEngineApi|null){await act(async()=>root.render(<SettingsDialog open initialSection="backup" state={state} settings={settings} engine={engine} updateSettings={noop} onClose={noop} onOpenNuke={noop} onOpenClearChats={noop} onOpenRecovery={noop}/>));},close(){act(()=>root.unmount());host.remove();vi.restoreAllMocks();}};
}
const pass=(host:HTMLElement)=>{
 const input=host.querySelector<HTMLInputElement>('[aria-label="Backup passphrase"]')!;
 Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value')!.set!.call(input,'synthetic-passphrase-123');
 input.dispatchEvent(new Event('input',{bubbles:true}));
};
const button=(host:HTMLElement,s:string)=>Array.from(host.querySelectorAll('button')).find(b=>b.textContent?.trim()===s)!;
function choose(host:HTMLElement,file:File){
 const input=host.querySelector<HTMLInputElement>('[aria-label="Backup file"]')!;
 Object.defineProperty(input,'files',{configurable:true,value:[file]});
 input.dispatchEvent(new Event('change',{bubbles:true}));
}
it('does not download the old engine’s backup after switching engine',async()=>{
 const v=view();let finish!:(v:string)=>void;
 const old=fakeEngine(baseState(),{exportBackup:vi.fn(()=>new Promise(resolve=>{finish=resolve;}))});
 const download=vi.spyOn(HTMLAnchorElement.prototype,'click').mockImplementation(()=>{});
 try{
  await v.render(old);act(()=>pass(v.host));
  act(()=>button(v.host,'Save a backup').click());
  await v.render(fakeEngine(baseState()));
  await act(async()=>finish('synthetic-only'));
  expect(download).not.toHaveBeenCalled();
  expect(v.host.textContent).not.toContain('Backup saved.');
 }finally{v.close();}
});
it('does not import a pending file read into an engine that has been replaced',async()=>{
 const v=view();let finish!:(v:string)=>void;
 const importBackup=vi.fn().mockResolvedValue({friends:1,groups:0,messages:1});
 const old=fakeEngine(baseState(),{importBackup});
 const file=new File(['fixture'],'fake.privcord');
 Object.defineProperty(file,'text',{value:()=>new Promise(resolve=>{finish=resolve;})});
 try{
  await v.render(old);act(()=>pass(v.host));
  act(()=>choose(v.host,file));
  await v.render(fakeEngine(baseState()));
  await act(async()=>finish('synthetic-only'));
  expect(importBackup).not.toHaveBeenCalled();
 }finally{v.close();}
});
it('makes backup actions unavailable while the engine is not ready',async()=>{
 const v=view();
 try{
  await v.render(null);act(()=>pass(v.host));
  expect(button(v.host,'Save a backup').disabled).toBe(true);
  expect(button(v.host,'Restore from a file').disabled).toBe(true);
 }finally{v.close();}
});
it('does not start a download for an empty backup result',async()=>{
 const v=view(),engine=fakeEngine(baseState(),{exportBackup:vi.fn().mockResolvedValue('')});
 const download=vi.spyOn(HTMLAnchorElement.prototype,'click').mockImplementation(()=>{});
 try{
  await v.render(engine);act(()=>pass(v.host));
  await act(async()=>button(v.host,'Save a backup').click());
  expect(download).not.toHaveBeenCalled();
  expect(v.host.querySelector('[role="alert"]')?.textContent).toContain('Could not make the backup');
 }finally{v.close();}
});
