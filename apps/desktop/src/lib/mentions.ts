type Member = { uid: string; name: string };
export type MentionChoice = { uid: string; label: string };

const marker = /@\[([^\]\r\n]+)\]\(([a-f0-9]{64})\)/g;

export function mentionChoices(members: Member[]): MentionChoice[] {
  const labels = members.filter(({ uid }) => /^[a-f0-9]{64}$/.test(uid)).map(({ uid, name }) => ({
    uid, label: Array.from(name.replace(/[\[\]\r\n]/g, ' ').trim()).slice(0, 48).join('') || 'Member',
  }));
  return labels.map((item) => ({
    ...item,
    label: labels.filter(({ label }) => label === item.label).length > 1
      ? `${item.label} #${item.uid.slice(0, 8)}` : item.label,
  }));
}

export function encodeMentions(text: string, choices: MentionChoice[]): string {
  if (!text.includes('@') || choices.length === 0) return text;
  const byLabel = new Map(choices.map((choice) => [choice.label, choice.uid]));
  const alternatives = [...byLabel.keys()].sort((a, b) => b.length - a.length)
    .map((label) => label.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'));
  const pattern = new RegExp(`(^|[^\\p{L}\\p{N}_@])@(${alternatives.join('|')})(?![\\p{L}\\p{N}_])`, 'gu');
  return text.replace(pattern, (_, boundary: string, label: string) => `${boundary}@[${label}](${byLabel.get(label)})`);
}

export function displayMentions(text: string, own?: string): { text: string; mentionsMe: boolean } {
  let mentionsMe = false;
  const display = text.replace(marker, (_, name: string, uid: string) => {
    mentionsMe ||= uid === own;
    return `@${name}`;
  });
  return { text: display, mentionsMe };
}
