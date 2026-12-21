const HOUR = 60 * 60 * 1000;
const FIVE_MINUTES = 5 * 60 * 1000;

/** Resolve each choice against the host calendar, not today's UTC offset. */
export function localScheduleTimes(now = new Date()): { label: string; at: number }[] {
  const nextHour = (Math.floor((now.getTime() + HOUR) / FIVE_MINUTES) + 1) * FIVE_MINUTES;
  const evening = new Date(now.getFullYear(), now.getMonth(), now.getDate(), 18).getTime();
  const tomorrow = new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1, 8).getTime();
  return [
    { label: 'In an hour', at: nextHour },
    ...(evening - now.getTime() >= HOUR / 2 ? [{ label: 'This evening', at: evening }] : []),
    { label: 'Tomorrow morning', at: tomorrow },
  ];
}
