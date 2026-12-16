// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { useLinkedDraft } from './linkedDraft';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it('saves the last keystrokes when the window closes before the quiet period ends', async () => {
  const calls: string[] = [];
  const tool = vi.fn(async (action: string, _id: string, value?: string) => {
    calls.push(action);
    if (action === 'draft') return '';
    return { saved: true, current: JSON.parse(value!).text };
  }) as never;
  let change: (text: string) => void = () => {};
  function Probe() {
    change = useLinkedDraft(tool, 'c1', 0, () => {}, () => {});
    return null;
  }
  const root = createRoot(document.createElement('div'));
  await act(async () => root.render(<Probe />));
  act(() => change('hello'));
  await act(async () => { window.dispatchEvent(new Event('pagehide')); });
  expect(calls).toContain('set_draft');
  act(() => root.unmount());
});
