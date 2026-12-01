import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';

const OUT = new URL('../src/changelog.json', import.meta.url);
// Add reader-facing notes under the short commit ID. A single update can have several notes.
const notes = JSON.parse(readFileSync(new URL('./changelog-notes.json', import.meta.url), 'utf8'));

let history;
try {
  history = execFileSync('git', ['log', '--first-parent', '--format=%H %cI'], {
    encoding: 'utf8',
    cwd: new URL('.', import.meta.url),
  });
} catch {
  // A source archive may already include a generated copy.
}

if (history) {
  const entries = history.trim().split('\n').flatMap((line) => {
    const [commit, date] = line.split(' ');
    const when = new Date(date).toISOString();
    const commitNotes = notes[commit.slice(0, 7)];
    if (!commitNotes) return [{ id: commit, date: when, areas: [], maintenance: true }];
    return commitNotes.map((note, i) => ({ ...note, id: `${commit}-${i}`, date: when }));
  });
  writeFileSync(OUT, `${JSON.stringify({ entries }, null, 1)}\n`);
  console.log(`changelog: ${entries.length} history records`);
} else if (!existsSync(OUT)) {
  writeFileSync(OUT, '{"entries":[]}\n');
}
