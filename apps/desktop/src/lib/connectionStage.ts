import type { SignalingStatus } from './signalingStatus';

/** Where a connection to one friend is, in plain words: shown as a short progress bar in the friend's details. */
export interface ConnectionStage {
  /** 0 = nothing is happening yet, 1 = looking for them, 2 = setting up the secure line, 3 = connected. */
  step: 0 | 1 | 2 | 3;
  label: string;
  /** What you can do or what to expect, one sentence. */
  hint: string;
}

export interface StageFacts {
  connected: boolean;
  connecting: boolean;
  awaitingAcceptance: boolean;
  signaling: SignalingStatus;
  /** Tries since they last connected, and whether anything from them was seen during this try. */
  attempts: number;
  sawPeerReply: boolean;
}

export function connectionStage(f: StageFacts, name: string): ConnectionStage {
  if (f.connected) return { step: 3, label: 'Connected', hint: 'Messages go straight between your devices.' };
  if (f.awaitingAcceptance) {
    return { step: 0, label: `Waiting for ${name} to accept`, hint: `${name} needs to open PrivCord and tap Accept. Then you connect.` };
  }
  if (f.signaling !== 'online') {
    return { step: 0, label: 'Not connected to the connection service', hint: 'Phones across the internet cannot find each other until it is back. Check Settings > Connection.' };
  }
  if (f.sawPeerReply) return { step: 2, label: 'Setting up a secure line', hint: `${name} answered. Your devices are agreeing on a safe route; this usually takes a few seconds.` };
  if (f.connecting || f.attempts > 0) return { step: 1, label: `Looking for ${name}`, hint: `Waiting for ${name}'s device to answer. Both devices need PrivCord open.` };
  return { step: 0, label: `${name} is not online`, hint: `You connect when ${name} opens PrivCord. Messages you send wait until then.` };
}
