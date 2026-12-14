// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from 'vitest';
import { sendNotification } from '@tauri-apps/plugin-notification';
import { burstAction, notifyIncoming } from './notifications';

vi.mock('../config', () => ({ isTauri: () => true }));
vi.mock('./settings', () => ({ loadSettings: () => ({ notificationsEnabled: true, notificationPreviews: true }) }));
vi.mock('@tauri-apps/plugin-notification', () => ({
  isPermissionGranted: async () => true,
  requestPermission: async () => 'granted',
  sendNotification: vi.fn(),
}));

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('asks Windows for its default toast sound only when the chat is audible', async () => {
  vi.stubGlobal('navigator', { userAgent: 'Mozilla/5.0 (Windows NT 10.0)' });
  vi.spyOn(document, 'hasFocus').mockReturnValue(false);
  const message = { text: 'Hi', messageId: 'message-1' };
  await notifyIncoming(message, 'Ann');
  await notifyIncoming(message, 'Ann', true);
  expect(sendNotification).toHaveBeenNthCalledWith(1, { title: 'Ann', body: 'Hi', sound: 'Default' });
  expect(sendNotification).toHaveBeenNthCalledWith(2, { title: 'Ann', body: 'Hi' });
});

it('shows the first few notifications of a burst, folds the rest into one, and resets later', () => {
  const t = Date.now() + 60_000;
  expect([1, 2, 3, 4, 5, 6].map(() => burstAction(t))).toEqual(['show', 'show', 'show', 'summary', 'skip', 'skip']);
  expect(burstAction(t + 11_000)).toBe('show');
});
