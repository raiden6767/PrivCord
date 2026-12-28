import type { DeliveryState } from '@duochat/protocol';

export interface DeliveryRow {
  uid: string;
  name: string;
  /** In words: "Read", "Delivered", "On its way", "Waiting for a connection to send", "Could not be sent". */
  status: string;
}

const WORDS: Record<string, string> = {
  queued: 'Waiting for a connection to send',
  sending: 'On its way',
  sent: 'Sent',
  delivered: 'Delivered',
  read: 'Read',
  failed: 'Could not be sent',
  expired: 'Delivery window expired',
  cancelled: 'Sending stopped',
};

export function stateWords(s: DeliveryState | string): string {
  return WORDS[String(s).toLowerCase()] ?? String(s);
}

/** One row per recipient (a direct chat has one). `names` maps a uid to what we call them. */
export function deliveryRows(recipients: Record<string, DeliveryState> | undefined, fallback: DeliveryState, names: (uid: string) => string): DeliveryRow[] {
  const entries = Object.entries(recipients ?? {});
  if (entries.length === 0) return [{ uid: 'direct', name: 'Them', status: stateWords(fallback) }];
  const rows = entries.map(([uid, s]) => ({ uid, name: names(uid), status: stateWords(s) }));
  return rows.map(row => ({ ...row, name: rows.filter(other => other.name === row.name).length > 1
    ? `${row.name} (#${row.uid.slice(0, 12)})` : row.name })).sort((a, b) => a.name.localeCompare(b.name));
}
