import {
  isPermissionGranted,
  requestPermission,
  sendNotification,
} from '@tauri-apps/plugin-notification';
import { isTauri } from '../config';
import { loadSettings } from './settings';

function preview(text: string): string {
  const single = text.replace(/\s+/g, ' ').trim();
  return single.length > 140 ? `${single.slice(0, 137)}…` : single;
}

/**
 * Windows gives the page no click event for a notification. Clicking one brings the window to the front, so the chat
 * that notified last is remembered for a short while and opened when the window next gains focus.
 */
const OPEN_WINDOW_MS = 30_000;
let lastNotified: { conversation: string; at: number } | null = null;

export function takeRecentNotified(now = Date.now()): string | null {
  const recent = lastNotified && now >= lastNotified.at && now - lastNotified.at <= OPEN_WINDOW_MS ? lastNotified.conversation : null;
  lastNotified = null;
  return recent;
}

/**
 * Catching up after being offline hands over many messages at once. The first few get a notification each; the rest of
 * that burst are folded into one "more messages" notice instead of flooding the desktop.
 */
const BURST_MAX = 3;
const BURST_MS = 10_000;
let burst: { start: number; count: number } = { start: 0, count: 0 };

/** 'show' for one of the first few, 'summary' for the one that stands in for the rest, 'skip' after that. */
export function burstAction(now = Date.now()): 'show' | 'summary' | 'skip' {
  if (now < burst.start || now - burst.start > BURST_MS) burst = { start: now, count: 0 };
  burst.count += 1;
  if (burst.count <= BURST_MAX) return 'show';
  return burst.count === BURST_MAX + 1 ? 'summary' : 'skip';
}

export async function ensureNotificationPermission(): Promise<boolean> {
  if (isTauri()) {
    if (await isPermissionGranted()) return true;
    return (await requestPermission()) === 'granted';
  }
  if (!('Notification' in window)) return false;
  if (Notification.permission === 'granted') return true;
  if (Notification.permission === 'denied') return false;
  return (await Notification.requestPermission()) === 'granted';
}

export async function notifyIncoming(
  message: { text: string; messageId: string; conversationId?: string },
  title: string,
  silent = false,
): Promise<void> {
  if (!loadSettings().notificationsEnabled) return;
  if (document.visibilityState === 'visible' && document.hasFocus()) return;
  const granted = await ensureNotificationPermission().catch(() => false);
  if (!granted) return;
  const settings = loadSettings();
  if (!settings.notificationsEnabled || (document.visibilityState === 'visible' && document.hasFocus())) return;
  const action = burstAction();
  if (action === 'skip') return;
  if (action === 'summary') {
    title = 'PrivCord';
    message = { ...message, text: 'More new messages. Open PrivCord to read them.' };
  }
  const body = action === 'summary' ? message.text : settings.notificationPreviews ? preview(message.text) : 'Open PrivCord to read it.';
  try {
    if (message.conversationId) lastNotified = { conversation: message.conversationId, at: Date.now() };
    if (isTauri()) {
      if (/\bWindows\b/i.test(globalThis.navigator?.userAgent ?? '')) {
        // notify-rust emits <audio silent="true"> on Windows unless a recognized sound is supplied.
        sendNotification({ title, body, ...(silent ? {} : { sound: 'Default' }) });
      } else {
        sendNotification({ title, body, ...(silent ? { silent: true, sound: 'none' } : {}) });
      }
    } else {
      new Notification(title, { body, silent, tag: `duochat-${message.messageId}` });
    }
  } catch {
    // Notifications are best-effort.
  }
}
