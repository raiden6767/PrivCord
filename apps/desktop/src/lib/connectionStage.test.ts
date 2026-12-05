import { describe, expect, it } from 'vitest';
import { connectionStage, type StageFacts } from './connectionStage';

const base: StageFacts = { connected: false, connecting: false, awaitingAcceptance: false, signaling: 'online', attempts: 0, sawPeerReply: false };
const at = (f: Partial<StageFacts>) => connectionStage({ ...base, ...f }, 'Ann');

describe('connection stage', () => {
  it('walks from nothing to connected', () => {
    expect(at({}).step).toBe(0);
    expect(at({ connecting: true, attempts: 1 })).toMatchObject({ step: 1, label: 'Looking for Ann' });
    expect(at({ connecting: true, attempts: 1, sawPeerReply: true })).toMatchObject({ step: 2, label: 'Setting up a secure line' });
    expect(at({ connected: true }).step).toBe(3);
  });
  it('says who is being waited for, and why nothing happens without the service', () => {
    expect(at({ awaitingAcceptance: true }).label).toBe('Waiting for Ann to accept');
    expect(at({ signaling: 'idle', attempts: 2 }).label).toMatch(/connection service/);
  });
  it('connected wins over everything else', () => {
    expect(at({ connected: true, awaitingAcceptance: true, signaling: 'error' }).step).toBe(3);
  });
});
