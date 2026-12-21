// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { baseState, fakeEngine } from '../test/fakeEngine';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let closeToTray = false;
const readTray = vi.fn(async () => ({ closeToTray, startAtLogin: false }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: () => readTray() }));
vi.mock('../config', async (original) => ({ ...(await original<typeof import('../config')>()), isTauri: () => true }));

it('delivery health follows the tray switch instead of keeping the answer it read first', async () => {
  const { DeliveryHealth } = await import('./Insights');
  const engine = fakeEngine(baseState(), {
    insight: async (_name: string, input: { background_allowed: boolean | null }) => ({
      items: [{ id: 'bg', ok: input.background_allowed === true, title: 'Runs in the background', hint: '' }],
      verdict: { ok: true, id: 'x', text: '' },
    }),
  });
  const host = document.createElement('div');
  document.body.appendChild(host);
  const root = createRoot(host);
  const settle = () => act(async () => { for (let i = 0; i < 5; i++) await new Promise((r) => setTimeout(r, 0)); });
  await act(async () => root.render(<DeliveryHealth engine={engine} state={engine.getState()} notificationsEnabled go={() => undefined} />));
  await settle();
  expect(host.querySelector('li')?.className).toBe('todo');
  closeToTray = true;
  window.dispatchEvent(new Event('privcord:background-settings'));
  await settle();
  expect(host.querySelector('li')?.className).toBe('ok');
  act(() => root.unmount());
  host.remove();
});

it('keeps the newest tray result when the initial read finishes late', async () => {
  const { DeliveryHealth } = await import('./Insights');
  let finishOld!: (settings: { closeToTray: boolean; startAtLogin: boolean }) => void;
  readTray.mockClear()
    .mockReturnValueOnce(new Promise((resolve) => { finishOld = resolve; }))
    .mockResolvedValueOnce({ closeToTray: true, startAtLogin: false });
  const engine = fakeEngine(baseState(), {
    insight: async (_name: string, input: { background_allowed: boolean | null }) => ({
      items: [{ id: 'bg', ok: input.background_allowed === true, title: 'Runs in the background', hint: '' }],
      verdict: { ok: true, id: 'x', text: '' },
    }),
  });
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(<DeliveryHealth engine={engine} state={engine.getState()} notificationsEnabled go={() => undefined} />));
    await vi.waitFor(() => expect(readTray).toHaveBeenCalledTimes(1));
    await act(async () => { window.dispatchEvent(new Event('privcord:background-settings')); });
    expect(host.querySelector('li')?.className).toBe('ok');
    await act(async () => finishOld({ closeToTray: false, startAtLogin: false }));
    expect(host.querySelector('li')?.className).toBe('ok');
  } finally {
    act(() => root.unmount());
    host.remove();
  }
});
