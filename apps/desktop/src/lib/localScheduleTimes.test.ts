import { afterAll, beforeAll, expect, it } from 'vitest';
import { localScheduleTimes } from './localScheduleTimes';

const initialZone = process.env.TZ;
beforeAll(() => { process.env.TZ = 'America/New_York'; });
afterAll(() => {
  if (initialZone === undefined) delete process.env.TZ;
  else process.env.TZ = initialZone;
});

it.each([
  ['2026-03-07T20:00:00-05:00', '2026-03-08T08:00:00-04:00'],
  ['2026-10-31T20:00:00-04:00', '2026-11-01T08:00:00-05:00'],
])('keeps tomorrow morning at 8 local across the change after %s', (today, tomorrow) => {
  const choices = localScheduleTimes(new Date(today));
  expect(choices.find((choice) => choice.label === 'Tomorrow morning')?.at).toBe(Date.parse(tomorrow));
});

it('preserves the elapsed offset of In an hour across a clock change', () => {
  const now = new Date('2026-03-08T01:57:25-05:00');
  expect(localScheduleTimes(now)[0]?.at).toBe(Date.parse('2026-03-08T04:00:00-04:00'));
});
