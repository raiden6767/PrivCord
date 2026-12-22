// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect,it,vi } from 'vitest';
import { PersonDetails } from './PersonDialog';
import { DetailsPanel } from './DetailsPanel';
import { baseState,contact,fakeEngine } from '../test/fakeEngine';
import type { ChatEngineApi } from '../lib/engineApi';
import type { ContactView,GroupView } from '../lib/chatTypes';

(globalThis as {IS_REACT_ACT_ENVIRONMENT?:boolean}).IS_REACT_ACT_ENVIRONMENT=true;
const noop=()=>{};
function mount() {
 const host=document.createElement('div');document.body.append(host);const root=createRoot(host);
 return {host,async person(engine:ChatEngineApi,person:ContactView){
  await act(async()=>root.render(<PersonDetails engine={engine} person={person} onClose={noop} onManual={noop} onRemoved={noop}/>));
 }, async group(engine:ChatEngineApi,group:GroupView,contacts:ContactView[]){
  await act(async()=>root.render(<DetailsPanel engine={engine} person={null} group={group} contacts={contacts} onClose={noop} onManual={noop} onRemoved={noop} onGroupDetails={noop}/>));
 }, close(){act(()=>root.unmount());host.remove();}};
}
const button=(host:HTMLElement,text:string)=>Array.from(host.querySelectorAll('button')).find(b=>b.textContent?.trim()===text)!;
const introduced=(id:string)=>contact(id,'Friend',{direct:false,trust:'introduced',chatRequested:false});
function type(input:HTMLInputElement,value:string) {
 Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value')!.set!.call(input,value);
 input.dispatchEvent(new Event('input',{bubbles:true}));
}
it('does not reuse an unsaved nickname draft for a different person with the same name',async()=>{
 const v=mount(), engine=fakeEngine(baseState());
 try{
  await v.person(engine,contact('one','Alex'));
  const input=v.host.querySelector<HTMLInputElement>('[aria-label="Name"]')!;
  act(()=>type(input,'Unsaved nickname'));
  await v.person(engine,contact('two','Alex'));
  expect(input.value).toBe('Alex');
  expect(button(v.host,'Rename').disabled).toBe(true);
 }finally{v.close();}
});
it('does not send a second direct-chat request while a first is pending or awaiting snapshot refresh',async()=>{
 const v=mount();let complete!:()=>void;
 const requestChat=vi.fn(()=>new Promise<void>(r=>{complete=r;}));
 const engine=fakeEngine(baseState(),{requestChat});
 try{
  await v.person(engine,introduced('one'));
  const request=button(v.host,'Request to chat');
  act(()=>request.click());
  act(()=>request.click());
  expect(requestChat).toHaveBeenCalledTimes(1);
  await act(async()=>complete());
  expect(button(v.host,'Request to chat')).toBeUndefined();
  expect(v.host.textContent).toContain('Request sent.');
 }finally{v.close();}
});
it('never displays a late direct-chat request error on the next person',async()=>{
 const v=mount();let fail!:(e:Error)=>void;
 const engine=fakeEngine(baseState(),{requestChat:vi.fn(()=>new Promise((_,r)=>{fail=r;}))});
 try{
  await v.person(engine,introduced('one'));
  act(()=>button(v.host,'Request to chat').click());
  await v.person(engine,introduced('two'));
  await act(async()=>fail(new Error('Previous friend failed')));
  expect(v.host.textContent).not.toContain('Previous friend failed');
  expect(button(v.host,'Request to chat')).toBeDefined();
 }finally{v.close();}
});
it('allows an immediate retry after a connection reset fails',async()=>{
 const v=mount(), repair=vi.fn().mockRejectedValueOnce(new Error('Reset failed')).mockResolvedValueOnce(undefined);
 const engine=fakeEngine(baseState(),{repairContact:repair});
 try{
  await v.person(engine,contact('one','Alex'));
  await act(async()=>button(v.host,'Reset the connection').click());
  expect(v.host.textContent).toContain('Reset failed');
  expect(button(v.host,'Reset the connection')?.disabled).toBe(false);
  await act(async()=>button(v.host,'Reset the connection').click());
  expect(repair).toHaveBeenCalledTimes(2);
 }finally{v.close();}
});
it('does not retain a previous engine’s optimistic group request status',async()=>{
 const v=mount(), old=fakeEngine(baseState(),{requestChat:vi.fn().mockResolvedValue(undefined)}), next=fakeEngine(baseState());
 const group={name:'Study',connected:0,members:[{uid:'one',name:'Friend',canMessage:false,conn:'offline'}]} as unknown as GroupView;
 const contacts=[introduced('one')];
 try{
  await v.group(old,group,contacts);
  await act(async()=>button(v.host,'Request to chat').click());
  expect(v.host.textContent).toContain('Request sent.');
  await v.group(next,group,contacts);
  expect(v.host.textContent).not.toContain('Request sent.');
  expect(button(v.host,'Request to chat')).toBeDefined();
 }finally{v.close();}
});
