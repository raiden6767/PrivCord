// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect,it,vi } from 'vitest';
import { DeliveryHealth,DevicesStrip,DiagLogCard,SupportTools } from './Insights';
import { baseState,fakeEngine } from '../test/fakeEngine';
import type { ChatState,DeviceInfo } from '../lib/chatTypes';
import type { ChatEngineApi } from '../lib/engineApi';

(globalThis as {IS_REACT_ACT_ENVIRONMENT?:boolean}).IS_REACT_ACT_ENVIRONMENT=true;
function mount(){
 const host=document.createElement('div');document.body.append(host);const root=createRoot(host);
 return {host,async render(el:React.ReactNode){await act(async()=>root.render(el));},close(){act(()=>root.unmount());host.remove();vi.restoreAllMocks();}};
}
const button=(host:HTMLElement,text:string)=>Array.from(host.querySelectorAll('button')).find(b=>b.textContent?.trim()===text)!;

it('does not keep an obsolete delivery health verdict when refresh fails',async()=>{
 const v=mount(), state=baseState();
 const old={items:[{id:'test',ok:true,title:'Everything ready',hint:'Old snapshot'}],verdict:{ok:true,id:'ok',text:'Everything ready'}};
 const insight=vi.fn().mockResolvedValueOnce(old).mockRejectedValueOnce(new Error('Unavailable')).mockResolvedValueOnce({items:[{id:'test',ok:false,title:'Not ready',hint:'New'}],verdict:{ok:false,id:'bad',text:'Not ready'}});
 const engine=fakeEngine(state,{insight});
 try{
  await v.render(<DeliveryHealth engine={engine} state={state} notificationsEnabled go={()=>{}}/>);
  expect(v.host.textContent).toContain('Everything ready');
  await v.render(<DeliveryHealth engine={engine} state={state} notificationsEnabled={false} go={()=>{}}/>);
  expect(v.host.textContent).not.toContain('Everything ready');
  expect(v.host.textContent).toContain('Could not refresh delivery health');
  await act(async()=>button(v.host,'Retry').click());
  expect(v.host.textContent).toContain('Not ready');
 }finally{v.close();}
});
it('removes the device summary when the last device is removed from the snapshot',async()=>{
 const v=mount(),engine=fakeEngine(baseState(),{insight:vi.fn().mockResolvedValue({line:'One device last seen'})});
 const state=baseState({devices:[{id:'a',name:'Device',thisDevice:false} as DeviceInfo]});
 try{
  await v.render(<DevicesStrip engine={engine} state={state}/>);
  expect(v.host.textContent).toContain('One device last seen');
  await v.render(<DevicesStrip engine={engine} state={{...state,devices:[]} as ChatState}/>);
  expect(v.host.querySelector('.devices-strip')).toBeNull();
 }finally{v.close();}
});
it('offers a retry rather than assuming logging is on after status cannot be loaded',async()=>{
 const v=mount(), status=vi.fn().mockRejectedValueOnce(new Error('Unavailable')).mockResolvedValueOnce({enabled:false,entries:0});
 const engine={diagStatus:status,diagExport:vi.fn(),setDiagEnabled:vi.fn()} as unknown as ChatEngineApi;
 try{
  await v.render(<DiagLogCard engine={engine}/>);
  expect(v.host.querySelector<HTMLInputElement>('[role="switch"]')?.disabled).toBe(true);
  expect(v.host.textContent).toContain('Could not load diagnostic log');
  await act(async()=>button(v.host,'Retry diagnostic status').click());
  expect(v.host.textContent).toContain('Off.');
  expect(v.host.querySelector<HTMLInputElement>('[role="switch"]')?.checked).toBe(false);
 }finally{v.close();}
});
it('ignores a diagnostic status read that belongs to the old engine',async()=>{
 const v=mount();let finish!:(value:unknown)=>void;
 const old={diagStatus:vi.fn(()=>new Promise(resolve=>{finish=resolve;})),diagExport:vi.fn(),setDiagEnabled:vi.fn()} as unknown as ChatEngineApi;
 const next={diagStatus:vi.fn().mockResolvedValue({enabled:false,entries:0}),diagExport:vi.fn(),setDiagEnabled:vi.fn()} as unknown as ChatEngineApi;
 try{
  await v.render(<DiagLogCard engine={old}/>);
  await v.render(<DiagLogCard engine={next}/>);
  expect(v.host.textContent).toContain('Off.');
  await act(async()=>finish({enabled:true,entries:9}));
  expect(v.host.textContent).toContain('Off.');
  expect(v.host.textContent).not.toContain('9 entries');
 }finally{v.close();}
});
it('does not show the previous engine’s diagnostic self-test result after a switch',async()=>{
 const v=mount();let finish!:(value:unknown)=>void;
 const old={selfTest:vi.fn(()=>new Promise(resolve=>{finish=resolve;}))} as unknown as ChatEngineApi;
 const next={selfTest:vi.fn().mockResolvedValue([{name:'new test',ok:true,detail:'ok'}])} as unknown as ChatEngineApi;
 try{
  await v.render(<SupportTools engine={old}/>);
  act(()=>button(v.host,'Run a self-test').click());
  await v.render(<SupportTools engine={next}/>);
  await act(async()=>button(v.host,'Run a self-test').click());
  await act(async()=>finish([{name:'old test',ok:true,detail:'old result'}]));
  expect(v.host.textContent).toContain('new test');
  expect(v.host.textContent).not.toContain('old test');
 }finally{v.close();}
});
it('does not generate duplicate diagnostics reports while one export is pending',async()=>{
 const v=mount();let finish!:(value:string)=>void;
 const diagnostics=vi.fn(()=>new Promise(resolve=>{finish=resolve;}));
 const engine={diagnostics} as unknown as ChatEngineApi;
 const download=vi.spyOn(HTMLAnchorElement.prototype,'click').mockImplementation(()=>{});
 try{
  await v.render(<SupportTools engine={engine}/>);
  const save=button(v.host,'Save a diagnostics report');
  act(()=>save.click());act(()=>save.click());
  expect(diagnostics).toHaveBeenCalledTimes(1);
  await act(async()=>finish('{"synthetic":true}'));
  expect(download).toHaveBeenCalledTimes(1);
 }finally{v.close();}
});
