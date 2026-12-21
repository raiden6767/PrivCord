// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { CommandPalette } from './CommandPalette';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

async function withPalette(test: (setItems: (include: boolean) => void, run: ReturnType<typeof vi.fn>) => Promise<void>) {
  const target = document.createElement('div');
  document.body.appendChild(target);
  const root = createRoot(target);
  const run = vi.fn();
  const setItems = (include: boolean) => root.render(<CommandPalette open onClose={() => undefined}
    items={include ? [{ id: 'ann', label: 'Ann', kind: 'Chat', run }] : []} />);
  try {
    await test(setItems, run);
  } finally {
    act(() => root.unmount());
    target.remove();
  }
}

const input = () => document.querySelector<HTMLInputElement>('.palette-input')!;
const key = (name: string, isComposing = false) => act(() => {
  input().dispatchEvent(new KeyboardEvent('keydown', { key: name, bubbles: true, isComposing }));
});

it('does not execute a palette command when Enter confirms an input-method word', async () => {
  await withPalette(async (setItems, run) => {
    act(() => setItems(true));
    key('Enter', true);
    expect(run).not.toHaveBeenCalled();
    key('Enter');
    expect(run).toHaveBeenCalledOnce();
  });
});

it('does not open an option on right press or before a primary click completes', async () => {
  await withPalette(async (setItems, run) => {
    act(() => setItems(true));
    const option = document.querySelector<HTMLElement>('[role=option]')!;
    act(() => {
      option.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, button: 2 }));
      option.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, button: 0 }));
    });
    expect(run).not.toHaveBeenCalled();
    act(() => option.click());
    expect(run).toHaveBeenCalledOnce();
  });
});

it('selects the first result when options return after navigating an empty list', async () => {
  await withPalette(async (setItems, run) => {
    act(() => setItems(false));
    key('ArrowDown');
    act(() => setItems(true));
    expect(input().getAttribute('aria-activedescendant')).toBe('pal-ann');
    key('Enter');
    expect(run).toHaveBeenCalledOnce();
  });
});
