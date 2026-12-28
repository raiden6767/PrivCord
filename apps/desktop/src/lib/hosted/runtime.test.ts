import { describe, expect, it, vi } from 'vitest';
import { encodeBlob, type SealedBlob } from '@duochat/protocol';
import { HostedEngine, type EngineBridge } from '../engineBridge';
import type { PeerTransportHandlers } from '../p2p';
import { HostedRuntime, type LinkTransport, type RelayHub } from './runtime';

const flush = async () => {
  for (let i = 0; i < 10; i += 1) await new Promise((r) => setTimeout(r, 0));
};

function fakeBridge() {
  const calls: { command: string; args: Record<string, unknown> }[] = [];
  const handlers = new Map<string, ((p: unknown) => void)[]>();
  const bridge: EngineBridge = {
    start: async () => undefined,
    stop: async () => undefined,
    invoke: async (command, args = {}) => {
      calls.push({ command, args });
      return null;
    },
    on: async (event, handler) => {
      handlers.set(event, [...(handlers.get(event) ?? []), handler]);
      return () => undefined;
    },
  };
  return { bridge, calls, emit: (event: string, payload: unknown) => (handlers.get(event) ?? []).forEach((h) => h(payload)) };
}

class FakeTransport implements LinkTransport {
  isOpen = false;
  candidates = { host: 1, srflx: 1, relay: 0 };
  iceState: string | null = 'connected';
  sent: string[] = [];
  closed = false;
  failSend = false;
  answerFor: string | null = null;
  constructor(readonly handlers: PeerTransportHandlers) {}
  async createOffer() {
    return 'OFFER-SDP';
  }
  async acceptOffer(sdp: string) {
    this.answerFor = sdp;
    return 'ANSWER-SDP';
  }
  async applyAnswer() {
    this.isOpen = false;
  }
  sendText(text: string) {
    if (this.failSend) return false;
    this.sent.push(text);
    return true;
  }
  gameOfferStarted = false;
  gameAnswerFor: string | null = null;
  appliedGameAnswer: string | null = null;
  sentGame: { reliable: boolean; bytes: number[] }[] = [];
  gameChannelsClosed = false;
  gameTaken = true;
  async beginGameRenegotiation() {
    this.gameOfferStarted = true;
    return 'GAME-OFFER-SDP';
  }
  async acceptGameRenegotiation(sdp: string) {
    this.gameAnswerFor = sdp;
    return 'GAME-ANSWER-SDP';
  }
  async applyGameAnswer(sdp: string) {
    this.appliedGameAnswer = sdp;
  }
  sendGame(data: Uint8Array, reliable: boolean) {
    this.sentGame.push({ reliable, bytes: [...data] });
    return this.gameTaken;
  }
  isGameOpen() {
    return true;
  }
  closeGameChannels() {
    this.gameChannelsClosed = true;
  }
  async drain() {
    return true;
  }
  async getStats() {
    return null;
  }
  close() {
    this.closed = true;
  }
}

const net = { state: 'connecting' as 'online' | 'connecting' };

class FakeHub implements RelayHub {
  puts: { mailbox: string; kind: string }[] = [];
  onBlob: ((blob: SealedBlob) => void) | null = null;
  mailbox = '';
  stopped = false;
  start(mailbox: string, onBlob: (blob: SealedBlob) => void) {
    this.mailbox = mailbox;
    this.onBlob = onBlob;
  }
  async put(mailbox: string, _blob: SealedBlob, opts: { kind: 'sig' | 'msg'; ttlSec: number }) {
    this.puts.push({ mailbox, kind: opts.kind });
  }
  status() {
    return net.state;
  }
  stop() {
    this.stopped = true;
  }
}

const blob = (): SealedBlob => ({
  v: 1, to: 'to', from: 'from', epk: { kty: 'EC', crv: 'P-256', x: 'x', y: 'y' }, iv: 'iv', ct: 'ct', sig: 'sig',
}) as SealedBlob;

function setup(network: Record<string, unknown> = {}, extra: Partial<ConstructorParameters<typeof HostedRuntime>[0]> = {}) {
  const b = fakeBridge();
  const transports: FakeTransport[] = [];
  net.state = 'connecting';
  const hubs: FakeHub[] = [];
  let changed = 0;
  const runtime = new HostedRuntime({
    engine: new HostedEngine(b.bridge),
    network: () => network as never,
    rtcConfig: () => ({}),
    changed: () => (changed += 1),
    createTransport: (_rtc, handlers) => {
      const t = new FakeTransport(handlers);
      transports.push(t);
      return t;
    },
    createHub: () => {
      const h = new FakeHub();
      hubs.push(h);
      return h;
    },
    ...extra,
  });
  runtime.setOwnUid('aaa'); // lower than 'bbb': we are the initiator towards 'bbb'
  // `hub` is the hub of the mailbox the test subscribes to ('mb'); `state` moves every relay on or off line at once.
  const handle = {
    get state() {
      return net.state;
    },
    set state(v: 'online' | 'connecting') {
      net.state = v;
    },
    get puts() {
      return hubs.find((h) => h.mailbox === 'mb')?.puts ?? [];
    },
    get onBlob() {
      return hubs.find((h) => h.mailbox === 'mb')?.onBlob ?? null;
    },
    get stopped() {
      return hubs.find((h) => h.mailbox === 'mb')?.stopped ?? false;
    },
  };
  return { ...b, runtime, transports, hub: handle, changed: () => changed };
}

const sentSignals = (calls: { command: string; args: Record<string, unknown> }[]) =>
  calls.filter((c) => c.command === 'send_signal').map((c) => c.args);

describe('HostedRuntime dialing', () => {

  it.each(['offer', 'answer'] as const)('recovers when the %s transport constructor throws', async (side) => {
    let fail = true;
    const t = setup({}, { createTransport: (_rtc, handlers) => {
      if (fail) throw new Error('RTC unavailable');
      return new FakeTransport(handlers);
    } });
    const start = () => side === 'offer' ? t.runtime['offer']('bbb') : t.runtime['onSignal']('bbb', 'Offer', 'THEIR-OFFER');
    try {
      await expect(start()).resolves.toBeUndefined();
      expect(sentSignals(t.calls)).toEqual([]);
      fail = false;
      await expect(start()).resolves.toBeUndefined();
      expect(sentSignals(t.calls)).toEqual([{ peer: 'bbb', kind: side, sdp: side === 'offer' ? 'OFFER-SDP' : 'ANSWER-SDP' }]);
    } finally { t.runtime.stop(); }
  });

  it('keeps an existing usable link if constructing a replacement fails', async () => {
    let fail = false;
    const transports: FakeTransport[] = [];
    const t = setup({}, { createTransport: (_rtc, handlers) => {
      if (fail) throw new Error('RTC unavailable');
      const link = new FakeTransport(handlers);
      transports.push(link);
      return link;
    } });
    try {
      await t.runtime['offer']('bbb');
      transports[0]!.isOpen = true;
      transports[0]!.handlers.onOpen();
      await flush();
      fail = true;
      await expect(t.runtime['onSignal']('bbb', 'Offer', 'NEW-OFFER')).resolves.toBeUndefined();
      expect(transports[0]!.closed).toBe(false);
      expect(t.runtime.isOpen('bbb')).toBe(true);
      expect(t.calls.filter(c => c.command === 'link_down')).toHaveLength(0);
    } finally { t.runtime.stop(); }
  });

  it('does not dial while the relays are not online, and does not use up the retry delay', async () => {
    const t = setup();
    await t.runtime.attach();
    t.emit('event', { DialRequested: { peer: 'bbb', initiator: true } });
    await flush();
    expect(sentSignals(t.calls)).toHaveLength(0);
    expect(t.calls.some((c) => c.command === 'reset_dial_backoff' && c.args.peer === 'bbb')).toBe(true);
    t.runtime.stop();
  });

  it('offers when it is the initiator and the relays are online; answers an offer it receives', async () => {
    const t = setup();
    await t.runtime.attach();
    t.emit('signal-subscribe', { mailbox: 'mb' });
    t.hub.state = 'online';
    t.emit('event', { DialRequested: { peer: 'bbb', initiator: true } });
    await flush();
    expect(sentSignals(t.calls)).toEqual([{ peer: 'bbb', kind: 'offer', sdp: 'OFFER-SDP' }]);

    t.emit('event', { SignalReceived: { peer: 'ccc', kind: 'Offer', sdp: 'THEIR-OFFER' } });
    await flush();
    expect(sentSignals(t.calls).at(-1)).toEqual({ peer: 'ccc', kind: 'answer', sdp: 'ANSWER-SDP' });
    expect(t.transports.at(-1)!.answerFor).toBe('THEIR-OFFER');
    t.runtime.stop();
  });

  it('with the shell owning the relay sockets, opens none and dials once the shell says they are online', async () => {
    let created = 0;
    const t = setup({}, { nativeSignaling: async () => false, createHub: () => ((created += 1), new FakeHub()) });
    await t.runtime.attach();
    t.runtime.setOwnUid('aaa');
    await flush();
    expect(created).toBe(0);
    t.emit('event', { DialRequested: { peer: 'bbb', initiator: true } });
    await flush();
    expect(sentSignals(t.calls)).toHaveLength(0);

    t.emit('signal-status', { online: true });
    expect(t.runtime.signalingStatus()).toBe('online');
    t.emit('event', { DialRequested: { peer: 'bbb', initiator: true } });
    await flush();
    expect(sentSignals(t.calls)).toEqual([{ peer: 'bbb', kind: 'offer', sdp: 'OFFER-SDP' }]);
    expect(created).toBe(0);
    t.runtime.stop();
  });

  it('makes no direct connection in private mode (Tor), whoever asks', async () => {
    const t = setup({ torMode: true });
    await t.runtime.attach();
    t.emit('signal-subscribe', { mailbox: 'mb' });
    t.hub.state = 'online';
    t.emit('event', { DialRequested: { peer: 'bbb', initiator: true } });
    t.emit('event', { SignalReceived: { peer: 'ccc', kind: 'Offer', sdp: 'THEIR-OFFER' } });
    await flush();
    expect(sentSignals(t.calls)).toHaveLength(0);
    expect(t.transports).toHaveLength(0);
    await expect(t.runtime.manualOffer('bbb')).rejects.toThrow(/private mode/);
    t.runtime.stop();
  });

  it('tells the engine when a link opens and when it closes', async () => {
    const t = setup();
    await t.runtime.attach();
    t.emit('signal-subscribe', { mailbox: 'mb' });
    t.hub.state = 'online';
    t.emit('event', { DialRequested: { peer: 'bbb', initiator: true } });
    await flush();
    const transport = t.transports[0]!;
    transport.isOpen = true;
    transport.handlers.onOpen();
    await flush();
    const up = t.calls.find((c) => c.command === 'link_up')!;
    expect(up.args).toEqual({ peer: 'bbb', path: 'unknown', kind: 'encrypted' });
    expect(t.calls.some((c) => c.command === 'set_link_path')).toBe(true);
    transport.handlers.onFrame('incoming-frame');
    await flush();
    expect(t.calls.some((c) => c.command === 'frame_received' && c.args.frame === 'incoming-frame')).toBe(true);
    transport.handlers.onClose();
    await flush();
    expect(t.calls.some((c) => c.command === 'link_down' && c.args.peer === 'bbb')).toBe(true);
    t.runtime.stop();
  });

  it('closes a WebRTC link the shell ignored (LAN is up), so a later dial is not blocked', async () => {
    const t = setup();
    const invoke = t.bridge.invoke;
    t.bridge.invoke = async (command, args) => (command === 'link_up' ? { ignored: true } : invoke(command, args));
    await t.runtime.attach();
    try {
      t.emit('signal-subscribe', { mailbox: 'mb' });
      t.hub.state = 'online';
      t.emit('event', { DialRequested: { peer: 'bbb', initiator: true } });
      await flush();
      const first = t.transports[0]!;
      first.isOpen = true;
      first.handlers.onOpen();
      await flush();
      expect(first.closed).toBe(true);
      expect(t.runtime.isOpen('bbb')).toBe(false);
      t.emit('event', { DialRequested: { peer: 'bbb', initiator: true } });
      await flush();
      expect(t.transports).toHaveLength(2);
    } finally { t.runtime.stop(); }
  });
});

describe('HostedRuntime frames', () => {
  it('writes the engine\'s frames to the link in order, and closes the link when a write fails', async () => {
    const t = setup();
    await t.runtime.attach();
    t.emit('signal-subscribe', { mailbox: 'mb' });
    t.hub.state = 'online';
    t.emit('event', { DialRequested: { peer: 'bbb', initiator: true } });
    await flush();
    const transport = t.transports[0]!;
    transport.isOpen = true;
    for (const f of ['one', 'two', 'three']) t.emit('frame', { peer: 'bbb', frame: f });
    await flush();
    expect(transport.sent).toEqual(['one', 'two', 'three']);

    transport.failSend = true;
    t.emit('frame', { peer: 'bbb', frame: 'four' });
    await flush();
    expect(transport.closed).toBe(true);
    expect(t.calls.some((c) => c.command === 'link_down')).toBe(true);
    t.runtime.stop();
  });

  it('shows progress for a file being sent as its frames are written', async () => {
    const t = setup();
    await t.runtime.attach();
    t.emit('signal-subscribe', { mailbox: 'mb' });
    t.hub.state = 'online';
    t.emit('event', { DialRequested: { peer: 'bbb', initiator: true } });
    await flush();
    const transport = t.transports[0]!;
    transport.isOpen = true;
    transport.failSend = false;
    // Hold writes by making drain wait, so we can look in the middle.
    let release: () => void = () => undefined;
    const gate = new Promise<void>((r) => (release = r));
    transport.drain = async () => {
      await gate;
      return true;
    };
    for (let i = 0; i < 4; i += 1) t.emit('frame', { peer: 'bbb', frame: `f${i}` });
    t.emit('event', { FileQueued: { peer: 'bbb', message_id: 'file-1', frames: 4 } });
    await flush();
    expect(t.runtime.progress.get('file-1')).toBe(0);
    release();
    await flush();
    expect(transport.sent).toHaveLength(4);
    expect(t.runtime.progress.has('file-1')).toBe(false); // finished: the bar is gone
    t.runtime.stop();
  });

  it('shows a file that is arriving, and removes the bubble when it is whole', async () => {
    let localUpdates = 0;
    const t = setup({}, { transferChanged: () => { localUpdates += 1; } });
    await t.runtime.attach();
    t.emit('event', { FileIncoming: { conversation: 'bbb', sender: 'bbb', message_id: 'in-1', name: 'a.jpg', size: 10 } });
    t.emit('event', { FileProgress: { message_id: 'in-1', percent: 40 } });
    expect(t.runtime.incoming.has('in-1')).toBe(true);
    expect(t.runtime.progress.get('in-1')).toBeCloseTo(0.4);
    expect(localUpdates).toBe(2);
    expect(t.changed()).toBe(0);
    t.emit('event', { FileProgress: { message_id: 'in-1', percent: 100 } });
    expect(t.runtime.incoming.has('in-1')).toBe(false);
    expect(t.runtime.progress.has('in-1')).toBe(false);
    expect(t.changed()).toBe(1);
    t.runtime.stop();
  });

  it('drops a sent file\'s progress after missed events, keeping arriving files', async () => {
    const t = setup();
    await t.runtime.attach();
    t.emit('event', { FileProgress: { message_id: 'out-1', percent: 60 } });
    t.emit('event', { FileIncoming: { conversation: 'bbb', sender: 'bbb', message_id: 'in-1', name: 'a.jpg', size: 10 } });
    t.emit('event', { Lagged: { missed: 3 } });
    expect(t.runtime.progress.has('out-1')).toBe(false);
    expect(t.runtime.progress.has('in-1')).toBe(true);
    t.runtime.stop();
  });
});

describe('HostedRuntime relays', () => {
  it('waits for an online relay before publishing, and passes blobs that arrive to the engine', async () => {
    const t = setup();
    await t.runtime.attach();
    t.emit('signal-subscribe', { mailbox: 'mb' });
    const wire = encodeBlob(blob());
    t.emit('signal-put', { mailbox: 'mb', blob: wire, kind: 'live', ttlSec: 60 });
    await flush();
    expect(t.hub.puts).toHaveLength(0); // still connecting: held
    t.hub.state = 'online';
    await new Promise((r) => setTimeout(r, 250));
    expect(t.hub.puts).toEqual([{ mailbox: 'mb', kind: 'sig' }]);

    t.hub.onBlob?.(blob());
    await flush();
    expect(t.calls.some((c) => c.command === 'signal_blob' && c.args.mailbox === 'mb' && c.args.blob === wire)).toBe(true);

    t.emit('signal-unsubscribe', { mailbox: 'mb' });
    expect(t.hub.stopped).toBe(true);
    t.runtime.stop();
  });
});

describe('connection replacement', () => {
  it('releases an unsent offer so the next dial can run immediately', async () => {
    const t = setup();
    await t.runtime.attach();
    try {
      t.emit('signal-subscribe', { mailbox: 'mb' });
      t.hub.state = 'online';
      const invoke = t.bridge.invoke;
      t.bridge.invoke = async (command, args) => {
        if (command === 'send_signal') throw new Error('NoRoute');
        return invoke(command, args);
      };
      t.emit('event', { DialRequested: { peer: 'bbb', initiator: true } });
      await flush();
      expect(t.transports[0]!.closed).toBe(true);
      t.bridge.invoke = invoke;
      t.emit('event', { DialRequested: { peer: 'bbb', initiator: true } });
      await flush();
      expect(sentSignals(t.calls)).toHaveLength(1);
    } finally { t.runtime.stop(); }
  });

  it('does not leave listeners attached when stopped during startup', async () => {
    const t = setup();
    const attaching = t.runtime.attach();
    t.runtime.stop();
    await attaching;
    try {
      t.emit('signal-subscribe', { mailbox: 'mb' });
      expect(t.hub.onBlob).toBeNull();
    } finally { t.runtime.stop(); }
  });

  it('keeps a working channel on a duplicate ready or dial event', async () => {
    const t = setup();
    await t.runtime.attach();
    try {
      t.emit('signal-subscribe', { mailbox: 'mb' });
      t.hub.state = 'online';
      await t.runtime.manualOffer('bbb');
      const original = t.transports[0]!;
      original.isOpen = true;
      original.handlers.onOpen();
      t.emit('event', { SignalReceived: { peer: 'bbb', kind: 'Ready', sdp: null } });
      t.emit('event', { DialRequested: { peer: 'bbb', initiator: true } });
      await flush();
      expect(original.closed).toBe(false);
      expect(t.transports).toHaveLength(1);
    } finally { t.runtime.stop(); }
  });

  it('tells the engine a link is down when it sends a frame to a friend this page has no link with (after a reload)', async () => {
    const t = setup();
    await t.runtime.attach();
    try {
      for (const f of ['one', 'two']) t.emit('frame', { peer: 'bbb', frame: f });
      await flush();
      expect(t.calls.filter((c) => c.command === 'link_down')).toEqual([{ command: 'link_down', args: { peer: 'bbb' } }]);
    } finally { t.runtime.stop(); }
  });

  for (const ok of [true, false]) {
    it(`ignores a delayed buffer result (${ok}) and callbacks from a replaced transport`, async () => {
      const t = setup();
      await t.runtime.attach();
      try {
        await t.runtime.manualOffer('bbb');
        const old = t.transports[0]!;
        old.isOpen = true;
        let finish!: (result: boolean) => void;
        old.drain = () => new Promise<boolean>((resolve) => { finish = resolve; });
        t.emit('frame', { peer: 'bbb', frame: 'stale' });
        await t.runtime.manualOffer('bbb');
        old.handlers.onOpen();
        old.handlers.onFrame('old data');
        finish(ok);
        await flush();
        expect(t.transports[1]!.closed).toBe(false);
        expect(old.sent).toEqual([]);
        expect(t.calls.filter((c) => ['link_up', 'frame_received', 'link_down'].includes(c.command))).toEqual([]);
      } finally { t.runtime.stop(); }
    });
  }

  it('tells the engine when a link it was told is up is replaced by a new offer', async () => {
    const t = setup();
    await t.runtime.attach();
    try {
      await t.runtime.manualOffer('bbb');
      const old = t.transports[0]!;
      old.isOpen = true;
      old.handlers.onOpen();
      await flush();
      expect(t.calls.some((c) => c.command === 'link_up')).toBe(true);
      t.emit('event', { SignalReceived: { peer: 'bbb', kind: 'Offer', sdp: 'again' } });
      await flush();
      expect(t.calls.some((c) => c.command === 'link_down')).toBe(true);
    } finally { t.runtime.stop(); }
  });

  it('does not publish an answer from a superseded negotiation', async () => {
    const t = setup();
    await t.runtime.attach();
    try {
      for (const sdp of ['first', 'second']) {
        t.emit('event', { SignalReceived: { peer: 'bbb', kind: 'Offer', sdp } });
      }
      await flush();
      expect(sentSignals(t.calls)).toHaveLength(1);
    } finally { t.runtime.stop(); }
  });

  it('uses a live status event over an older initial relay status', async () => {
    let finish!: (online: boolean) => void;
    let started!: () => void;
    const ready = new Promise<void>((resolve) => { started = resolve; });
    const t = setup({}, { nativeSignaling: () => new Promise<boolean>((resolve) => { finish = resolve; started(); }) });
    const attached = t.runtime.attach();
    await ready;
    t.emit('signal-status', { online: true });
    finish(false);
    await attached;
    try { expect(t.runtime.signalingStatus()).toBe('online'); }
    finally { t.runtime.stop(); }
  });
});

describe('Bluetooth and relay recovery', () => {
  function radio() {
    const network: { bluetooth: boolean; transportMode?: string } = { bluetooth: true };
    const links: { open: () => void; close: () => void; closed: boolean }[] = [];
    const t = setup(network, {
      createBle: async (handlers) => {
        const link = {
          isOpen: false, closed: false,
          open() { this.isOpen = true; handlers.onOpen(); },
          async connect() {},
          sendText: () => true,
          close() { this.closed = true; this.isOpen = false; handlers.onClose(); },
        };
        links.push(link);
        return link;
      },
    });
    const invoke = t.bridge.invoke;
    t.bridge.invoke = async (command, args) => command === 'ble_secret' ? 'ab'.repeat(32) : invoke(command, args);
    return { ...t, network, links };
  }

  it('preserves manual Bluetooth when automatic discovery is off, but obeys Internet-only mode', async () => {
    const t = radio();
    t.network.bluetooth = false;
    await t.runtime.attach();
    try {
      await t.runtime.connectBluetooth('bbb');
      t.links[0]!.open();
      await flush();
      t.runtime.reloadNetwork();
      expect(t.links[0]!.closed).toBe(false);
      expect(t.calls.filter(c => c.command === 'link_down')).toHaveLength(0);
      t.network.transportMode = 'INTERNET_ONLY';
      t.runtime.reloadNetwork();
      await flush();
      expect(t.links[0]!.closed).toBe(true);
      expect(t.calls.filter(c => c.command === 'link_down')).toHaveLength(1);
    } finally { t.runtime.stop(); }
  });

  it('closes an automatic Bluetooth connection when discovery is disabled', async () => {
    const t = radio();
    await t.runtime.attach();
    try {
      await t.runtime.connectBluetooth('bbb', false);
      t.links[0]!.open();
      await flush();
      t.network.bluetooth = false;
      t.runtime.reloadNetwork();
      await flush();
      expect(t.links[0]!.closed).toBe(true);
      expect(t.calls.filter(c => c.command === 'link_down')).toHaveLength(1);
    } finally { t.runtime.stop(); }
  });

  it('stops an automatic Bluetooth search in Battery saver and still permits manual links', async () => {
    const t = radio();
    await t.runtime.attach();
    try {
      await t.runtime.connectBluetooth('bbb', false);
      expect(t.links[0]?.closed).toBe(false);

      t.network.transportMode = 'BATTERY_SAVER';
      t.runtime.reloadNetwork();
      expect(t.links[0]?.closed).toBe(true);
      await expect(t.runtime.connectBluetooth('bbb', false)).rejects.toThrow('Bluetooth is disabled');
      t.hub.state = 'online';
      t.emit('signal-subscribe', { mailbox: 'mb' });
      t.emit('event', { DialRequested: { peer: 'ccc', initiator: true } });
      await flush();
      expect(t.links).toHaveLength(1);
      expect(sentSignals(t.calls)).toContainEqual({ peer: 'ccc', kind: 'offer', sdp: 'OFFER-SDP' });

      await t.runtime.connectBluetooth('bbb');
      t.links[1]!.open();
      await flush();
      t.runtime.reloadNetwork();
      expect(t.links[1]!.closed).toBe(false);
      expect(t.calls.filter((c) => c.command === 'link_up').map((c) => c.args.path)).toEqual(['bluetooth']);
    } finally {
      t.runtime.stop();
    }
  });

  it('ignores a late Bluetooth open when WebRTC won the race', async () => {
    const t = radio();
    await t.runtime.attach();
    try {
      await t.runtime.connectBluetooth('bbb');
      await t.runtime.manualOffer('bbb');
      t.transports[0]!.isOpen = true;
      t.transports[0]!.handlers.onOpen();
      t.links[0]!.open();
      await flush();
      expect(t.links[0]!.closed).toBe(true);
      expect(t.calls.filter((c) => c.command === 'link_up').map((c) => c.args.path)).toEqual(['unknown']);
      await t.runtime.connectBluetooth('ccc');
    } finally { t.runtime.stop(); }
  });

  it('keeps a Bluetooth link when an automatic offer arrives late', async () => {
    const t = radio();
    await t.runtime.attach();
    try {
      await t.runtime.connectBluetooth('bbb');
      t.links[0]!.open();
      t.emit('event', { SignalReceived: { peer: 'bbb', kind: 'Offer', sdp: 'OLD' } });
      await flush();
      expect(t.transports).toHaveLength(0);
    } finally { t.runtime.stop(); }
  });

  it.each(['radio', 'engine', 'policy'] as const)('clears interrupted file progress after a %s Bluetooth close', async (source) => {
    const t = radio();
    await t.runtime.attach();
    try {
      await t.runtime.connectBluetooth('bbb');
      t.links[0]!.open();
      await flush();
      t.emit('event', { FileIncoming: { conversation: 'bbb', sender: 'bbb', message_id: 'half', name: 'x', size: 10 } });
      t.emit('event', { FileProgress: { message_id: 'half', percent: 40 } });
      expect(t.runtime.progress.get('half')).toBeCloseTo(0.4);
      if (source === 'radio') t.links[0]!.close();
      else if (source === 'engine') t.emit('close', { peer: 'bbb' });
      else { t.network.transportMode = 'INTERNET_ONLY'; t.runtime.reloadNetwork(); }
      await flush();
      expect(t.runtime.incoming.has('half')).toBe(false);
      expect(t.runtime.progress.has('half')).toBe(false);
    } finally { t.runtime.stop(); }
  });

  it('releases the scan slot after the engine rejects a Bluetooth link', async () => {
    const t = radio();
    const invoke = t.bridge.invoke;
    t.bridge.invoke = async (command, args) => {
      if (command === 'link_up') throw new Error('registration failed');
      return invoke(command, args);
    };
    await t.runtime.attach();
    try {
      await t.runtime.connectBluetooth('bbb');
      t.links[0]!.open();
      await flush();
      expect(t.links[0]!.closed).toBe(true);
      await t.runtime.connectBluetooth('ccc');
    } finally { t.runtime.stop(); }
  });

  it('notices a relay drop and recovery inside one polling interval', async () => {
    const t = setup({}, { nativeSignaling: async () => true });
    const statuses: boolean[] = [];
    t.bridge.signalStatus = async (online) => { statuses.push(online); };
    await t.runtime.attach();
    try {
      t.emit('signal-status', { online: false });
      t.emit('signal-status', { online: true });
      await flush();
      expect(statuses).toEqual([true, false, true]);
      expect(t.calls.filter((c) => c.command === 'reset_dial_backoff')).toHaveLength(2);
    } finally { t.runtime.stop(); }
  });
});

it('keeps a slow internet offer through repeated ready signals and retries after timeout', async () => {
  let now = 0;
  const t = setup({}, { now: () => now });
  await t.runtime.attach();
  try {
    t.emit('signal-subscribe', { mailbox: 'mb' });
    t.hub.state = 'online';
    const dial = () => t.emit('event', { DialRequested: { peer: 'bbb', initiator: true } });
    dial();
    await flush();
    for (now of [9_000, 18_000, 27_000]) {
      t.emit('event', { SignalReceived: { peer: 'bbb', kind: 'Ready', sdp: null } });
      dial();
      await flush();
    }
    expect(t.transports).toHaveLength(1);
    expect(t.transports[0]!.closed).toBe(false);
    now = 36_000;
    dial();
    await flush();
    expect(t.transports).toHaveLength(2);
    expect(t.transports[0]!.closed).toBe(true);
  } finally { t.runtime.stop(); }
});

it('rechecks missing route statistics once the internet connection settles', async () => {
  const t = setup();
  await t.runtime.attach();
  vi.useFakeTimers();
  try {
    await t.runtime.manualOffer('bbb');
    const link = t.transports[0]!;
    link.isOpen = true;
    const stats = new Map([
      ['pair', { id: 'pair', type: 'candidate-pair', nominated: true, state: 'succeeded', localCandidateId: 'a', remoteCandidateId: 'b' }],
      ['a', { id: 'a', candidateType: 'srflx' }],
      ['b', { id: 'b', candidateType: 'host' }],
    ]);
    const getStats = vi.fn().mockResolvedValueOnce(null).mockResolvedValue(stats);
    link.getStats = getStats;
    link.handlers.onOpen();
    await vi.advanceTimersByTimeAsync(1600);
    expect(getStats).toHaveBeenCalledTimes(2);
    expect(t.calls.filter((c) => c.command === 'set_link_path').at(-1)?.args.path).toBe('direct_nat');
  } finally { vi.useRealTimers(); t.runtime.stop(); }
});

it('reuses an answer on repeated offers without replacing a pending or connected channel', async () => {
  const t = setup();
  await t.runtime.attach();
  try {
    const offer = (sdp: string) => t.emit('event', { SignalReceived: { peer: 'bbb', kind: 'Offer', sdp } });
    offer('same');
    offer('same');
    await flush();
    expect(t.transports).toHaveLength(1);
    offer('same');
    await flush();
    expect(sentSignals(t.calls).filter(s => s.kind === 'answer')).toHaveLength(2);
    t.transports[0]!.isOpen = true;
    offer('same');
    expect(t.transports[0]!.closed).toBe(false);
    offer('fresh');
    expect(t.transports).toHaveLength(2);
  } finally { t.runtime.stop(); }
});

it('isolates a manual connection code from late automatic answers', async () => {
  const t = setup();
  await t.runtime.attach();
  try {
    await t.runtime.manualOffer('bbb');
    const apply = vi.spyOn(t.transports[0]!, 'applyAnswer');
    t.emit('event', { SignalReceived: { peer: 'bbb', kind: 'Answer', sdp: 'old' } });
    await flush();
    expect(apply).not.toHaveBeenCalled();
    await t.runtime.manualApply('bbb', 'manual');
    expect(apply).toHaveBeenCalledOnce();
  } finally { t.runtime.stop(); }
});

it('gives a late answer time to establish ICE before retrying', async () => {
  let now = 0;
  const t = setup({}, { now: () => now });
  await t.runtime.attach();
  try {
    t.emit('signal-subscribe', { mailbox: 'mb' });
    t.hub.state = 'online';
    const dial = () => t.emit('event', { DialRequested: { peer: 'bbb', initiator: true } });
    dial();
    await flush();
    now = 34_000;
    const answer = () => t.emit('event', { SignalReceived: { peer: 'bbb', kind: 'Answer', sdp: 'reply' } });
    answer();
    await flush();
    now = 36_000;
    dial();
    expect(t.transports).toHaveLength(1);
    answer();
    await flush();
    now = 70_000;
    dial();
    expect(t.transports).toHaveLength(2);
  } finally { t.runtime.stop(); }
});

it('retires a direct link on relay-only switch and keeps a compliant replacement', async () => {
  const network = { forceRelay: false };
  const t = setup(network, { rtcConfig: () => ({ iceTransportPolicy: network.forceRelay ? 'relay' : 'all' }) });
  await t.runtime.attach();
  try {
    await t.runtime.manualOffer('bbb');
    const old = t.transports[0]!;
    old.isOpen = true;
    old.handlers.onOpen();
    network.forceRelay = true;
    t.runtime.reloadNetwork();
    await flush();
    expect(old.closed).toBe(true);
    expect(t.calls.some(c => c.command === 'link_down')).toBe(true);
    await t.runtime.manualOffer('bbb');
    t.runtime.reloadNetwork();
    expect(t.transports[1]!.closed).toBe(false);
    t.emit('close', { peer: 'bbb' });
    expect(t.transports[1]!.closed).toBe(true);
  } finally { t.runtime.stop(); }
});

it('sleeps between native events and expires only stalled transfers', async () => {
  vi.useFakeTimers();
  const t = setup({}, { nativeSignaling: async () => true });
  try {
    await t.runtime.attach();
    expect(vi.getTimerCount()).toBe(0);
    const receive = (id: string) => t.emit('event', { FileIncoming: { conversation: 'bbb', sender: 'bbb', message_id: id, name: 'x', size: 12 } });
    receive('old');
    receive('active');
    expect(vi.getTimerCount()).toBe(1);
    vi.advanceTimersByTime(60_000);
    t.emit('event', { FileProgress: { message_id: 'active', percent: 55 } });
    vi.advanceTimersByTime(31_000);
    expect([...t.runtime.incoming.keys()]).toEqual(['active']);
    t.emit('event', { FileProgress: { message_id: 'active', percent: 100 } });
    expect(vi.getTimerCount()).toBe(0);
    receive('interrupted');
    t.runtime.stop();
    expect(vi.getTimerCount()).toBe(0);
    expect(t.runtime.incoming.size).toBe(0);
  } finally { t.runtime.stop(); vi.useRealTimers(); }
});

it('does not refresh transfer UI on every frame of a large upload', async () => {
  let updates = 0;
  const t = setup({}, { transferChanged: () => { updates++; } });
  await t.runtime.attach();
  try {
    await t.runtime.manualOffer('bbb');
    t.transports[0]!.isOpen = true;
    for (let i = 0; i < 1000; i++) t.emit('frame', { peer: 'bbb', frame: 'chunk' });
    t.emit('event', { FileQueued: { peer: 'bbb', message_id: 'large', frames: 1000 } });
    await flush();
    expect(t.transports[0]!.sent).toHaveLength(1000);
    expect(t.runtime.progress.has('large')).toBe(false);
    expect(updates).toBeLessThanOrEqual(102);
  } finally { t.runtime.stop(); }
});

it('does not apply pasted answers to automatic offers or to manual responders', async () => {
  const t = setup();
  await t.runtime.attach();
  try {
    t.emit('signal-subscribe', { mailbox: 'mb' });
    t.hub.state = 'online';
    t.emit('event', { DialRequested: { peer: 'bbb', initiator: true } });
    await flush();
    const automatic = vi.spyOn(t.transports[0]!, 'applyAnswer');
    await expect(t.runtime.manualApply('bbb', 'wrong')).rejects.toThrow(/offer/i);
    expect(automatic).not.toHaveBeenCalled();
    await t.runtime.manualAccept('ccc', 'their offer');
    await expect(t.runtime.manualApply('ccc', 'wrong')).rejects.toThrow(/offer/i);
  } finally { t.runtime.stop(); }
});

it('allows retry after a rejected answer but never submits the same offer twice', async () => {
  const t = setup();
  try {
    await t.runtime.manualOffer('bbb');
    const apply = vi.spyOn(t.transports[0]!, 'applyAnswer').mockRejectedValueOnce(new Error('bad reply'));
    await expect(t.runtime.manualApply('bbb', 'bad')).rejects.toThrow('bad reply');
    const pending = t.runtime.manualApply('bbb', 'good');
    await expect(t.runtime.manualApply('bbb', 'duplicate')).rejects.toThrow();
    await pending;
    await expect(t.runtime.manualApply('bbb', 'another')).rejects.toThrow();
    expect(apply).toHaveBeenCalledTimes(2);
  } finally { t.runtime.stop(); }
});

describe('HostedRuntime linked play (game channels)', () => {
  it('renegotiates on the live link, routes renegotiation signals, and carries frames both ways', async () => {
    const onGameBytes = vi.fn();
    const onGameReady = vi.fn();
    const t = setup({}, { onGameBytes, onGameReady });
    await t.runtime.attach();
    try {
      t.emit('signal-subscribe', { mailbox: 'mb' });
      t.hub.state = 'online';
      t.emit('event', { DialRequested: { peer: 'bbb', initiator: true } });
      await flush();
      const transport = t.transports[0]!;
      transport.isOpen = true;

      // Engine asks us to offer: channels are created and the offer sealed out.
      t.emit('event', { GameRenegotiationRequested: { peer: 'bbb' } });
      await flush();
      expect(transport.gameOfferStarted).toBe(true);
      expect(sentSignals(t.calls).at(-1)).toEqual({ peer: 'bbb', kind: 'renegotiate_offer', sdp: 'GAME-OFFER-SDP' });

      // Their renegotiation answer is applied to the same transport.
      t.emit('event', { SignalReceived: { peer: 'bbb', kind: 'RenegotiateAnswer', sdp: 'THEIR-GAME-ANSWER' } });
      await flush();
      expect(transport.appliedGameAnswer).toBe('THEIR-GAME-ANSWER');

      // Engine -> page game frame lands on the transport's game channel.
      t.emit('game-frame', { peer: 'bbb', reliable: false, data: 'CQgH' });
      expect(transport.sentGame).toEqual([{ reliable: false, bytes: [9, 8, 7] }]);

      // Page -> engine: an arrived reliable frame is handed over in order.
      transport.handlers.onGameFrame?.(true, new Uint8Array([0, 0]).buffer);
      await flush();
      expect(t.calls).toContainEqual({
        command: 'game_bytes_received',
        args: { peer: 'bbb', reliable: true, data: 'AAA=' },
      });

      // Channel-open reports reach the engine; decrypted bytes reach the game.
      transport.handlers.onGameChannelOpen?.(false);
      await flush();
      expect(t.calls).toContainEqual({
        command: 'game_channel',
        args: { peer: 'bbb', reliable: false, open: true },
      });
      t.emit('event', { GameBytes: { peer: 'bbb', reliable: true, bytes: 'BQY=' } });
      expect(onGameBytes).toHaveBeenCalledWith('bbb', true, new Uint8Array([5, 6]));
      t.emit('event', { GameReady: { peer: 'bbb' } });
      expect(onGameReady).toHaveBeenCalledWith('bbb');

      // The answering side: their renegotiation offer is answered on the live link.
      t.emit('event', { SignalReceived: { peer: 'ccc', kind: 'Offer', sdp: 'THEIR-OFFER' } });
      await flush();
      const answerer = t.transports.at(-1)!;
      answerer.isOpen = true;
      t.emit('event', { SignalReceived: { peer: 'ccc', kind: 'RenegotiateOffer', sdp: 'THEIR-GAME-OFFER' } });
      await flush();
      expect(answerer.gameAnswerFor).toBe('THEIR-GAME-OFFER');
      expect(sentSignals(t.calls).at(-1)).toEqual({ peer: 'ccc', kind: 'renegotiate_answer', sdp: 'GAME-ANSWER-SDP' });
    } finally { t.runtime.stop(); }
  });

  it('starts the offer when opening a game on a live link says this side offers (no event follows then)', async () => {
    const t = setup();
    await t.runtime.attach();
    try {
      t.emit('signal-subscribe', { mailbox: 'mb' });
      t.hub.state = 'online';
      t.emit('event', { DialRequested: { peer: 'bbb', initiator: true } });
      await flush();
      const transport = t.transports[0]!;
      transport.isOpen = true;
      const invoke = t.bridge.invoke.bind(t.bridge);
      t.bridge.invoke = async (command: string, args?: Record<string, unknown>) => {
        const out = await invoke(command, args);
        return command === 'open_game' ? 'offer_renegotiation' : out;
      };
      expect(await t.runtime.openGame('bbb')).toBe('offer_renegotiation');
      expect(transport.gameOfferStarted).toBe(true);
      expect(sentSignals(t.calls).at(-1)).toEqual({ peer: 'bbb', kind: 'renegotiate_offer', sdp: 'GAME-OFFER-SDP' });
    } finally { t.runtime.stop(); }
  });

  it('takes the game channels down when a sealed reliable frame was not taken by the channel, not for an unreliable one', async () => {
    const t = setup();
    await t.runtime.attach();
    try {
      t.emit('signal-subscribe', { mailbox: 'mb' });
      t.hub.state = 'online';
      t.emit('event', { DialRequested: { peer: 'bbb', initiator: true } });
      await flush();
      const transport = t.transports[0]!;
      transport.isOpen = true;
      transport.gameTaken = false;
      t.emit('game-frame', { peer: 'bbb', reliable: false, data: 'CQgH' });
      await flush();
      expect(transport.gameChannelsClosed).toBe(false);
      t.emit('game-frame', { peer: 'bbb', reliable: true, data: 'CQgH' });
      await flush();
      expect(transport.gameChannelsClosed).toBe(true);
      expect(t.calls).toContainEqual({ command: 'game_channel', args: { peer: 'bbb', reliable: true, open: false } });
    } finally { t.runtime.stop(); }
  });

  it('retries a channel report while the engine is busy, and drops the channels when the game closes or fails', async () => {
    const t = setup();
    await t.runtime.attach();
    try {
      t.emit('signal-subscribe', { mailbox: 'mb' });
      t.hub.state = 'online';
      t.emit('event', { DialRequested: { peer: 'bbb', initiator: true } });
      await flush();
      const transport = t.transports[0]!;
      transport.isOpen = true;
      let busy = 2;
      const invoke = t.bridge.invoke.bind(t.bridge);
      t.bridge.invoke = async (command: string, args?: Record<string, unknown>) => {
        if (command === 'game_channel' && busy-- > 0) throw new Error('Busy');
        return invoke(command, args);
      };
      transport.handlers.onGameChannelOpen?.(true);
      await new Promise((resolve) => setTimeout(resolve, 60));
      expect(t.calls).toContainEqual({ command: 'game_channel', args: { peer: 'bbb', reliable: true, open: true } });

      t.emit('event', { GameClosed: { peer: 'bbb' } });
      expect(transport.gameChannelsClosed).toBe(true);
      transport.gameChannelsClosed = false;
      t.emit('event', { GameFailed: { peer: 'bbb', reason: 'CryptoMismatch' } });
      expect(transport.gameChannelsClosed).toBe(true);
    } finally { t.runtime.stop(); }
  });

  it('closes the game channels when a reliable frame cannot be delivered (Busy), and drops unreliable ones', async () => {
    const t = setup();
    await t.runtime.attach();
    try {
      t.emit('signal-subscribe', { mailbox: 'mb' });
      t.hub.state = 'online';
      t.emit('event', { DialRequested: { peer: 'bbb', initiator: true } });
      await flush();
      const transport = t.transports[0]!;
      transport.isOpen = true;
      const invoke = t.bridge.invoke.bind(t.bridge);
      t.bridge.invoke = async (command: string, args?: Record<string, unknown>) => {
        if (command === 'game_bytes_received') throw new Error('Busy');
        return invoke(command, args);
      };

      transport.handlers.onGameFrame?.(false, new Uint8Array([1]).buffer);
      await flush();
      expect(transport.gameChannelsClosed).toBe(false); // unreliable: silently dropped

      transport.handlers.onGameFrame?.(true, new Uint8Array([2]).buffer);
      await flush();
      expect(transport.gameChannelsClosed).toBe(true);
      expect(t.calls).toContainEqual({
        command: 'game_channel',
        args: { peer: 'bbb', reliable: true, open: false },
      });
      expect(t.calls).toContainEqual({
        command: 'game_channel',
        args: { peer: 'bbb', reliable: false, open: false },
      });
      // Chat link itself was not closed.
      expect(transport.closed).toBe(false);
    } finally { t.runtime.stop(); }
  });

  it('drops reliable frames queued behind one the engine refused, so the game closes cleanly', async () => {
    const t = setup();
    await t.runtime.attach();
    try {
      t.emit('signal-subscribe', { mailbox: 'mb' });
      t.hub.state = 'online';
      t.emit('event', { DialRequested: { peer: 'bbb', initiator: true } });
      await flush();
      const transport = t.transports[0]!;
      transport.isOpen = true;
      const invoke = t.bridge.invoke.bind(t.bridge);
      let refuse = true;
      t.bridge.invoke = async (command: string, args?: Record<string, unknown>) => {
        if (command === 'game_bytes_received' && refuse) { refuse = false; throw new Error('Busy'); }
        return invoke(command, args);
      };
      transport.handlers.onGameFrame?.(true, new Uint8Array([1]).buffer);
      transport.handlers.onGameFrame?.(true, new Uint8Array([2]).buffer);
      await flush();
      expect(transport.gameChannelsClosed).toBe(true);
      expect(t.calls.filter((c) => c.command === 'game_bytes_received')).toEqual([]);
    } finally { t.runtime.stop(); }
  });

  it('ends the game instead of queueing reliable frames without bound when the engine falls behind', async () => {
    const t = setup();
    await t.runtime.attach();
    try {
      t.emit('signal-subscribe', { mailbox: 'mb' });
      t.hub.state = 'online';
      t.emit('event', { DialRequested: { peer: 'bbb', initiator: true } });
      await flush();
      const transport = t.transports[0]!;
      transport.isOpen = true;
      let release: () => void = () => undefined;
      const stalled = new Promise<void>((resolve) => { release = resolve; });
      const invoke = t.bridge.invoke.bind(t.bridge);
      t.bridge.invoke = async (command: string, args?: Record<string, unknown>) => {
        if (command === 'game_bytes_received') await stalled;
        return invoke(command, args);
      };
      for (let i = 0; i < 300; i++) transport.handlers.onGameFrame?.(true, new Uint8Array([i & 0xff]).buffer);
      expect(transport.gameChannelsClosed).toBe(true);
      release();
      await new Promise((resolve) => setTimeout(resolve, 20));
      // The backlog went with the channels instead of reaching the engine late.
      expect(t.calls.filter((c) => c.command === 'game_bytes_received')).toEqual([]);
    } finally { t.runtime.stop(); }
  });
});

it('rejects cancelled replies and does not recreate a transport after shutdown', async () => {
  const t = setup();
  await t.runtime.manualOffer('bbb');
  const pending = t.runtime.manualApply('bbb', 'answer');
  t.runtime.cancelManual();
  await expect(pending).rejects.toThrow(/ended/);
  t.runtime.stop();
  await expect(t.runtime.manualOffer('bbb')).rejects.toThrow();
  expect(t.transports).toHaveLength(1);
});

it('publishes through another connected relay hub when its mailbox hub is still reconnecting', async () => {
  const hubs=new Map<string,FakeHub>();
  const t=setup({}, {createHub:()=>{
    const hub=new FakeHub();
    const start=hub.start.bind(hub);
    hub.start=(mailbox,onBlob)=>{start(mailbox,onBlob);hubs.set(mailbox,hub);};
    hub.status=()=>hub.mailbox==='slow'?'connecting':'online';
    return hub;
  }});
  await t.runtime.attach();
  try {
    t.emit('signal-subscribe',{mailbox:'slow'});
    t.emit('signal-subscribe',{mailbox:'healthy'});
    t.emit('signal-put',{mailbox:'slow',blob:encodeBlob(blob()),kind:'stored',ttlSec:60});
    await flush();
    expect([...hubs].filter(([m])=>m!=='slow').flatMap(([,h])=>h.puts)).toContainEqual({mailbox:'slow',kind:'msg'});
  }finally{t.runtime.stop();}
});

it('uses another online relay hub immediately if the preferred one refuses a publish', async () => {
  const hubs=new Map<string,FakeHub>();
  const t=setup({}, {createHub:()=>{
    const hub=new FakeHub();
    const start=hub.start.bind(hub);
    hub.start=(mailbox,onBlob)=>{start(mailbox,onBlob);hubs.set(mailbox,hub);};
    hub.status=()=> 'online';
    const put=hub.put.bind(hub);
    hub.put=async (mailbox,blob,opts)=>{if(hub.mailbox==='preferred')throw new Error('Temporary publication failure'); await put(mailbox,blob,opts);};
    return hub;
  }});
  await t.runtime.attach();
  try {
    t.emit('signal-subscribe',{mailbox:'preferred'});
    t.emit('signal-subscribe',{mailbox:'healthy'});
    t.emit('signal-put',{mailbox:'preferred',blob:encodeBlob(blob()),kind:'live',ttlSec:60});
    await flush();
    expect([...hubs].filter(([m])=>m!=='preferred').flatMap(([,h])=>h.puts)).toContainEqual({mailbox:'preferred',kind:'sig'});
  }finally{t.runtime.stop();}
});

it('abandons a pending connection that used old internet relay settings so it can redial immediately', async () => {
  const network={forceRelay:true};
  let turn='turn:old.example.invalid:3478';
  const t=setup(network,{rtcConfig:()=>({iceTransportPolicy:'relay',iceServers:[{urls:turn}]})});
  await t.runtime.attach();
  try {
    t.emit('signal-subscribe',{mailbox:'mb'});t.hub.state='online';
    t.emit('event',{DialRequested:{peer:'bbb',initiator:true}});
    await flush();
    expect(t.transports).toHaveLength(1);
    turn='turn:new.example.invalid:3478';
    t.runtime.reloadNetwork();
    expect(t.transports[0]!.closed).toBe(true);
    t.emit('event',{DialRequested:{peer:'bbb',initiator:true}});
    await flush();
    expect(t.transports).toHaveLength(2);
    expect(t.calls.some(c=>c.command==='reset_dial_backoff')).toBe(true);
  }finally{t.runtime.stop();}
});

it.each(['OFFLINE_ONLY', 'PRIVATE_NETWORK'])('pauses relay and WebRTC traffic in %s and restores subscriptions in Automatic', async (mode) => {
  const network = { transportMode: 'AUTOMATIC' };
  const t = setup(network);
  try {
    await t.runtime.attach();
    t.hub.state = 'online';
    t.emit('signal-subscribe', { mailbox: 'mb' });
    const priorCallback = t.hub.onBlob;
    expect(priorCallback).toBeTruthy();
    await t.runtime.manualOffer('bbb');

    network.transportMode = mode;
    t.runtime.reloadNetwork();
    expect(t.transports[0]?.closed).toBe(true);
    expect(t.hub.stopped).toBe(true);
    expect(t.runtime.signalingStatus()).toBe('idle');
    priorCallback?.(blob());
    t.emit('signal-put', { mailbox: 'mb', blob: encodeBlob(blob()), kind: 'stored', ttlSec: 30 });
    await expect(t.runtime.manualOffer('bbb')).rejects.toThrow('WebRTC is disabled');
    if (mode === 'PRIVATE_NETWORK') {
      await expect(t.runtime.connectBluetooth('bbb')).rejects.toThrow('Bluetooth is disabled');
    }
    expect(t.calls.some(({ command }) => command === 'signal_blob')).toBe(false);
    expect(t.hub.puts).toHaveLength(0);

    network.transportMode = 'AUTOMATIC';
    t.runtime.reloadNetwork();
    expect(t.runtime.signalingStatus()).toBe('online');
    await expect(t.runtime.manualOffer('bbb')).resolves.toBe('OFFER-SDP');
  } finally {
    t.runtime.stop();
  }
});
