// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { parseSettings } from '../lib/settings';
import { baseState } from '../test/fakeEngine';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let lockOn = false;
vi.mock('../lib/appLock', () => ({
  isLockEnabled: () => lockOn,
  lockSupported: async () => true,
  enableLock: async () => { lockOn = true; },
  disableLock: () => { lockOn = false; },
  unlock: async () => true,
  RELOCK_AFTER_MS: 300_000,
}));

it('turning on the app lock updates the privacy checkup next to it', async () => {
  const { SettingsDialog } = await import('./SettingsDialog');
  const host = document.createElement('div');
  document.body.appendChild(host);
  const root = createRoot(host);
  const noop = () => undefined;
  await act(async () => root.render(
    <SettingsDialog open initialSection="security" state={baseState()} engine={null} settings={parseSettings(null)} updateSettings={noop}
      onClose={noop} onOpenNuke={noop} onOpenClearChats={noop} onOpenRecovery={noop} />,
  ));
  const lockRow = () => Array.from(document.querySelectorAll('.checkup-list li')).find((li) => li.textContent?.includes('App lock'));
  expect(lockRow()?.className).toBe('todo');
  await act(async () => document.querySelector<HTMLElement>('[aria-label="Lock PrivCord with Windows Hello"]')!.click());
  await act(async () => { await new Promise((r) => setTimeout(r, 0)); });
  expect(lockRow()?.className).toBe('ok');
  act(() => root.unmount());
  document.body.replaceChildren();
});
