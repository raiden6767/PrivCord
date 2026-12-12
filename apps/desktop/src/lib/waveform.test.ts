import { describe, expect, it, vi } from 'vitest';
import { bucketPeaks, playedBars, waveformFor } from './waveform';

describe('waveform', () => {
  it('takes the peak of each bucket and scales to 1', () => {
    expect(bucketPeaks([[0, 0.1, -0.5, 0.2, 0, 0, 0.25, -0.25]], 4)).toEqual([0.2, 1, 0, 0.5]);
  });
  it('downmixes channels and keeps silence flat', () => {
    expect(bucketPeaks([[1, 1], [-1, -1]], 2)).toEqual([0, 0]);
    expect(bucketPeaks([[0, 0, 0, 0]], 2)).toEqual([0, 0]);
    expect(bucketPeaks([], 4)).toEqual([]);
  });
  it('has the requested number of bars even for short audio', () => {
    expect(bucketPeaks([[0.5]], 48)).toHaveLength(48);
  });
  it('counts played bars', () => {
    expect(playedBars(0, 10, 48)).toBe(0);
    expect(playedBars(5, 10, 48)).toBe(24);
    expect(playedBars(99, 10, 48)).toBe(48);
    expect(playedBars(1, 0, 48)).toBe(0);
  });
});

it('serializes previews, skips cancelled reads and recovers after a decode error', async () => {
  const blob = new Blob(['audio']);
  const read = vi.spyOn(blob, 'arrayBuffer');
  let calls = 0;
  vi.stubGlobal('OfflineAudioContext', class {
    async decodeAudioData() {
      if (++calls === 1) {
        expect(read).toHaveBeenCalledTimes(1);
        throw new Error('bad recording');
      }
      return { numberOfChannels: 1, duration: 1, getChannelData: () => [1, 0] };
    }
  });
  try {
    const controller = new AbortController();
    const first = waveformFor('bad', blob);
    const cancelled = waveformFor('closed', blob, 2, controller.signal);
    const next = waveformFor('good', blob, 2);
    controller.abort();
    await expect(first).rejects.toThrow('bad recording');
    await expect(cancelled).rejects.toThrow('Preview closed');
    await expect(next).resolves.toEqual({ peaks: [1, 0], duration: 1 });
    await waveformFor('good', blob, 2);
    expect(read).toHaveBeenCalledTimes(2);
    expect(calls).toBe(2);
  } finally {
    vi.unstubAllGlobals();
  }
});
