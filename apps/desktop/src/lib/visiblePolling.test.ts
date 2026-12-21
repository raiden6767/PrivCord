import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { pollWhileVisible } from './visiblePolling';

function windowState(initial: DocumentVisibilityState = 'visible') {
  const source = Object.assign(new EventTarget(), { visibilityState: initial });
  return {
    source,
    state(value: DocumentVisibilityState) {
      source.visibilityState = value;
      source.dispatchEvent(new Event('visibilitychange'));
    },
  };
}

describe('desktop UI polling', () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it('does not stack reads when the desktop bridge is slow', async () => {
    const { source } = windowState();
    let resolve!: (value: number) => void;
    const read = vi.fn(() => new Promise<number>((done) => { resolve = done; }));
    const publish = vi.fn();
    const stop = pollWhileVisible(source, read, publish, 5000);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(read).toHaveBeenCalledTimes(1);
    resolve(2);
    await vi.advanceTimersByTimeAsync(4999);
    expect(publish).toHaveBeenCalledWith(2);
    expect(read).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(read).toHaveBeenCalledTimes(2);
    stop();
  });

  it('pauses while hidden and resumes immediately on return', async () => {
    const { source, state } = windowState('hidden');
    const read = vi.fn(async () => 1);
    const publish = vi.fn();
    const stop = pollWhileVisible(source, read, publish, 5000);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(read).not.toHaveBeenCalled();
    state('visible');
    await vi.advanceTimersByTimeAsync(0);
    expect(publish).toHaveBeenCalledTimes(1);
    state('hidden');
    await vi.advanceTimersByTimeAsync(60_000);
    expect(read).toHaveBeenCalledTimes(1);
    state('visible');
    await vi.advanceTimersByTimeAsync(0);
    expect(read).toHaveBeenCalledTimes(2);
    stop();
  });

  it('recovers after a rejection and does not publish a detached window read', async () => {
    const { source, state } = windowState();
    let resolve!: (value: number) => void;
    const read = vi.fn<() => Promise<number>>()
      .mockRejectedValueOnce(new Error('Bridge busy'))
      .mockImplementationOnce(() => new Promise((done) => { resolve = done; }));
    const publish = vi.fn();
    const stop = pollWhileVisible(source, read, publish, 5000);
    await vi.advanceTimersByTimeAsync(5000);
    expect(read).toHaveBeenCalledTimes(2);
    stop();
    resolve(3);
    state('hidden');
    state('visible');
    await vi.advanceTimersByTimeAsync(30_000);
    expect(publish).not.toHaveBeenCalled();
    expect(read).toHaveBeenCalledTimes(2);
  });
});
