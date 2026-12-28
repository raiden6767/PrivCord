/**
 * Contracts between the Rust engine and the screens that talk to it. Several fixed bugs were two sides drifting apart
 * (a stage one side emits and the other never shows; a command one side calls and the other renamed). These read the
 * sources and fail when they drift, so the next one is caught in CI instead of on a device.
 */
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { MAX_LIVE_LINKS, MIN_BACKUP_PASSPHRASE } from './limits';

const root = join(__dirname, '../../../..');

function files(dir: string, ext: string, out: string[] = []): string[] {
  for (const name of readdirSync(dir)) {
    if (name === 'node_modules' || name === 'target' || name === 'build') continue;
    const p = join(dir, name);
    if (statSync(p).isDirectory()) files(p, ext, out);
    else if (p.endsWith(ext)) out.push(p);
  }
  return out;
}
const text = (paths: string[]) => paths.map((p) => readFileSync(p, 'utf8')).join('\n');

describe('engine and screens agree', () => {
  const rust = text(files(join(root, 'crates'), '.rs')) + text(files(join(root, 'apps/desktop/src-tauri/src'), '.rs'));

  it('both message menus call the guarded send cancellation actions', () => {
    expect(text([join(root, 'apps/desktop/src/components/ChatLayout.tsx')])).toContain("'cancel_queued_send'");
    expect(text([join(root, 'apps/android/app/src/main/java/com/duochat/app/ui/ChatScreen.kt')])).toContain('"cancel_queued_send"');
    expect(text([join(root, 'crates/privcord-engine/src/core/chat_tools.rs')])).toContain('"cancel_queued_send" =>');
    expect(text([join(root, 'apps/desktop/src/components/ChatLayout.tsx')])).toContain("'stop_file_send'");
    expect(text([join(root, 'apps/android/app/src/main/java/com/duochat/app/ui/ChatScreen.kt')])).toContain('"stop_file_send"');
    expect(text([join(root, 'crates/privcord-engine/src/core/chat_tools.rs')])).toContain('"stop_file_send" =>');
  });

  it('both apps wait through a relay retry and the reply delay', () => {
    const sync = text([join(root, 'crates/privcord-engine/src/core/sync.rs')]);
    const retry = Number(sync.match(/HELLO_WITH_GAPS_MS: i64 = (\d+) \* 1000/)?.[1]) * 1000;
    const screens = [
      'apps/desktop/src/components/SettingsDialog.tsx',
      'apps/android/app/src/main/java/com/duochat/app/ui/DeviceLink.kt',
    ];
    for (const path of screens) {
      const source = text([join(root, path)]);
      const timeout = source.match(/SYNC_CONFIRMATION_TIMEOUT_MS = ([0-9_]+)/)?.[1];
      expect(Number(timeout?.replaceAll('_', '')), path).toBeGreaterThanOrEqual(retry + 10_000);
    }
  });

  it('every device-link stage the engine can report is handled by both the desktop and the Android screen', () => {
    const engine = text(files(join(root, 'crates/privcord-engine/src'), '.rs'));
    const stages = new Set<string>();
    for (const m of engine.matchAll(/stage:\s*"([a-z-]+)"/g)) stages.add(m[1] as string);
    for (const m of engine.matchAll(/end_link\([^,]+,\s*"([a-z-]+)"/g)) stages.add(m[1] as string);
    expect(stages.size).toBeGreaterThan(4);
    const desktop = text([join(root, 'apps/desktop/src/components/DeviceLinkDialog.tsx')]);
    const android = text([join(root, 'apps/android/app/src/main/java/com/duochat/app/ui/DeviceLink.kt')]);
    for (const stage of stages) {
      expect(desktop, `desktop does not handle link stage "${stage}"`).toMatch(new RegExp(`['"]${stage}['"]`));
      expect(android, `Android does not handle link stage "${stage}"`).toContain(`"${stage}"`);
    }
  });

  it('the Settings sections both apps share keep the same names', () => {
    const desktop = text([join(root, 'apps/desktop/src/components/SettingsDialog.tsx')]);
    const android = text([join(root, 'apps/android/app/src/main/java/com/duochat/app/ui/SettingsDialog.kt')]);
    for (const name of ['Profile', 'Appearance', 'Notifications', 'Backup', 'Linked devices', 'Privacy and data', 'About and updates', 'Connection', 'Diagnostics and storage']) {
      expect(desktop, `desktop has no "${name}" section`).toContain(`label: '${name}'`);
      expect(android, `Android has no "${name}" section`).toContain(`"${name}"`);
    }
  });

  it('the chat list filters and the "start something" choices follow each platform’s chat layout', () => {
    const tsx = text([join(root, 'apps/desktop/src/components/FilterPills.tsx')]);
    const kt = text([join(root, 'apps/android/app/src/main/java/com/duochat/app/ui/HomeScreen.kt')]);
    const desktop = [...tsx.matchAll(/label: '([^']+)'/g)].map((x) => x[1]);
    const android = [...kt.matchAll(/^private enum class Filter\(val label: String\) \{ (.*) \}/gm)]
      .flatMap((x) => [...(x[1] ?? '').matchAll(/\("([^"]+)"\)/g)].map((y) => y[1]));
    expect(desktop).toEqual(['All', 'Unread', 'People', 'Groups']);
    expect(android).toEqual(['All PrivCord', 'Unread', 'People', 'Groups']);
    const networkTabs = kt.match(/internal enum class ChatNetwork[^{]*\{([^}]+)\}/)?.[1] ?? '';
    expect([...networkTabs.matchAll(/\("([^"]+)"\)/g)].map((match) => match[1])).toEqual([
      'PrivCord', 'BitChat', 'Matrix',
    ]);
    const menu = text([join(root, 'apps/desktop/src/components/ChatLayout.tsx')]);
    for (const label of ['Add a friend', 'New group', 'Public channels']) {
      expect(menu, `desktop is missing "${label}"`).toContain(`<strong>${label}</strong>`);
      expect(kt, `Android is missing "${label}"`).toContain(`"${label}"`);
    }
  });

  it('Add a friend uses the same headings and invite sentence on the desktop and on Android', () => {
    const tsx = text([join(root, 'apps/desktop/src/components/AddFriendDialog.tsx')]);
    const kt = text([join(root, 'apps/android/app/src/main/java/com/duochat/app/ui/AddFriendScreen.kt')]);
    for (const phrase of ['My invite', 'Their invite', 'Your invite holds only your public identity. It is safe to send in any app.', 'Valid for 15 minutes']) {
      expect(tsx, `desktop is missing "${phrase}"`).toContain(phrase);
      expect(kt, `Android is missing "${phrase}"`).toContain(phrase);
    }
  });

  it('the chat screens agree on manual retry labels and empty states', () => {
    const ui = join(root, 'apps/android/app/src/main/java/com/duochat/app/ui');
    const kt = text([join(ui, 'ChatScreen.kt'), join(ui, 'HomeScreen.kt')]);
    const tsx = text(['MessageList.tsx', 'ChatLayout.tsx'].map((f) => join(root, 'apps/desktop/src/components', f)));
    for (const phrase of ['Not delivered · Retry', 'Expired · Retry', 'Stopped · Retry', 'No messages yet', 'Nothing matches', 'Send a message to start the conversation.']) {
      expect(tsx, `desktop is missing "${phrase}"`).toContain(phrase);
      expect(kt, `Android is missing "${phrase}"`).toContain(phrase);
    }
  });

  it('the connection stage says the same words on the desktop and on Android', () => {
    const phrases = (src: string, quote: RegExp) =>
      new Set([...src.matchAll(quote)].map((m) => ((m[1] ?? m[2] ?? m[3]) as string).replace(/\$\{name\}|\$name/g, 'NAME')).filter((t) => t.length > 12));
    const desktop = phrases(text([join(root, 'apps/desktop/src/lib/connectionStage.ts')]), /`([^`\n]+)`|'([^'\n]+)'|"([^"\n]+)"/g);
    const android = phrases(text([join(root, 'apps/android/app/src/main/java/com/duochat/app/data/ConnectionStage.kt')]), /"([^"\n]+)"/g);
    expect(desktop.size).toBeGreaterThan(6);
    for (const phrase of desktop) {
      if (phrase.startsWith('./') || phrase.includes('Mirrors')) continue;
      expect(android.has(phrase), `Android connection stage is missing: ${phrase}`).toBe(true);
    }
  });

  it('the first-run screens of both apps say the same things', () => {
    const desktop = text([join(root, 'apps/desktop/src/components/FirstRun.tsx')]);
    const android = text([join(root, 'apps/android/app/src/main/java/com/duochat/app/ui/Onboarding.kt')]);
    for (const phrase of [
      'Talk to your people.',
      'Nobody in between.',
      'I already have my twelve words',
      'I have written them down',
      'Check you wrote them right.',
      'Type two of your words from the paper. This is the only check; we cannot show them again.',
    ]) {
      expect(desktop, `desktop first run lost: ${phrase}`).toContain(phrase);
      expect(android, `Android first run does not say: ${phrase}`).toContain(phrase);
    }
  });

  it('every engine or Tauri command the desktop app calls exists in Rust', () => {
    const src = text(files(join(root, 'apps/desktop/src/lib'), '.ts').filter((p) => !p.endsWith('.test.ts')));
    const names = new Set<string>();
    for (const m of src.matchAll(/\b(?:call|invoke|snapshot)(?:<[^>(]*>)?\(\s*'([a-z_]+)'/g)) names.add(m[1] as string);
    expect(names.size).toBeGreaterThan(30);
    expect(names).toContain('chat_refresh');
    expect(names).toContain('send_recipients');
    for (const name of names) {
      const known = rust.includes(`"${name}"`) || new RegExp(`fn ${name}\\s*[(<]`).test(rust);
      expect(known, `the desktop app calls "${name}" but nothing in Rust defines it`).toBe(true);
    }
  });

  it('every error the Android screens put in words is also in words on the desktop (the two tables must not drift)', () => {
    const android = text([join(root, 'apps/android/app/src/main/java/com/duochat/app/rustcore/RustChatEngine.kt')]);
    const desktop = text([join(root, 'apps/desktop/src/lib/hosted/hostedEngine.ts')]);
    const mapped = new Set<string>();
    for (const m of android.matchAll(/FfiException\.([A-Za-z]+) -> "/g)) mapped.add(m[1] as string);
    expect(mapped.size).toBeGreaterThan(10);
    const table = new Set<string>();
    for (const m of desktop.matchAll(/\['([A-Za-z]+)',/g)) table.add(m[1] as string);
    for (const code of mapped) expect(table.has(code), `Android says "${code}" in words but the desktop shows the raw code`).toBe(true);
    // The ones a person meets while unlinking a device.
    for (const code of ['InvalidPhrase', 'UnknownDevice', 'NeedsAccountKey']) {
      expect(table.has(code), `desktop has no words for ${code}`).toBe(true);
    }
  });

  it('the connection limit the screens state is the one the engine enforces', () => {
    const m = /pub const MAX_LINKS: usize = (\d+);/.exec(rust);
    expect(m, 'MAX_LINKS not found in Rust').not.toBeNull();
    expect(MAX_LIVE_LINKS).toBe(Number(m?.[1]));
    const android = text([join(root, 'apps/android/app/src/main/java/com/duochat/app/ui/SettingsDialog.kt')]);
    expect(android, 'the Android text says a different number of friends').toContain(`at most ${m?.[1]} friends`);
  });

  it('the TypeScript copies of the engine texts (browser development) say what the engine says', () => {
    const engine = text([join(root, 'crates/privcord-engine/src/insights.rs')]);
    for (const file of ['lib/networkHosts.ts', 'lib/privacyCheckup.ts']) {
      const src = text([join(root, 'apps/desktop/src', file)]);
      // Sentences long enough to be user text, in single or double quotes.
      const sentences = [...src.matchAll(/'([^'\n]{40,})'/g)].map((m) => m[1] as string).filter((s) => /^[A-Z]/.test(s) && /[a-z] [a-z]/.test(s) && !s.includes('${'));
      expect(sentences.length, `no sentences found in ${file}`).toBeGreaterThan(3);
      for (const s of sentences) expect(engine, `${file} has text the engine does not: "${s}"`).toContain(s);
    }
  });

  it('the credits and licence are the same in docs/about.json, the Android app and the LICENSE file', () => {
    const about = JSON.parse(text([join(root, 'docs/about.json')])) as Record<string, string>;
    const kt = text([join(root, 'apps/android/app/src/main/java/com/duochat/app/AppConfig.kt')]);
    expect(about.author).toBe('raiden6767 and despedbeing');
    const site = text([join(root, 'site/src/Pages.jsx')]);
    expect(site).toContain('https://github.com/raiden6767');
    expect(site).toContain('https://github.com/despedbeing');
    expect(kt).toContain(`CREATED_BY = "${about.author}"`);
    expect(kt).toContain(`LICENSE_SHORT = "${about.licenseShort}"`);
    expect(text([join(root, 'LICENSE')]).split('\n')[0]).toContain(about.licenseName);
    // The pages must not type these in again.
    const desktop = text([join(root, 'apps/desktop/src/components/SettingsDialog.tsx')]);
    const android = text([join(root, 'apps/android/app/src/main/java/com/duochat/app/ui/SettingsDialog.kt')]);
    for (const value of [about.author, about.authorLink, about.licenseName]) {
      expect(desktop, `desktop settings types in "${value}"`).not.toContain(value);
      expect(android, `Android settings types in "${value}"`).not.toContain(value);
    }
  });

  it('numbers the settings text states (days, hours, minutes, megabytes, characters) are the engine\'s own values', () => {
    // Reads `const NAME: type = 7 * 24 * 3600;` from the Rust sources (products of plain numbers only).
    const rustConst = (name: string): number => {
      const m = new RegExp(`const ${name}: [a-z0-9]+ = ([0-9_]+(?: \\* [0-9_]+)*);`).exec(rust);
      expect(m, `${name} not found in Rust`).not.toBeNull();
      return (m?.[1] ?? '').split('*').reduce((n, part) => n * Number(part.replace(/_/g, '')), 1);
    };
    const kt = (f: string) => text([join(root, 'apps/android/app/src/main/java/com/duochat/app', f)]);
    const tsx = (f: string) => text([join(root, 'apps/desktop/src/components', f)]);
    const DAY = 24 * 3600;
    const relayDays = rustConst('RELAY_TTL_SEC') / DAY;
    expect(kt('ui/SettingsDialog.kt'), 'Android says a different relay wait').toContain(`${relayDays} days`);
    const staleDays = rustConst('STALE_AFTER_MS') / (DAY * 1000);
    expect(kt('ui/DeviceLink.kt')).toContain(`${staleDays} days`);
    expect(tsx('DeviceRow.tsx')).toContain(`${staleDays} days`);
    expect(text([join(root, 'crates/privcord-engine/src/insights.rs')])).toContain(`${staleDays} days`);
    const removeHours = rustConst('REMOVE_AFTER_MS') / (3600 * 1000);
    expect(kt('ui/DeviceLink.kt')).toContain(`${removeHours} hours`);
    expect(tsx('DeviceRow.tsx')).toContain(`${removeHours} hours`);
    expect(rustConst('LINK_TTL_MS')).toBe(10 * 60 * 1000);
    expect(kt('ui/DeviceLink.kt')).toContain('ten minutes');
    expect(tsx('DeviceLinkDialog.tsx')).toContain('ten minutes');
    expect(rustConst('BACKUP_FILE_BUDGET')).toBe(50 * 1024 * 1024);
    expect(kt('ui/BackupSection.kt')).toContain('50 MB');
    const minPass = Number(/pub const BACKUP_MIN_PASSPHRASE: usize = (\d+);/.exec(rust)?.[1]);
    expect(MIN_BACKUP_PASSPHRASE).toBe(minPass);
    expect(kt('ui/BackupSection.kt')).toContain(`MIN_PASS = ${minPass}`);
  });
});
