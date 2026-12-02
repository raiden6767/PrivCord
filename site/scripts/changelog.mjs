import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';

const OUT = new URL('../src/changelog.json', import.meta.url);
// Existing notes can use a short commit ID. New commits can name a note with a Changelog-Note trailer.
const notes = JSON.parse(readFileSync(new URL('./changelog-notes.json', import.meta.url), 'utf8'));

let history;
try {
  history = execFileSync('git', ['log', '--first-parent',
    '--format=%H%x09%cI%x09%(trailers:key=Changelog-Note,valueonly,unfold=true,separator=%x2C)'], {
    encoding: 'utf8',
    cwd: new URL('.', import.meta.url),
  });
} catch {
  // A source archive may already include a generated copy.
}

if (history) {
  const entries = history.trimEnd().split('\n').flatMap((line) => {
    const [commit, date, trailer] = line.split('\t');
    const when = new Date(date).toISOString();
    const keys = trailer ? trailer.split(',').map((key) => key.trim()) : [];
    const commitNotes = keys.length ? keys.flatMap((key) => {
      if (!Object.hasOwn(notes, key)) throw new Error(`Unknown changelog note "${key}" on ${commit.slice(0, 7)}`);
      return notes[key];
    }) : notes[commit.slice(0, 7)];
    if (!commitNotes?.length) return [{ id: commit, date: when, areas: [], maintenance: true }];
    return commitNotes.map((note, i) => ({ ...note, id: `${commit}-${i}`, date: when }));
  });
  writeFileSync(OUT, `${JSON.stringify({ entries }, null, 1)}\n`);
  console.log(`changelog: ${entries.length} history records`);
} else if (!existsSync(OUT)) {
  writeFileSync(OUT, '{"entries":[]}\n');
}
