import { describe, expect, it, vi } from 'vitest';
import type { ChatEngineApi } from './engineApi';
import { attachDiag, detachDiag, diag, plainTitle, setDiagOn, withDiag } from './diag';

describe('the diagnostic log from the page', () => {
  const entries: Array<[string, string, string]> = [];
  const engine = {
    diagLog: (c: string, e: string, d: string) => void entries.push([c, e, d]),
    diagStatus: async () => ({ enabled: true, entries: 0 }),
    send: async (_to: string, text: string) => text.length,
    renameFriend: async () => {
      throw new Error('could not');
    },
    getState: () => ({ secret: 'kept out' }),
    refresh: () => undefined,
  } as unknown as ChatEngineApi;

  it('writes down what was asked and how it ended, never what was said', async () => {
    attachDiag(engine);
    const logged = withDiag(engine) as unknown as Record<string, (...a: unknown[]) => Promise<unknown>>;
    await logged.send!('friend-uid-1234567890abcdef', 'my secret plan for tuesday');
    await expect(logged.renameFriend!('friend-uid', 'Alice Wonderland')).rejects.toThrow('could not');
    const text = JSON.stringify(entries);
    expect(text).toContain('send: asked');
    expect(text).toContain('chars=26');
    expect(text).toContain('send: done');
    expect(text).toContain('renameFriend: failed');
    expect(text).not.toContain('secret plan');
    expect(text).not.toContain('Alice');
    expect(text).not.toContain('friend-uid');
  });

  it('leaves out the calls that run all the time', () => {
    const before = entries.length;
    const logged = withDiag(engine) as unknown as Record<string, () => unknown>;
    logged.getState!();
    logged.refresh!();
    expect(entries.length).toBe(before);
  });

  it('names a dialog only when its title is the same for everyone', () => {
    expect(plainTitle('Settings')).toBe('Settings');
    expect(plainTitle('Alice Wonderland')).toBe('a dialog');
    expect(plainTitle('Alice used your invite')).toBe('a dialog');
  });
});

it('uses the newly attached engine’s enabled setting, not a late result from the previous session', async () => {
  let resolveOld!: (status: {enabled: boolean; entries: number}) => void;
  const delayed = new Promise<{enabled: boolean; entries: number}>((resolve) => { resolveOld = resolve; });
  const old = {diagStatus: () => delayed, diagLog: vi.fn()} as unknown as ChatEngineApi;
  const log = vi.fn();
  const current = {diagStatus: async () => ({enabled:true,entries:0}), diagLog:log} as unknown as ChatEngineApi;
  try {
    setDiagOn(true);
    attachDiag(old);
    detachDiag();
    attachDiag(current);
    await Promise.resolve();
    resolveOld({enabled:false,entries:0});
    await Promise.resolve();
    diag('test', 'new session enabled the log');
    expect(log).toHaveBeenCalledWith('test','new session enabled the log','');
  } finally {
    detachDiag();
    setDiagOn(true);
  }
});
