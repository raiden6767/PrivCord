// @vitest-environment happy-dom
import { afterEach, expect, it, vi } from 'vitest';
import { PeerTransport } from './p2p';

class FakeChannel extends EventTarget {
  readyState = 'open';
  bufferedAmount = 0;
  binaryType = '';
  onopen: (() => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;
  onmessage: ((event: { data: unknown }) => void) | null = null;
  send = vi.fn();
  close = vi.fn(() => { this.readyState = 'closed'; });
  constructor(readonly label: string, readonly init?: unknown) { super(); }
  message(data: unknown) { this.onmessage?.({ data }); }
}

class FakePeer {
  iceConnectionState = 'connected';
  connectionState = 'connected';
  iceGatheringState = 'complete';
  localDescription = { sdp: 'v=0' };
  oniceconnectionstatechange?: () => void;
  onconnectionstatechange?: () => void;
  ondatachannel?: (event: { channel: FakeChannel }) => void;
  channels: FakeChannel[] = [];
  seen: string[] = [];
  // The chat channel of existing tests: whatever createDataChannel made last.
  channel: FakeChannel = new FakeChannel('duochat');
  createDataChannel(label = 'duochat', init?: unknown) {
    const channel = new FakeChannel(label, init);
    this.channel = channel;
    this.channels.push(channel);
    return channel;
  }
  async createOffer() { return this.localDescription; }
  async createAnswer() { return this.localDescription; }
  async setLocalDescription() { this.seen.push('setLocal'); }
  async setRemoteDescription() { this.seen.push('setRemote'); }
  close() { this.seen.push('close'); }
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
  const handlers = {
    onClose, onOpen: vi.fn(), onStateChange: vi.fn(), onFrame: vi.fn(), onError: vi.fn(),
    onGameFrame: vi.fn(), onGameChannelOpen: vi.fn(), onGameChannelClosed: vi.fn(),
  };
  const transport = new PeerTransport({}, handlers);
  await transport.createOffer();
  return { transport, peer: peers[0]!, onClose, handlers };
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

it('adds the game channels by renegotiation and demultiplexes by label', async () => {
  const { transport, peer, handlers } = await setup();
  const sdp = await transport.beginGameRenegotiation();
  expect(sdp).toBe('v=0');
  expect(peer.channels.map((c) => c.label)).toEqual(['duochat', 'duochat-game', 'duochat-game-unrel']);
  expect(peer.channels[1]!.init).toEqual({ ordered: true });
  expect(peer.channels[2]!.init).toEqual({ ordered: false, maxRetransmits: 0 });
  expect(peer.channels[1]!.binaryType).toBe('arraybuffer');
  expect(peer.channels[2]!.binaryType).toBe('arraybuffer');
  // A renegotiation never closes the live connection or the chat channel.
  expect(peer.seen).not.toContain('close');
  expect(peer.channels[0]!.close).not.toHaveBeenCalled();

  // Inbound: the answerer's channels arrive by label and report apart from chat.
  const remote = new FakeChannel('duochat-game-unrel');
  peer.ondatachannel?.({ channel: remote });
  remote.onopen?.();
  expect(handlers.onGameChannelOpen).toHaveBeenCalledWith(false);
  expect(handlers.onOpen).not.toHaveBeenCalled();
  remote.message(new ArrayBuffer(3));
  expect(handlers.onGameFrame).toHaveBeenCalledWith(false, expect.any(ArrayBuffer));
  expect((handlers.onGameFrame.mock.calls[0]![1] as ArrayBuffer).byteLength).toBe(3);

  // Chat text still lands on onFrame, and an unknown label is shut at once.
  peer.channels[0]!.message('chat-text');
  expect(handlers.onFrame).toHaveBeenCalledWith('chat-text');
  const stray = new FakeChannel('something-else');
  peer.ondatachannel?.({ channel: stray });
  expect(stray.close).toHaveBeenCalledOnce();
});

it('accepts and applies a renegotiation on the live connection', async () => {
  const { transport, peer } = await setup();
  peer.seen.length = 0; // forget the first offer's setLocalDescription
  const answer = await transport.acceptGameRenegotiation('v=0 roffer');
  expect(answer).toBe('v=0');
  await transport.applyGameAnswer('v=0 roanswer');
  expect(peer.seen).toEqual(['setRemote', 'setLocal', 'setRemote']);
  expect(peer.seen).not.toContain('close');
});

it('sendGame drops stale unreliable frames past the buffer but refuses reliable ones', async () => {
  const { transport, peer } = await setup();
  await transport.beginGameRenegotiation();
  const [rel, unrel] = [peer.channels[1]!, peer.channels[2]!];
  const data = new Uint8Array([1, 2, 3]);

  unrel.bufferedAmount = 300_000;
  expect(transport.sendGame(data, false)).toBe(true); // taken (dropped as stale)
  expect(unrel.send).not.toHaveBeenCalled();
  unrel.bufferedAmount = 0;
  expect(transport.sendGame(data, false)).toBe(true);
  expect(unrel.send).toHaveBeenCalledOnce();
  expect([...(unrel.send.mock.calls[0]![0] as Uint8Array)]).toEqual([1, 2, 3]);

  rel.bufferedAmount = 2_000_000;
  expect(transport.sendGame(data, true)).toBe(false);
  expect(rel.send).not.toHaveBeenCalled();
  rel.bufferedAmount = 0;
  expect(transport.sendGame(data, true)).toBe(true);
  expect(transport.isGameOpen(true)).toBe(true);
  expect(transport.isGameOpen(false)).toBe(true);

  transport.closeGameChannels();
  expect(rel.close).toHaveBeenCalledOnce();
  expect(transport.isGameOpen(true)).toBe(false);
  // Chat survived closing the game channels.
  expect(peer.channels[0]!.close).not.toHaveBeenCalled();
  expect(transport.isOpen).toBe(true);
});

it('releases pending sends on local close without a browser close event', async () => {
  const { transport, peer } = await setup();
  peer.channel.bufferedAmount = 200;
  const ready = transport.drain(100, 1000);
  transport.close();
  expect(vi.getTimerCount()).toBe(0);
  expect(await ready).toBe(false);
});

it('resumes a long-range file upload as soon as the channel has the promised amount of room', async () => {
  const {transport,peer}=await setup();
  const channel=peer.channel as FakeChannel & {bufferedAmountLowThreshold:number};
  channel.bufferedAmount=120;
  let resolved=false;
  const ready=transport.drain(100,20_000).then(ok=>{resolved=ok;});
  // Simulate the browser's threshold-crossing event, rather than an arbitrary low-buffer event.
  const before=channel.bufferedAmount;
  channel.bufferedAmount=90;
  if (before>channel.bufferedAmountLowThreshold && channel.bufferedAmount<=channel.bufferedAmountLowThreshold) {
    channel.dispatchEvent(new Event('bufferedamountlow'));
  }
  await vi.advanceTimersByTimeAsync(0);
  expect(vi.getTimerCount()).toBe(0);
  expect(resolved).toBe(true);
  await ready;
});

it('rejects a data channel delivered by an obsolete peer connection after reconnecting', async () => {
  const {transport,peer}=await setup();
  const oldCallback=peer.ondatachannel!;
  await transport.createOffer();
  const stale=new FakeChannel('duochat');
  oldCallback({channel:stale});
  expect(stale.close).toHaveBeenCalledOnce();
  expect(transport.sendText('synthetic frame')).toBe(true);
  expect(stale.send).not.toHaveBeenCalled();
});

it('ignores callbacks queued by a channel after another channel takes its place', async () => {
  const { peer, handlers, transport } = await setup();
  const old = peer.channel;
  const late = { open: old.onopen, close: old.onclose, error: old.onerror, message: old.onmessage };
  const replacement = new FakeChannel('duochat');
  peer.ondatachannel?.({ channel: replacement });
  late.open?.(); late.close?.(); late.error?.(); late.message?.({ data: 'obsolete' });
  expect(handlers.onOpen).not.toHaveBeenCalled();
  expect(handlers.onClose).not.toHaveBeenCalled();
  expect(handlers.onError).not.toHaveBeenCalled();
  expect(handlers.onFrame).not.toHaveBeenCalled();
  replacement.message('current');
  expect(handlers.onFrame).toHaveBeenCalledWith('current');
  expect(transport.isOpen).toBe(true);
});

it('ignores stale game channel events after renegotiation replaces a channel', async () => {
  const { peer, handlers, transport } = await setup();
  await transport.beginGameRenegotiation();
  const old = peer.channels[1]!;
  const lateClose = old.onclose;
  const lateFrame = old.onmessage;
  const replacement = new FakeChannel('duochat-game');
  peer.ondatachannel?.({ channel: replacement });
  lateClose?.(); lateFrame?.({ data: new ArrayBuffer(2) });
  expect(handlers.onGameChannelClosed).not.toHaveBeenCalled();
  expect(handlers.onGameFrame).not.toHaveBeenCalled();
  replacement.message(new ArrayBuffer(5));
  expect(handlers.onGameFrame).toHaveBeenCalledWith(true, expect.any(ArrayBuffer));
});

it('does not publish state changes from replaced peer connections', async () => {
  const { peer, transport, handlers } = await setup();
  const late = peer.onconnectionstatechange!;
  await transport.createOffer();
  peer.connectionState = 'failed';
  late();
  expect(handlers.onStateChange).not.toHaveBeenCalled();
});

it('coalesces terminal ICE, connection and channel-close notifications', async () => {
  const { transport, peer, handlers } = await setup();
  peer.channel.bufferedAmount = 200;
  const drain = transport.drain(100, 5000);
  peer.ice('failed');
  peer.connectionState = 'failed';
  peer.onconnectionstatechange?.();
  peer.channel.onclose?.();
  expect(handlers.onClose).toHaveBeenCalledOnce();
  expect(await drain).toBe(false);
});

it('rejects a renegotiation answer that completes after a peer replacement', async () => {
  const { transport, peer } = await setup();
  let release!: () => void;
  peer.setRemoteDescription = () => new Promise<void>(resolve => { release = resolve; });
  const answer = transport.acceptGameRenegotiation('v=0 stale');
  const rejected = expect(answer).rejects.toThrow(/superseded/);
  await transport.createOffer();
  release();
  await rejected;
  expect(peer.seen.filter(x => x === 'setLocal')).toHaveLength(1);
});

it('recreates closed game channels rather than reusing unusable ones', async () => {
  const { transport, peer } = await setup();
  await transport.beginGameRenegotiation();
  peer.channels[1]!.readyState = 'closed';
  peer.channels[2]!.readyState = 'closing';
  await transport.beginGameRenegotiation();
  expect(peer.channels.map(c => c.label)).toEqual(['duochat', 'duochat-game', 'duochat-game-unrel', 'duochat-game', 'duochat-game-unrel']);
  expect(transport.isGameOpen(true)).toBe(true);
  expect(transport.isGameOpen(false)).toBe(true);
});
