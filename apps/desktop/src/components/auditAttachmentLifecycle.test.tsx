// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { MessageList } from './MessageList';
import { message } from '../test/fakeEngine';
import type { UiMessage } from '../lib/chatTypes';

(globalThis as {IS_REACT_ACT_ENVIRONMENT?:boolean}).IS_REACT_ACT_ENVIRONMENT=true;
function view() {
 const host=document.createElement('div'); document.body.append(host);
 const root=createRoot(host);
 return {host, async render(m:UiMessage,loadFile:Parameters<typeof MessageList>[0]['loadFile'],saveFile?:Parameters<typeof MessageList>[0]['saveFile']) {
  await act(async()=>root.render(<MessageList convId="ann" messages={[m]} isGroup={false} empty="" onRetry={()=>{}} onReply={()=>{}} loadFile={loadFile} saveFile={saveFile}/>));
 }, close(){act(()=>root.unmount());host.remove();vi.unstubAllGlobals();}};
}
it('opens only one native save dialog while the first attachment save is pending', async()=>{
 const v=view();
 const big=message('big','ann','',false,{type:'file',file:{name:'movie.zip',mime:'application/zip',size:100*1024*1024} as UiMessage['file']});
 let finish!:(value:boolean)=>void;
 const saveFile=vi.fn(()=>new Promise<boolean>(resolve=>{finish=resolve;}));
 try {
  await v.render(big,async()=>null,saveFile);
  const button=v.host.querySelector<HTMLButtonElement>('[aria-label="Save movie.zip"]')!;
  act(()=>{button.click();button.click();});
  expect(saveFile).toHaveBeenCalledTimes(1);
  expect(button.disabled).toBe(true);
  await act(async()=>finish(false));
  expect(button.disabled).toBe(false);
 } finally {v.close();}
});
it('does not retain a revoked image preview when the file provider changes', async()=>{
 vi.stubGlobal('IntersectionObserver',undefined);
 const v=view();
 const file=message('pic','ann','',false,{type:'file',file:{name:'photo.png',mime:'image/png',size:12} as UiMessage['file']});
 const first=async()=>({blob:new Blob(['fake'],{type:'image/png'}),meta:file.file!});
 const next=()=>new Promise<null>(()=>{});
 try {
  await v.render(file,first);
  expect(v.host.querySelector('.file-image')).not.toBeNull();
  await v.render(file,next);
  expect(v.host.querySelector('.file-image')).toBeNull();
 } finally {v.close();}
});
it('distinguishes an interrupted attachment read from a file that is actually absent', async()=>{
 const v=view();
 const file=message('pdf','ann','',false,{type:'file',file:{name:'notes.pdf',mime:'application/pdf',size:12} as UiMessage['file']});
 try {
  await v.render(file,vi.fn().mockRejectedValue(new Error('read failed')));
  await act(async()=>v.host.querySelector<HTMLButtonElement>('[aria-label="Save notes.pdf"]')!.click());
  expect(v.host.textContent).not.toContain('Not on this device yet');
  expect(v.host.querySelector('[role="alert"]')?.textContent).toContain('Could not read the file');
  expect(v.host.querySelector('[aria-label="Save notes.pdf"]')).not.toBeNull();
 } finally {v.close();}
});
it('clears the missing-file notice once a refreshed provider supplies the attachment', async()=>{
 vi.stubGlobal('IntersectionObserver',undefined);
 const v=view();
 const file=message('pic','ann','',false,{type:'file',file:{name:'photo.png',mime:'image/png',size:12} as UiMessage['file']});
 try {
  await v.render(file,async()=>null);
  expect(v.host.textContent).toContain('Not on this device yet');
  await v.render(file,async()=>({blob:new Blob(['fake'],{type:'image/png'}),meta:file.file!}));
  expect(v.host.querySelector('.file-image')).not.toBeNull();
  expect(v.host.textContent).not.toContain('Not on this device yet');
 } finally {v.close();}
});
