// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';

const mock = vi.hoisted(() => ({
  servers: [] as Array<{base:string; token:string; name:string}>,
  discover: vi.fn(),
  refresh: vi.fn(),
}));
vi.mock('../lib/myServer', async (original) => ({
  ...await original<typeof import('../lib/myServer')>(),
  discover: mock.discover,
}));
vi.mock('../lib/network', () => ({
  loadMyServers: () => [...mock.servers],
  saveMyServers: (s: typeof mock.servers) => { mock.servers = s; },
  serverInfo: () => null,
  setServerInfo: vi.fn(),
  serverDiscoveryAllowed: () => true,
  fetchSavedServer: vi.fn(),
}));
vi.mock('../lib/myServerLoop', () => ({refreshMyServers: mock.refresh}));
import { MyServerSettings } from './MyServerSettings';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const server = (name:string) => ({base: `https://${name}.example`, token:'', name});
function mount() {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  return {
    host,
    async render() { await act(async () => root.render(<MyServerSettings engine={null}/>)); },
    close() { act(() => root.unmount()); host.remove(); },
  };
}
function type(input:HTMLInputElement, value:string) {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!;
  setter.call(input,value);
  input.dispatchEvent(new Event('input',{bubbles:true}));
}
afterEach(() => { mock.discover.mockReset(); mock.refresh.mockReset(); mock.servers=[]; });

it('does not bring back a removed server when adding another finishes', async () => {
  mock.servers=[server('old')];
  let finish!:(v:unknown)=>void;
  mock.discover.mockImplementation(() => new Promise(resolve => {finish=resolve;}));
  const v=mount();
  try {
    await v.render();
    act(() => type(v.host.querySelector('input')!, 'new.example'));
    act(() => v.host.querySelector('form')!.dispatchEvent(new Event('submit',{bubbles:true,cancelable:true})));
    expect(mock.discover).toHaveBeenCalledTimes(1);
    act(() => v.host.querySelector<HTMLButtonElement>('[aria-label="Remove old"]')!.click());
    expect(mock.servers).toHaveLength(0);
    await act(async () => finish({saved:server('new'), info:{}}));
    expect(mock.servers.map(s=>s.name)).toEqual(['new']);
    expect(v.host.querySelector('[aria-label="Remove old"]')).toBeNull();
  } finally { v.close(); }
});
it('keeps a newly entered server address when an earlier search completes', async () => {
  mock.servers=[];
  let finish!:(v:unknown)=>void;
  mock.discover.mockImplementation(() => new Promise(resolve => {finish=resolve;}));
  const v=mount();
  try {
    await v.render();
    const address=v.host.querySelector('input')!;
    act(() => type(address, 'first.example'));
    act(() => v.host.querySelector('form')!.dispatchEvent(new Event('submit',{bubbles:true,cancelable:true})));
    act(() => type(address, 'next.example'));
    await act(async () => finish({saved:server('first'), info:{}}));
    expect(address.value).toBe('next.example');
  } finally { v.close(); }
});
it('recovers when checking a previously saved server fails', async () => {
  mock.servers = Array.from({length:4},(_,i)=>server('server'+i));
  mock.refresh.mockRejectedValueOnce(new Error('Refresh failed')).mockResolvedValueOnce(true);
  const v=mount();
  try {
    await v.render();
    const check=Array.from(v.host.querySelectorAll('button')).find(b=>b.textContent==='Check again')!;
    await act(async () => check.click());
    expect(check.disabled).toBe(false);
    expect(v.host.textContent).toContain('Could not check servers.');
    await act(async () => check.click());
    expect(mock.refresh).toHaveBeenCalledTimes(2);
    expect(v.host.textContent).not.toContain('Could not check servers.');
  } finally { v.close(); }
});

it('does not report an earlier failed address on a newly entered address', async () => {
  let fail!:(err:Error)=>void;
  mock.discover.mockImplementation(() => new Promise((_resolve,reject) => { fail=reject; }));
  const v=mount();
  try {
    await v.render();
    const address=v.host.querySelector('input')!;
    act(() => type(address, 'first.example'));
    act(() => v.host.querySelector('form')!.dispatchEvent(new Event('submit',{bubbles:true,cancelable:true})));
    act(() => type(address, 'next.example'));
    await act(async () => fail(new Error('Earlier server unavailable')));
    expect(address.value).toBe('next.example');
    expect(address.getAttribute('aria-invalid')).toBe('false');
    expect(v.host.querySelector('[role=alert]')).toBeNull();
  } finally { v.close(); }
});
