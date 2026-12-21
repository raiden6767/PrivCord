// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { MAX_FILE_BYTES } from '@duochat/protocol';
import { DropSendDialog } from './DropSendDialog';
import { baseState, contact, fakeEngine } from '../test/fakeEngine';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it('sends none of the dropped files when one of them is too big, so a retry sends nothing twice', async () => {
  const state = baseState({ contacts: [contact('ann', 'Ann')] });
  const engine = fakeEngine(state);
  const sendFile = vi.spyOn(engine, 'sendFile');
  const small = new File(['hi'], 'small.txt');
  const huge = { name: 'huge.bin', size: MAX_FILE_BYTES + 1, type: '', arrayBuffer: async () => new ArrayBuffer(0) } as File;
  const host = document.createElement('div');
  document.body.appendChild(host);
  const root = createRoot(host);
  await act(async () => root.render(
    <DropSendDialog files={[small, huge]} state={state} engine={{ ...engine, sendBigFile: undefined }} onClose={() => undefined} onSent={() => undefined} />,
  ));
  const row = Array.from(document.querySelectorAll<HTMLButtonElement>('.drop-send-row')).find((b) => b.textContent?.includes('Ann'))!;
  await act(async () => row.click());
  expect(sendFile).not.toHaveBeenCalled();
  expect(document.body.textContent).toContain('huge.bin: files can be at most');
  act(() => root.unmount());
  document.body.replaceChildren();
});

it('retries only the remaining files after one succeeded and another failed', async () => {
  const state = baseState({ contacts: [contact('ann', 'Ann'), contact('ben', 'Ben')] });
  let failures = 0;
  const engine = fakeEngine(state, {
    sendFile: async (_id: string, file: { name: string }) =>
      file.name === 'second.txt' && failures++ === 0 ? { ok: false, error: 'Network unavailable' } : { ok: true },
  });
  const host = document.createElement('div');
  document.body.appendChild(host);
  const root = createRoot(host);
  const onSent = vi.fn();
  const row = (name: string) => Array.from(document.querySelectorAll<HTMLButtonElement>('.drop-send-row')).find((b) => b.textContent?.includes(name))!;
  try {
    await act(async () => root.render(
      <DropSendDialog files={[new File(['first'], 'first.txt'), new File(['second'], 'second.txt')]} state={state}
        engine={engine} onClose={() => undefined} onSent={onSent} />,
    ));
    await act(async () => row('Ann').click());
    expect(document.querySelector('[role=alert]')?.textContent).toContain('Network unavailable');
    expect(onSent).not.toHaveBeenCalled();
    expect.soft(row('Ben').disabled).toBe(true);
    await act(async () => row('Ann').click());
    expect(engine.calls.sendFile?.mock.calls.map(([id, file]) => [id, file.name])).toEqual([
      ['ann', 'first.txt'], ['ann', 'second.txt'], ['ann', 'second.txt'],
    ]);
    expect(onSent).toHaveBeenCalledExactlyOnceWith('ann');
  } finally {
    act(() => root.unmount());
    host.remove();
  }
});
