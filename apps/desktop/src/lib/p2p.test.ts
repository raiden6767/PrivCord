// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from 'vitest';
import { PeerTransport } from './p2p';

class FakePeer {
  iceConnectionState = 'connected';
  connectionState = 'connected';
  iceGatheringState = 'complete';
  localDescription = { sdp: 'v=0' };
  oniceconnectionstatechange?: () => void;
  onconnectionstatechange?: () => void;
  channel = Object.assign(new EventTarget(), { close() {}, readyState: 'open', bufferedAmount: 0 });
  createDataChannel() { return this.channel; }
  async createOffer() { return this.localDescription; }
  async setLocalDescription() {}
  close() {}
  ice(state: string) {
    this.iceConnectionState = state;
    this.oniceconnectionstatechange?.();
  }
}

async function setup() {
  vi.useFakeTimers();
  const peers: FakePeer[] = [];
  vi.stubGlobal('RTCPeerConnection', class extends FakePeer {
    constructor() { super(); peers.push(this); }
  });
  const onClose = vi.fn();
  const transport = new PeerTransport({}, {
    onClose, onOpen: vi.fn(), onStateChange: vi.fn(), onFrame: vi.fn(), onError: vi.fn(),
  });
  await transport.createOffer();
  return { transport, peer: peers[0]!, onClose };
}

afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); });

it('tolerates a handoff but releases a persistent disconnect even with repeated ICE events', async () => {
  const { peer, onClose } = await setup();
  peer.ice('disconnected');
  vi.advanceTimersByTime(5_000);
  peer.ice('completed');
  vi.advanceTimersByTime(10_000);
  expect(onClose).not.toHaveBeenCalled();
  peer.ice('disconnected');
  vi.advanceTimersByTime(6_000);
  peer.ice('disconnected');
  vi.advanceTimersByTime(2_000);
  expect(onClose).toHaveBeenCalledOnce();
});

it('does not let an old handoff timer close a replacement connection', async () => {
  const { peer, transport, onClose } = await setup();
  peer.ice('disconnected');
  await transport.createOffer();
  peer.ice('failed');
  vi.advanceTimersByTime(60_000);
  expect(onClose).not.toHaveBeenCalled();
  expect(transport.iceState).toBeNull();
});

it('handles ICE failure even if the browser never reports a connection state change', async () => {
  const { peer, onClose } = await setup();
  peer.ice('disconnected');
  peer.ice('failed');
  expect(onClose).toHaveBeenCalledOnce();
  vi.advanceTimersByTime(9_000);
  expect(onClose).toHaveBeenCalledOnce();
});

it('keeps waiting for slow uploads while the buffer is shrinking', async () => {
  const { transport, peer } = await setup();
  peer.channel.bufferedAmount = 200;
  const ready = transport.drain(100, 1000);
  peer.channel.bufferedAmount = 150;
  vi.advanceTimersByTime(1000);
  peer.channel.bufferedAmount = 20;
  peer.channel.dispatchEvent(new Event('bufferedamountlow'));
  expect(await ready).toBe(true);
  expect(vi.getTimerCount()).toBe(0);
});

it('stops waiting when an upload makes no further progress', async () => {
  const { transport, peer } = await setup();
  peer.channel.bufferedAmount = 200;
  const ready = transport.drain(100, 1000);
  vi.advanceTimersByTime(1000);
  expect(await ready).toBe(false);
});

it('releases pending sends on local close without a browser close event', async () => {
  const { transport, peer } = await setup();
  peer.channel.bufferedAmount = 200;
  const ready = transport.drain(100, 1000);
  transport.close();
  expect(vi.getTimerCount()).toBe(0);
  expect(await ready).toBe(false);
});
