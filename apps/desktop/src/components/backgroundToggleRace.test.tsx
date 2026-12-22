// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { parseSettings } from '../lib/settings';
import { baseState, fakeEngine } from '../test/fakeEngine';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const pending = vi.hoisted(() => new Map<string, (r: unknown)=>void>());
const failRead = vi.hoisted(() => ({ on: false }));
vi.mock('@tauri-apps/api/core', () => ({
  invoke: async (cmd: string) => cmd === 'background_settings'
    ? failRead.on ? Promise.reject(new Error('Could not read settings')) : {closeToTray:false, startAtLogin:false}
    : cmd.startsWith('set_') ? new Promise(r=>pending.set(cmd,r)) : null,
}));
vi.mock('../config', async (original) => ({ ...(await original<typeof import('../config')>()), isTauri: () => true }));

it('preserves both background switch values when native saves finish later', async () => {
  const { SettingsDialog } = await import('./SettingsDialog');
  const host=document.createElement('div'); document.body.appendChild(host);
  const root=createRoot(host); const state=baseState();
  const noop=()=>undefined;
  const settle=()=>act(async()=>{for(let i=0;i<4;i++) await new Promise(r=>setTimeout(r,0));});
  try {
    await act(async()=>root.render(<SettingsDialog open initialSection="notifications" onClose={noop} settings={parseSettings(null)} state={state} engine={fakeEngine(state, {insight: async()=>({items:[], verdict:{ok:true,text:""}})})} updateSettings={noop} onOpenNuke={noop} onOpenClearChats={noop} onOpenRecovery={noop} />));
    await settle();
    const tray = document.querySelector<HTMLButtonElement>('[aria-label="Keep running in the tray"]')!;
    const login = document.querySelector<HTMLButtonElement>('[aria-label="Start when you sign in"]')!;
    await act(async()=>{tray.click(); login.click();});
    await settle();
    await act(async()=>pending.get('set_close_to_tray')?.(null));
    expect(tray.getAttribute('aria-checked')).toBe('true');
    await act(async()=>pending.get('set_start_at_login')?.(null));
    expect(login.getAttribute('aria-checked')).toBe('true');
    expect(tray.getAttribute('aria-checked')).toBe('true');
  } finally {act(()=>root.unmount());host.remove();}
});

it('shows a retry if the desktop background settings cannot be loaded', async () => {
  const { SettingsDialog } = await import('./SettingsDialog');
  const host=document.createElement('div'); document.body.appendChild(host);
  const root=createRoot(host); const state=baseState();const noop=()=>undefined;
  const settle=()=>act(async()=>{for(let i=0;i<4;i++) await new Promise(r=>setTimeout(r,0));});
  try {
    failRead.on = true;
    await act(async()=>root.render(<SettingsDialog open initialSection="notifications" onClose={noop} settings={parseSettings(null)} state={state} engine={fakeEngine(state, {insight: async()=>({items:[], verdict:{ok:true,text:""}})})} updateSettings={noop} onOpenNuke={noop} onOpenClearChats={noop} onOpenRecovery={noop} />));
    await settle();
    expect(document.querySelector('#keep-running')?.textContent).toContain('Could not load background settings');
    failRead.on = false;
    await act(async()=>Array.from(document.querySelectorAll<HTMLButtonElement>('#keep-running button')).find(b=>b.textContent==='Retry')!.click());
    await settle();
    expect(document.querySelector('[aria-label="Keep running in the tray"]')).not.toBeNull();
  } finally {failRead.on=false;act(()=>root.unmount());host.remove();}
});
