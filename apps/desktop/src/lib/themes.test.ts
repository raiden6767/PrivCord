import { describe, expect, it } from 'vitest';
import { THEMES, accentFill, classicTheme, contrast, themeById, themeVars } from './themes';
import { ACCENTS } from './settings';

describe('built-in themes', () => {
  it('has at least ten, with unique ids and names', () => {
    expect(THEMES.length).toBeGreaterThanOrEqual(10);
    expect(new Set(THEMES.map((t) => t.id)).size).toBe(THEMES.length);
    expect(new Set(THEMES.map((t) => t.name)).size).toBe(THEMES.length);
    expect(THEMES.some((t) => t.dark)).toBe(true);
    expect(THEMES.some((t) => !t.dark)).toBe(true);
  });

  it.each(THEMES)('$name: text, muted text and filled buttons are readable', (t) => {
    const v = themeVars(t);
    expect(contrast(t.text, t.bg), 'text on background').toBeGreaterThanOrEqual(7);
    expect(contrast(t.text, t.surface), 'text on surface').toBeGreaterThanOrEqual(7);
    expect(contrast(v['--muted']!, t.bg), 'muted text').toBeGreaterThanOrEqual(3.5);
    expect(contrast(v['--muted']!, t.surface), 'muted on surface').toBeGreaterThanOrEqual(3);
    expect(contrast(v['--on-accent-fill']!, v['--accent-fill']!), 'text on filled accent').toBeGreaterThanOrEqual(4.5);
    // the accent itself (links, icons, focus rings) must stand out from the page
    expect(contrast(t.accent, t.bg), 'accent on background').toBeGreaterThanOrEqual(3);
  });

  it('sets every variable as a plain CSS value', () => {
    for (const t of THEMES) for (const [k, val] of Object.entries(themeVars(t))) {
      expect(k.startsWith('--')).toBe(true);
      expect(val).not.toMatch(/undefined|NaN/);
    }
  });

  it('finds themes by id and darkens only as much as needed', () => {
    expect(themeById('nord')?.name).toBe('Nord');
    expect(themeById('nope')).toBeUndefined();
    expect(accentFill('#000080')).toBe('#000080');
  });
});

describe('every text colour reads on every surface it can sit on', () => {
  const plum = '#7a3e73';
  const all = [...THEMES, classicTheme(true, plum), classicTheme(false, plum)];
  it.each(all.map((t) => [t.name, t] as const))('%s', (_name, t) => {
    const v = themeVars(t);
    const surfaces = [v['--bg']!, v['--surface']!, v['--tonal']!, v['--tonal-strong']!, v['--surface-hover']!, v['--surface-strong']!, v['--bg-elevated']!];
    const failures: string[] = [];
    const check = (label: string, fg: string, bg: string) => {
      const r = contrast(fg, bg);
      if (r < 4.5) failures.push(`${label} ${r.toFixed(2)}`);
    };
    for (const s of surfaces) {
      check(`text on ${s}`, v['--text']!, s);
      check(`text-soft on ${s}`, v['--text-soft']!, s);
      check(`muted on ${s}`, v['--muted']!, s);
      check(`accent text on ${s}`, v['--accent']!, s);
      check(`danger on ${s}`, v['--danger']!, s);
    }
    check('white on accent-fill', '#ffffff', v['--accent-fill']!);
    check('white on accent-fill-strong', '#ffffff', v['--accent-fill-strong']!);
    check('on-ink on ink', v['--on-ink']!, v['--ink']!);
    check('on-apricot on apricot', v['--on-apricot']!, v['--apricot']!);
    check('on-apricot-container', v['--on-apricot-container']!, v['--apricot-container']!);
    check('on-accent-container', v['--on-accent-container']!, v['--accent-container']!);
    expect(failures).toEqual([]);
  });

  it.each(ACCENTS.flatMap((a) => [true, false].map((dark) => [a.name, dark, a.value] as const)))('default look, %s accent (dark: %s): text and fills read', (_n, dark, value) => {
    const t = classicTheme(dark, value);
    const v = themeVars(t);
    expect(contrast(v['--on-accent-fill']!, v['--accent-fill']!)).toBeGreaterThanOrEqual(4.5);
    expect(contrast(v['--accent']!, t.bg)).toBeGreaterThanOrEqual(4.5);
    expect(contrast(v['--on-apricot']!, v['--apricot']!)).toBeGreaterThanOrEqual(4.5);
  });
});
