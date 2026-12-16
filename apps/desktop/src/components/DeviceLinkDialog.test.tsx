// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { DeviceLinkDialog } from './DeviceLinkDialog';
import type { ChatEngineApi } from '../lib/engineApi';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
});

function deferred<T>() {
  let resolve!: (v: T) => void;
  const promise = new Promise<T>((r) => { resolve = r; });
  return { promise, resolve };
}

describe('DeviceLinkDialog', () => {
  it('ends a link whose code arrives after the dialog was closed, but not one a reopened dialog uses', async () => {
    const starts = [deferred<string>(), deferred<string>()];
    let n = 0;
    const engine = {
      startDeviceLink: vi.fn(() => starts[n++]!.promise),
      cancelDeviceLink: vi.fn(),
    } as unknown as ChatEngineApi;
    const host = document.createElement('div');
    document.body.appendChild(host);
    root = createRoot(host);
    const r = root;
    const render = (open: boolean) => act(async () => r.render(<DeviceLinkDialog open={open} mode="host" engine={engine} state={null} onClose={() => undefined} />));

    await render(true);
    await render(false);
    await act(async () => starts[0]!.resolve('OLD-CODE'));
    expect(engine.cancelDeviceLink).toHaveBeenCalledTimes(1);

    await render(true);
    await act(async () => starts[1]!.resolve('NEW-CODE'));
    expect(engine.cancelDeviceLink).toHaveBeenCalledTimes(1);
    expect(document.body.textContent).toContain('NEW-CODE');
  });
});
