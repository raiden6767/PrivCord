import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';

const OUT = new URL('../src/changelog.json', import.meta.url);
const ROOT = new URL('../../', import.meta.url);
const REQUIRE_NOTES_AFTER = 'e80e51e211b2071c5a18082858f3e54605c968b3';
const check = process.env.GITHUB_ACTIONS === 'true' || process.argv.includes('--check');
// Existing notes can use a short commit ID. New commits can name a note with a Changelog-Note trailer.
const notes = JSON.parse(readFileSync(new URL('./changelog-notes.json', import.meta.url), 'utf8'));

const git = (...args) => execFileSync('git', args, { encoding: 'utf8', cwd: ROOT });
const affectsPublicProduct = (path) =>
  /^(?:apps\/android\/app\/src\/main\/|apps\/desktop\/(?:src\/|src-tauri\/(?:src|capabilities)\/)|crates\/privcord-[^/]+\/src\/|site\/(?:src\/|public\/|index\.html$))/.test(path) &&
  !/(?:\/tests?\/|\/fixtures?\/|\.test\.[jt]sx?$)/.test(path);

let history;
try {
  history = git('log', '--first-parent',
    '--format=%H%x09%cI%x09%(trailers:key=Changelog-Note,valueonly,unfold=true,separator=%x2C)%x09%(trailers:key=Changelog-Maintenance,valueonly,unfold=true,separator=%x2C)');
} catch (error) {
  if (check) throw error;
  // A source archive may already include a generated copy.
}

if (history) {
  const revisions = history.trimEnd().split('\n').map((line) => line.split('\t'));
  const start = revisions.findIndex(([sha]) => sha === REQUIRE_NOTES_AFTER);
  if (check && start < 0) throw new Error('The changelog check needs the full first-parent Git history.');
  const missing = [];
  const entries = revisions.flatMap(([commit, date, trailer, maintenance], index) => {
    const when = new Date(date).toISOString();
    const keys = trailer ? trailer.split(',').map((key) => key.trim()) : [];
    const commitNotes = keys.length ? keys.flatMap((key) => {
      if (!Object.hasOwn(notes, key)) throw new Error(`Unknown changelog note "${key}" on ${commit.slice(0, 7)}`);
      return notes[key];
    }) : notes[commit.slice(0, 7)];
    if (!commitNotes?.length) {
      if (check && index < start && !maintenance?.trim() &&
          git('diff', '--no-renames', '--name-only', '-z', `${commit}^1`, commit).split('\0').some(affectsPublicProduct)) {
        missing.push(commit.slice(0, 7));
      }
      return [{ id: commit, date: when, areas: [], maintenance: true }];
    }
    if (check && index < start && !commitNotes.every((note) =>
      [note.title, note.changed, note.why].every((wording) => typeof wording === 'string' && wording.trim()) &&
      Array.isArray(note.areas) && note.areas.length > 0)) {
      throw new Error(`Incomplete changelog note for ${commit.slice(0, 7)}. Include a title, platform labels, what changed, and why.`);
    }
    return commitNotes.map((note, i) => ({ ...note, id: `${commit}-${i}`, date: when }));
  });
  if (missing.length) {
    throw new Error(`Changelog notes missing for ${missing.join(', ')}. Add public notes in site/scripts/changelog-notes.json with a Changelog-Note trailer or the commit's short ID. Internal-only changes can use Changelog-Maintenance with a reason.`);
  }
  writeFileSync(OUT, `${JSON.stringify({ entries }, null, 1)}\n`);
  console.log(`changelog: ${entries.length} history records`);
} else if (!existsSync(OUT)) {
  writeFileSync(OUT, '{"entries":[]}\n');
}
