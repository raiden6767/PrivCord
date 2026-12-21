// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import { AutoBackupControl } from './AutoBackupControl';
import { StorageByChat } from './StorageByChat';
import { HostedChatEngine, type HostedDeps } from '../lib/hosted/hostedEngine';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
afterEach(() => invoke.mockReset());

function mount() {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  return {host, root, close: () => { act(() => root.unmount()); host.remove(); }};
}

it('shows a retry when the automatic backup status cannot be read', async () => {
  const a = mount();
  try {
    invoke.mockRejectedValueOnce(new Error('Temporary read error')).mockResolvedValueOnce({
      folder: '/backup', lastAt: 0, error: null, defaultFolder: null,
    });
    await act(async () => a.root.render(<AutoBackupControl pass="" />));
    expect(a.host.querySelector('[role=alert]')?.textContent ?? '').toContain('Could not load automatic backups');
    await act(async () => Array.from(a.host.querySelectorAll('button')).find((b) => b.textContent?.includes('Retry'))!.click());
    expect(a.host.textContent).toContain('Every week into /backup');
  } finally { a.close(); }
});

it('reports a storage query rejection instead of hiding the section, and retries successfully', async () => {
  const a = mount();
  try {
    const request = vi.fn().mockRejectedValueOnce(new Error('Storage busy')).mockResolvedValueOnce([
      { id: 'chan:town', messages: 1, files: 0, bytes: 10, file_bytes: 0, file_ids: [] },
    ]);
    const engine = new HostedChatEngine({
      bridge: { invoke: request },
      network: () => ({}),
    } as unknown as HostedDeps);
    await act(async () => a.root.render(<StorageByChat state={engine.getState()} engine={engine} />));
    expect(a.host.querySelector('[role=alert]')?.textContent ?? '').toContain('Could not load storage by chat');
    await act(async () => Array.from(a.host.querySelectorAll('button')).find((b) => b.textContent?.includes('Retry'))!.click());
    expect(a.host.textContent).toContain('# town');
    expect(request).toHaveBeenCalledTimes(2);
  } finally { a.close(); }
});
