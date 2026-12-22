// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { PrivacyCheckup } from './PrivacyCheckup';
import { parseSettings } from '../lib/settings';
import { baseState } from '../test/fakeEngine';
import type { ChatEngineApi } from '../lib/engineApi';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const item = { id: 'previews', label: 'Notifications hide message text', hint: 'No previews', ok: true };
function mount() {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const state = baseState();
  return {
    host,
    async render(engine: ChatEngineApi, notificationPreviews: boolean) {
      await act(async () => root.render(<PrivacyCheckup engine={engine} settings={{...parseSettings(null), notificationPreviews}} state={state} go={() => {}} />));
    },
    close() { act(() => root.unmount()); host.remove(); },
  };
}
it('does not display an old successful checkup after a failed settings refresh and offers retry', async () => {
  const v = mount();
  try {
    const insight = vi.fn().mockResolvedValueOnce([item]).mockRejectedValueOnce(new Error('read failed')).mockResolvedValue([{...item, ok: false}]);
    const engine = { insight } as unknown as ChatEngineApi;
    await v.render(engine, false);
    expect(v.host.querySelector('.checkup-list .ok')).not.toBeNull();
    await v.render(engine, true);
    expect(v.host.querySelector('.checkup-list .ok')).toBeNull();
    expect(v.host.textContent).toContain('Could not refresh privacy checkup');
    const retry = Array.from(v.host.querySelectorAll('button')).find(b => b.textContent === 'Retry')!;
    await act(async () => retry.click());
    expect(v.host.querySelector('.checkup-list .todo')).not.toBeNull();
  } finally { v.close(); }
});
it('does not present a zero-item response as a valid checkup score', async () => {
  const v = mount();
  try {
    const engine = { insight: vi.fn().mockResolvedValue([]) } as unknown as ChatEngineApi;
    await v.render(engine, false);
    expect(v.host.textContent).not.toContain('0/0');
    expect(v.host.textContent).toContain('Could not refresh privacy checkup');
  } finally { v.close(); }
});
