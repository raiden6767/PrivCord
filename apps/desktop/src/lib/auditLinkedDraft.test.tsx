// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { useLinkedDraft } from './linkedDraft';
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it('does not overwrite an unseen existing linked draft after typing before it loads', async () => {
  vi.useFakeTimers();
  const root = createRoot(document.createElement('div'));
  let text = 'earlier linked draft';
  let finish!: (s: string) => void;
  const first = new Promise<string>(resolve => { finish = resolve; });
  let reads = 0;
  const tool = vi.fn(async (action: string, _id: string, value?: string) => {
    if (action === 'draft') return reads++ === 0 ? first : text;
    const { expected, text: next } = JSON.parse(value!);
    if (expected !== text) return { saved: false, current: text };
    text = next;
    return { saved: true, current: text };
  }) as never;
  let edit!: (value: string) => void;
  function Probe() {
    edit = useLinkedDraft(tool, 'ann', 1, () => {}, () => {});
    return null;
  }
  try {
    await act(async () => root.render(<Probe />));
    act(() => edit('new keystrokes'));
    await act(async () => { await vi.advanceTimersByTimeAsync(401); });
    await act(async () => finish('earlier linked draft'));
    expect(text).toBe('earlier linked draft');
  } finally { act(() => root.unmount()); vi.useRealTimers(); }
});
