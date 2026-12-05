import { expect, test } from 'vitest';
import { displayMentions, encodeMentions, mentionChoices } from './mentions';

test('a readable group mention targets the chosen account even when two names match', () => {
  const first = 'a'.repeat(64);
  const second = 'b'.repeat(64);
  const choices = mentionChoices([{ uid: first, name: 'Alex' }, { uid: second, name: 'Alex' }]);
  const content = encodeMentions('Hi @Alex #bbbbbbbb! my@Alex #bbbbbbbb', choices);
  expect(content).toBe(`Hi @[Alex #bbbbbbbb](${second})! my@Alex #bbbbbbbb`);
  expect(displayMentions(content, first).mentionsMe).toBe(false);
  expect(displayMentions(content, second)).toEqual({ text: 'Hi @Alex #bbbbbbbb! my@Alex #bbbbbbbb', mentionsMe: true });
});
