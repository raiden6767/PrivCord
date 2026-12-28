import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const invoke = vi.fn();
vi.mock('@tauri-apps/api/core', () => ({ invoke: (...a: unknown[]) => invoke(...a) }));
const inShell = vi.fn(() => true);
vi.mock('../config', () => ({ isTauri: () => inShell() }));
const loadNetworkConfig = vi.fn();
vi.mock('./network', () => ({ loadNetworkConfig: () => loadNetworkConfig() }));

import { buildOf, checkForUpdate, dueForCheck, shouldOffer, installUpdate, mayCheckForUpdates, RECHECK_MS, snoozeActive, SNOOZE_MS } from './updates';
import { parseSettings } from './settings';

beforeEach(() => {
  invoke.mockReset();
  inShell.mockReturnValue(true);
  loadNetworkConfig.mockReturnValue({ forceRelay: false, torMode: false });
  vi.stubGlobal('navigator', { userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64)' });
});

afterEach(() => vi.unstubAllGlobals());

describe('updates', () => {
  it('never checks while Hide my IP or Tor mode is on, or outside the desktop app', () => {
    expect(mayCheckForUpdates({ forceRelay: false, torMode: false })).toBe(true);
    expect(mayCheckForUpdates({ forceRelay: true, torMode: false })).toBe(false);
    expect(mayCheckForUpdates({ forceRelay: false, torMode: true })).toBe(false);
    inShell.mockReturnValue(false);
    expect(mayCheckForUpdates({ forceRelay: false, torMode: false })).toBe(false);
  });

  it('asks the shell to check and to install', async () => {
    invoke.mockResolvedValueOnce({ version: '0.1.9', notes: null });
    expect(await checkForUpdate()).toEqual({ version: '0.1.9', notes: null });
    expect(invoke).toHaveBeenCalledWith('update_check');
    invoke.mockResolvedValueOnce(undefined);
    await installUpdate('0.1.9');
    expect(invoke).toHaveBeenLastCalledWith('update_install', { expectedVersion: '0.1.9' });
  });

  it('does not contact the shell updater on Linux or after a network preference changes', async () => {
    vi.stubGlobal('navigator', { userAgent: 'Mozilla/5.0 (X11; Linux x86_64)' });
    await expect(checkForUpdate()).rejects.toThrow('unavailable');
    vi.stubGlobal('navigator', { userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64)' });
    loadNetworkConfig.mockReturnValue({ forceRelay: true });
    await expect(checkForUpdate()).rejects.toThrow('unavailable');
    await expect(installUpdate('0.1.9')).rejects.toThrow('unavailable');
    expect(invoke).not.toHaveBeenCalled();
  });

  it.each(['BLUETOOTH_ONLY', 'OFFLINE_ONLY', 'PRIVATE_NETWORK'] as const)(
    'blocks checks and downloads in %s',
    async (transportMode) => {
      loadNetworkConfig.mockReturnValue({ forceRelay: false, transportMode });
      await expect(checkForUpdate()).rejects.toThrow('unavailable');
      await expect(installUpdate('0.1.9')).rejects.toThrow('unavailable');
      expect(invoke).not.toHaveBeenCalled();
    },
  );

  it('shares an update check already in progress', async () => {
    let finish!: (update: null) => void;
    invoke.mockReturnValueOnce(new Promise<null>((resolve) => { finish = resolve; }));
    const first = checkForUpdate();
    const second = checkForUpdate();
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledTimes(1));
    finish(null);
    await expect(Promise.all([first, second])).resolves.toEqual([null, null]);
    expect(invoke).toHaveBeenCalledTimes(1);
  });

  it('starts just one installer across concurrent callers, and allows retry after failure', async () => {
    let fail!: (reason: Error) => void;
    invoke.mockReturnValue(new Promise<void>((_resolve, reject) => { fail = reject; }));
    const finished = Promise.allSettled([installUpdate('0.1.9'), installUpdate('0.1.9')]);
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledWith('update_install', { expectedVersion: '0.1.9' }));
    await expect(installUpdate('0.1.10')).rejects.toThrow('another version');
    fail(new Error('Download interrupted'));
    const results = await finished;
    expect(results.map(result => result.status)).toEqual(['rejected', 'rejected']);
    expect(invoke).toHaveBeenCalledTimes(1);
    invoke.mockResolvedValue(undefined);
    await expect(installUpdate('0.1.9')).resolves.toBeUndefined();
    expect(invoke).toHaveBeenCalledTimes(2);
  });

  it('keeps "Later" for three days', () => {
    expect(snoozeActive(1000 + SNOOZE_MS, 1000)).toBe(true);
    expect(snoozeActive(1000, 1000 + 1)).toBe(false);
  });

  it('repeats the automatic check at most every six hours', () => {
    expect(dueForCheck(0, 5 * RECHECK_MS)).toBe(true);
    expect(dueForCheck(1000, 1000 + RECHECK_MS - 1)).toBe(false);
    expect(dueForCheck(1000, 1000 + RECHECK_MS)).toBe(true);
  });

  it('recovers automatic checks when the clock is set back', () => {
    const now = 100 * RECHECK_MS;
    expect(dueForCheck(now + 24 * RECHECK_MS, now)).toBe(true);
  });

  it('checks for updates by default, and keeps the setting', () => {
    expect(parseSettings(null).updateChecks).toBe(true);
    expect(parseSettings(JSON.stringify({ updateChecks: false })).updateChecks).toBe(false);
    expect(parseSettings(JSON.stringify({ updateSnoozedUntil: 5 })).updateSnoozedUntil).toBe(5);
    expect(parseSettings(JSON.stringify({ updateSnoozedUntil: 'x' })).updateSnoozedUntil).toBe(0);
  });
});

describe('"Later" puts off one build, not every build after it', () => {
  const found = (version: string) => ({ version, notes: null });
  it('reads the build number', () => {
    expect(buildOf('0.1.39')).toBe(39);
    expect(buildOf('nonsense')).toBe(0);
  });
  it('hides the build that was put off while the snooze lasts, and offers a newer one at once', () => {
    const now = 1_000;
    expect(shouldOffer(found('0.1.38'), now + 500, 38, now)).toBe(false);
    expect(shouldOffer(found('0.1.39'), now + 500, 38, now)).toBe(true);
    expect(shouldOffer(found('0.1.38'), now - 1, 38, now)).toBe(true);
  });
});
