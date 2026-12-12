/** Peak per bucket of the downmixed channels, scaled so the loudest bucket is 1 (silence stays all zeros). */
export function bucketPeaks(channels: ArrayLike<number>[], buckets = 48): number[] {
  const length = channels.reduce((n, c) => Math.max(n, c.length), 0);
  if (length === 0 || buckets <= 0) return [];
  const out = new Array<number>(buckets).fill(0);
  for (let b = 0; b < buckets; b += 1) {
    const from = Math.floor((b * length) / buckets);
    const to = Math.max(from + 1, Math.floor(((b + 1) * length) / buckets));
    let peak = 0;
    for (let i = from; i < to; i += 1) {
      let sum = 0;
      for (const c of channels) sum += c[i] ?? 0;
      const v = Math.abs(sum / channels.length);
      if (v > peak) peak = v;
    }
    out[b] = peak;
  }
  const max = Math.max(...out);
  return max > 0 ? out.map((v) => v / max) : out;
}

/** How many bars the playback position has passed (the bars before it are drawn highlighted). */
export function playedBars(currentTime: number, duration: number, bars: number): number {
  if (!(duration > 0) || bars <= 0) return 0;
  return Math.min(bars, Math.max(0, Math.round((currentTime / duration) * bars)));
}

const cache = new Map<string, { peaks: number[]; duration: number }>();

// Limit peak memory when several recordings enter the viewport together.
// Keep the queue usable after an unsupported recording fails to decode.
let pending: Promise<void> = Promise.resolve();
function oneAtATime<T>(work: () => Promise<T>): Promise<T> {
  const result = pending.then(work);
  pending = result.then(() => undefined, () => undefined);
  return result;
}

/** Decode the audio and reduce it to bars; cached per message id. Rejects when the browser cannot decode it. */
export async function waveformFor(id: string, blob: Blob, buckets = 48, signal?: AbortSignal): Promise<{ peaks: number[]; duration: number }> {
  return oneAtATime(async () => {
    if (signal?.aborted) throw new Error('Preview closed');
    const key = JSON.stringify([id, buckets]);
    const hit = cache.get(key);
    if (hit) return hit;
    const ctx = new OfflineAudioContext(1, 1, 44100);
    const data = await blob.arrayBuffer();
    if (signal?.aborted) throw new Error('Preview closed');
    const audio = await ctx.decodeAudioData(data);
    const peaks = bucketPeaks(
      Array.from({ length: audio.numberOfChannels }, (_, i) => audio.getChannelData(i)),
      buckets,
    );
    if (peaks.length === 0) throw new Error('empty audio');
    const waveform = { peaks, duration: audio.duration };
    if (cache.size >= 256) cache.delete(cache.keys().next().value!);
    cache.set(key, waveform);
    return waveform;
  });
}


/** Give an unindexed recording a seekable playback source without changing the stored attachment. */
export async function seekableWav(blob: Blob, signal?: AbortSignal): Promise<Blob | null> {
  return oneAtATime(() => signal?.aborted ? Promise.resolve(null) : convertWav(blob, signal));
}

async function convertWav(blob: Blob, signal?: AbortSignal): Promise<Blob | null> {
  const ctx = new OfflineAudioContext(1, 1, 44100);
  const audio = await ctx.decodeAudioData(await blob.arrayBuffer());
  const channels = Math.min(audio.numberOfChannels, 2);
  // Bound the temporary allocation. Five-minute recordings fit even in stereo.
  const size = audio.length * channels * 2;
  if (signal?.aborted || size > 64 * 1024 * 1024) return null;
  const bytes = new ArrayBuffer(44 + size);
  const view = new DataView(bytes);
  for (const [offset, tag] of [[0, 'RIFF'], [8, 'WAVE'], [12, 'fmt '], [36, 'data']] as const) {
    for (let i = 0; i < tag.length; i += 1) view.setUint8(offset + i, tag.charCodeAt(i));
  }
  view.setUint32(4, 36 + size, true);
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true);
  view.setUint16(22, channels, true);
  view.setUint32(24, audio.sampleRate, true);
  view.setUint32(28, audio.sampleRate * channels * 2, true);
  view.setUint16(32, channels * 2, true);
  view.setUint16(34, 16, true);
  view.setUint32(40, size, true);
  for (let ch = 0; ch < channels; ch += 1) {
    const samples = audio.getChannelData(ch);
    for (let i = 0; i < samples.length; i += 1) {
      const sample = Math.max(-1, Math.min(1, samples[i]!));
      view.setInt16(44 + (i * channels + ch) * 2, sample * 32767, true);
    }
  }
  return new Blob([bytes], { type: 'audio/wav' });
}
