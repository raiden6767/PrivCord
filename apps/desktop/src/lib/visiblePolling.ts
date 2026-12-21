// Sample only while the window is visible, and never queue a second read while one is running.
export function pollWhileVisible<T>(source: Pick<Document, 'visibilityState' | 'addEventListener' | 'removeEventListener'>,
  read: () => Promise<T>, publish: (value: T) => void, intervalMs: number,
): () => void {
  let stopped = false;
  let inFlight = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const visible = () => !stopped && source.visibilityState === 'visible';
  const clear = () => {
    if (timer !== undefined) clearTimeout(timer);
    timer = undefined;
  };
  const tick = async () => {
    if (!visible() || inFlight) return;
    inFlight = true;
    try {
      const value = await read();
      if (visible()) publish(value);
    } catch {
      // Passive UI only. A failed sample should not block later samples.
    } finally {
      inFlight = false;
      if (visible()) timer = setTimeout(() => {
        timer = undefined;
        void tick();
      }, intervalMs);
    }
  };
  const changed = () => {
    clear();
    void tick();
  };
  source.addEventListener('visibilitychange', changed);
  changed();
  return () => {
    stopped = true;
    clear();
    source.removeEventListener('visibilitychange', changed);
  };
}
