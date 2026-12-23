import { describe, expect, it } from 'vitest';
import { deliveryRows, stateWords } from './deliveryDetails';

describe('delivery details', () => {
  it('names each recipient and puts the state in words', () => {
    const rows = deliveryRows({ b: 'delivered' as never, a: 'read' as never }, 'delivered' as never, (u) => (u === 'a' ? 'Ann' : 'Ben'));
    expect(rows).toEqual([{ uid: 'a', name: 'Ann', status: 'Read' }, { uid: 'b', name: 'Ben', status: 'Delivered' }]);
    expect(deliveryRows(undefined, 'queued' as never, () => '?')[0]!.status).toBe('Waiting for a connection to send');
    expect(stateWords('mystery')).toBe('mystery');
    const same = deliveryRows({ a: 'read' as never, b: 'queued' as never }, 'queued' as never, () => 'Alex');
    expect(same.map(r => r.uid)).toEqual(['a', 'b']);
    expect(new Set(same.map(r => r.name)).size).toBe(2);
  });
});
