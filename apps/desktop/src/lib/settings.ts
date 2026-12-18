import { getSealed, setSealed } from './sealedSettings';
import { DEFAULT_PALETTE, THEMES, classicTheme, themeById, themeVars } from './themes';

export type ThemeMode = 'system' | 'dark' | 'light';

export interface AppSettings {
  theme: ThemeMode;
  accent: string;
  notificationsEnabled: boolean;
  notificationPreviews: boolean;
  /** The unread count in the window title, tray tooltip and taskbar badge (shown to anyone who sees the screen or a recording). */
  showUnreadCount: boolean;
  /** A built-in colour theme (see themes.ts), or 'classic' for the system light/dark look with the accent picker. */
  palette: string;
  /** The name friends see on your invite. */
  displayName: string;
  /**
   * Privacy: stay group-only with people you only meet through a group. You still get their group messages
   * and they get yours, but neither of you can start a direct chat unless you swap invites yourselves.
   */
  groupOnly: boolean;
  /** People you only know from a group may send you a "request to chat" (you decide). */
  acceptRequests: boolean;
  /** Panic wipe: pressing Ctrl+Shift+Backspace three times quickly erases everything on this device, with no questions. */
  panicWipe: boolean;
  /** Look for a new version when the app starts (contacts GitHub; never while Hide my IP or Tor mode is on). */
  updateChecks: boolean;
  /** "Later" on the update prompt: do not ask again before this time (milliseconds since 1970). */
  updateSnoozedUntil: number;
  /** The build "Later" put off: a newer build is offered at once. */
  updateSnoozedFor: number;
}

export const ACCENTS = [
  { name: 'Signal', value: '#ffe500' },
  { name: 'Plum', value: '#7a3e73' },
  { name: 'Pine', value: '#2f6b4f' },
  { name: 'Clay', value: '#b4532a' },
  { name: 'Rose', value: '#b83a5e' },
  { name: 'Slate', value: '#3e4c5e' },
] as const;

const DEFAULTS: AppSettings = {
  theme: 'system',
  accent: ACCENTS[0].value,
  notificationsEnabled: true,
  notificationPreviews: false,
  showUnreadCount: true,
  palette: DEFAULT_PALETTE,
  displayName: '',
  groupOnly: false,
  acceptRequests: true,
  panicWipe: false,
  updateChecks: true,
  updateSnoozedUntil: 0,
  updateSnoozedFor: 0,
};

export function parseSettings(raw: string | null): AppSettings {
  if (!raw) return { ...DEFAULTS };
  try {
    const parsed = JSON.parse(raw) as Partial<AppSettings>;
    return {
      theme:
        parsed.theme === 'dark' || parsed.theme === 'light' || parsed.theme === 'system'
          ? parsed.theme
          : DEFAULTS.theme,
      accent:
        typeof parsed.accent === 'string' && /^#[0-9a-f]{6}$/i.test(parsed.accent)
          ? parsed.accent
          : DEFAULTS.accent,
      notificationsEnabled:
        typeof parsed.notificationsEnabled === 'boolean'
          ? parsed.notificationsEnabled
          : DEFAULTS.notificationsEnabled,
      notificationPreviews:
        typeof parsed.notificationPreviews === 'boolean'
          ? parsed.notificationPreviews
          : DEFAULTS.notificationPreviews,
      showUnreadCount:
        typeof parsed.showUnreadCount === 'boolean' ? parsed.showUnreadCount : DEFAULTS.showUnreadCount,
      palette: typeof parsed.palette === 'string' && (parsed.palette === DEFAULT_PALETTE || themeById(parsed.palette)) ? parsed.palette : DEFAULT_PALETTE,
      acceptRequests: typeof parsed.acceptRequests === 'boolean' ? parsed.acceptRequests : DEFAULTS.acceptRequests,
      groupOnly: typeof parsed.groupOnly === 'boolean' ? parsed.groupOnly : DEFAULTS.groupOnly,
      panicWipe: typeof parsed.panicWipe === 'boolean' ? parsed.panicWipe : DEFAULTS.panicWipe,
      updateChecks: typeof parsed.updateChecks === 'boolean' ? parsed.updateChecks : DEFAULTS.updateChecks,
      updateSnoozedUntil:
        typeof parsed.updateSnoozedUntil === 'number' && Number.isFinite(parsed.updateSnoozedUntil) ? parsed.updateSnoozedUntil : DEFAULTS.updateSnoozedUntil,
      updateSnoozedFor:
        typeof parsed.updateSnoozedFor === 'number' && Number.isFinite(parsed.updateSnoozedFor) ? parsed.updateSnoozedFor : DEFAULTS.updateSnoozedFor,
      displayName:
        typeof parsed.displayName === 'string'
          ? parsed.displayName.trim().slice(0, 40)
          : DEFAULTS.displayName,
    };
  } catch {
    return { ...DEFAULTS };
  }
}

export function loadSettings(): AppSettings {
  return parseSettings(getSealed('settings'));
}

export function saveSettings(settings: AppSettings): void {
  setSealed('settings', JSON.stringify(settings));
  // The shell shows notifications while the window is closed: it needs these choices.
  void import('./network').then((n) => n.pushNativeConfig({ enabled: settings.notificationsEnabled, previews: settings.notificationPreviews }));
}

export function resolvedTheme(mode: ThemeMode): 'dark' | 'light' {
  if (mode === 'system') {
    return window.matchMedia('(prefers-color-scheme: light)').matches
      ? 'light'
      : 'dark';
  }
  return mode;
}

const THEME_VAR_NAMES = Object.keys(themeVars(THEMES[0]!));

export function applySettings(settings: AppSettings): void {
  const root = document.documentElement;
  for (const name of THEME_VAR_NAMES) root.style.removeProperty(name);
  const theme = themeById(settings.palette);
  if (theme) {
    root.dataset.theme = theme.dark ? 'dark' : 'light';
    for (const [name, value] of Object.entries(themeVars(theme))) root.style.setProperty(name, value);
    document.querySelector('meta[name="theme-color"]')?.setAttribute('content', theme.bg);
    return;
  }
  root.dataset.theme = resolvedTheme(settings.theme);
  // The default look goes through the same recipe as the built-in themes, with the accent from the picker.
  const classic = classicTheme(root.dataset.theme === 'dark', settings.accent);
  for (const [name, value] of Object.entries(themeVars(classic))) root.style.setProperty(name, value);
  document.querySelector('meta[name="theme-color"]')?.setAttribute('content', classic.bg);
}

export function hexToRgba(hex: string, alpha: number): string {
  const value = hex.replace('#', '');
  const r = Number.parseInt(value.slice(0, 2), 16);
  const g = Number.parseInt(value.slice(2, 4), 16);
  const b = Number.parseInt(value.slice(4, 6), 16);
  return `rgba(${r}, ${g}, ${b}, ${alpha})`;
}

