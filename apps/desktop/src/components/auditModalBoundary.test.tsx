// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it } from 'vitest';
import { Modal } from './Modal';
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
it('wraps Tab at the last visible control, not a hidden file picker', () => {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  try {
    act(() => root.render(<Modal open title="Change a file" onClose={() => {}}>
      <button type="button">Last visible action</button>
      <input type="file" hidden />
    </Modal>));
    const last = document.querySelector<HTMLButtonElement>('.modal-body button')!;
    act(() => last.focus());
    const tab = new KeyboardEvent('keydown', {key:'Tab', bubbles:true, cancelable:true});
    act(() => last.dispatchEvent(tab));
    expect(tab.defaultPrevented).toBe(true);
    expect(document.activeElement?.getAttribute('aria-label')).toBe('Close dialog');
  } finally {
    act(() => root.unmount());
    host.remove();
  }
});
