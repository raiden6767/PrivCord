// @vitest-environment happy-dom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import { Composer } from './Composer';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

afterEach(() => {
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

it.each(['constructor', 'start'] as const)('releases the mic and permits retry when recorder %s fails', async (failure) => {
  vi.useFakeTimers();
  const releaseFirst = vi.fn();
  const releaseSecond = vi.fn();
  const device = (stop: () => void) => ({ getTracks: () => [{ stop }] });
  const original = Object.getOwnPropertyDescriptor(navigator, 'mediaDevices');
  const getUserMedia = vi.fn()
    .mockResolvedValueOnce(device(releaseFirst))
    .mockResolvedValueOnce(device(releaseSecond));
  Object.defineProperty(navigator, 'mediaDevices', { configurable: true, value: { getUserMedia } });
  let attempts = 0;
  class FakeRecorder {
    static isTypeSupported() { return false; }
    onstop?: () => void;
    private readonly first = ++attempts === 1;
    state = 'inactive';
    constructor() {
      if (this.first && failure === 'constructor') throw new Error('encoder unavailable');
    }
    start() {
      if (this.first && failure === 'start') throw new Error('device busy');
      this.state = 'recording';
    }
    stop() {
      if (this.state === 'inactive') throw new Error('recorder is inactive');
      this.state = 'inactive';
      this.onstop?.();
    }
  }
  vi.stubGlobal('MediaRecorder', FakeRecorder);
  const host = document.createElement('div');
  document.body.appendChild(host);
  const root = createRoot(host);
  const onSendFile = vi.fn(async () => ({ ok: true as const }));
  const click = async (label: string) => {
    await act(async () => host.querySelector<HTMLButtonElement>(`[aria-label="${label}"]`)!.click());
  };
  try {
    act(() => root.render(<Composer
      onSend={async () => ({ ok: true })} onSendFile={onSendFile}
      disabled={false} placeholder="" reply={null} onCancelReply={() => undefined}
    />));
    await click('Record a voice note');
    expect(host.querySelector('[role=alert]')?.textContent).toContain('microphone');
    expect(releaseFirst).toHaveBeenCalledOnce();
    expect(vi.getTimerCount()).toBe(0);
    await click('Record a voice note');
    expect(getUserMedia).toHaveBeenCalledTimes(2);
    expect(host.querySelector('[role=alert]')).toBeNull();
    await click('Cancel the voice note');
    expect(releaseSecond).toHaveBeenCalledOnce();
    expect(onSendFile).not.toHaveBeenCalled();
    expect(vi.getTimerCount()).toBe(0);
  } finally {
    try { act(() => root.unmount()); }
    finally {
      host.remove();
      if (original) Object.defineProperty(navigator, 'mediaDevices', original);
      else Reflect.deleteProperty(navigator, 'mediaDevices');
    }
  }
});
