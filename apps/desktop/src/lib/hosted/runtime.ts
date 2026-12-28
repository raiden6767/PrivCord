/**
 * The page-side adapters for the hosted Rust engine: WebRTC links and the relay (Nostr) sockets. The engine decides who to
 * talk to and what to say; this file opens the radios and does it. It mirrors the Android `RustChatEngine` adapter, including
 * what that one learned the hard way:
 *
 *  - frames go OUT per friend in order, waiting while the data channel's buffer is full (a photo is hundreds of frames);
 *  - frames come IN to the engine strictly in order (see `HostedEngine`);
 *  - a relay `put` waits for a socket that is online instead of failing while the sockets are still opening;
 *  - a dial that could not have worked (relays not online yet) does not use up the engine's retry delay, and the dial is
 *    repeated the moment the relays come online.
 */
import {
  allowsAutomaticBluetooth,
  allowsBluetoothTransport,
  allowsInternetTransport,
  classifyPath,
  decodeBlob,
  encodeBlob,
  mailboxFor,
  selectedPairFromStats,
  type NetworkConfig,
} from '@duochat/protocol';
import { HostedEngine, type PathName } from '../engineBridge';
import { BleTransport, type BleHandlers } from '../ble';
import { getBleBridge } from '../bleLink';
import { PeerTransport, type PeerTransportHandlers } from '../p2p';
import type { SignalingStatus } from '../signalingStatus';
import { diag } from '../diag';
import type { LinkFacts } from './shape';

/** What the runtime needs from a WebRTC link (`PeerTransport` is one; tests use a fake). */
export interface LinkTransport {
  readonly isOpen: boolean;
  candidates: { host: number; srflx: number; relay: number } | null;
  iceState: string | null;
  createOffer(): Promise<string>;
  acceptOffer(sdp: string): Promise<string>;
  applyAnswer(sdp: string): Promise<void>;
  sendText(text: string): boolean;
  drain(highWater?: number, timeoutMs?: number): Promise<boolean>;
  getStats(): Promise<RTCStatsReport | null>;
  close(): void;
  // Linked play (optional so test fakes need not grow them): binary game
  // channels added to the live connection by renegotiation.
  beginGameRenegotiation?(): Promise<string>;
  acceptGameRenegotiation?(sdp: string): Promise<string>;
  applyGameAnswer?(sdp: string): Promise<void>;
  sendGame?(data: Uint8Array, reliable: boolean): boolean;
  isGameOpen?(reliable: boolean): boolean;
  closeGameChannels?(): void;
}

/** What the runtime needs from a Bluetooth link (`BleTransport` is one; tests use a fake). */
export interface BleLike {
  readonly isOpen: boolean;
  connect(secret: Uint8Array, timeoutSecs?: number): Promise<void>;
  sendText(text: string): boolean;
  close(): void;
}

/** What the runtime needs from the relay sockets of one mailbox. In the app the native Rust socket worker owns them (see
 * `nativeSignaling`); this is the seam the tests fill with a fake. */
export interface RelayHub {
  start(mailbox: string, onBlob: (blob: ReturnType<typeof decodeBlob> & object) => void): void;
  put(mailbox: string, blob: ReturnType<typeof decodeBlob> & object, opts: { kind: 'sig' | 'msg'; ttlSec: number }): Promise<void>;
  status(): SignalingStatus;
  stop(): void;
}

export interface RuntimeOptions {
  engine: HostedEngine;
  network: () => NetworkConfig;
  rtcConfig: () => RTCConfiguration;
  /** Something changed that the screens show: build the state again. */
  changed: () => void;
  transferChanged?: () => void;
  createTransport?: (rtc: RTCConfiguration, handlers: PeerTransportHandlers) => LinkTransport;
  createHub?: (network: NetworkConfig) => RelayHub;
  /** A Bluetooth link, or null when this computer has no Bluetooth the app can use. */
  createBle?: (handlers: BleHandlers) => Promise<BleLike | null>;
  now?: () => number;
  /**
   * The desktop shell owns the relay sockets (so they run with the window closed): the page opens none, and learns
   * whether they are online from the shell (`signal-status` events, and this for the state when the page opens).
   */
  nativeSignaling?: () => Promise<boolean>;
  /** Linked play: one decrypted game frame from a peer. Absent: frames are dropped. */
  onGameBytes?: (peer: string, reliable: boolean, data: Uint8Array) => void;
  /** Linked play: both game channels to a peer are open. */
  onGameReady?: (peer: string) => void;
  /** Linked play: the game link to a peer failed (`reason` is the engine's stable code). */
  onGameFailed?: (peer: string, reason: string) => void;
  /** Linked play: the game channels to a peer closed. */
  onGameClosed?: (peer: string) => void;
}

// Both peers may gather candidates for 12 seconds each. Leave time for
// signaling and connectivity checks before replacing a pending offer.
const OFFER_TIMEOUT_MS = 35_000;
const PUT_WAIT_MS = 30_000;
const PUT_RETRY_MS = 100;

interface Link {
  transport: LinkTransport;
  relayOnly: boolean;
  /** Configuration used for this attempt; kept only in memory, never logged. */
  rtcKey: string;
  startedAt: number;
  incomingOffer?: string;
  localAnswer?: string;
  applyingAnswer?: boolean;
  awaitingManualAnswer?: boolean;
  /** The engine was told this link is up (so it must be told when it goes). */
  up?: boolean;
  /** Frames the engine wants sent, in order. */
  outbound: string[];
  /** Approximate queued UTF-16 code units; protects the webview from an unresponsive data channel. */
  outboundChars: number;
  writing: boolean;
  closing: boolean;
  /** Made by hand (manual connection codes): automatic dialing leaves it alone while it waits for the other side. */
  manual: boolean;
}

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
const STALLED_INCOMING_MS = 90_000;
/** Bound queued frame memory while a peer's data channel is stalled (about 8 MiB of JS string storage). */
const OUTBOUND_QUEUE_MAX_CHARS = 4 * 1024 * 1024;
/** Most arrived reliable game frames from one peer waiting for the engine. A friend can push frames faster than
 * the engine takes them (a data channel has no back-pressure on the receiving side); past this the game ends instead of
 * the queue growing without bound. */
const GAME_INBOUND_MAX = 256;

export function isTransferUpdate(event: unknown): boolean {
  if (!event || typeof event !== 'object') return false;
  const e = event as Record<string, Record<string, unknown> | undefined>;
  return !!(e.FileIncoming || e.FileQueued || (e.FileProgress && Number(e.FileProgress.percent) < 100));
}

const PATH_NAMES: Record<string, PathName> = {
  'direct-lan': 'direct_lan',
  'direct-nat': 'direct_nat',
  relayed: 'relayed',
  bluetooth: 'bluetooth',
  unknown: 'unknown',
};

export class HostedRuntime {
  private readonly links = new Map<string, Link>();
  private readonly hubs = new Map<string, RelayHub>();
  private readonly mailboxes = new Set<string>();
  /** With the shell's relay sockets: whether they are online. */
  private nativeOnline = false;
  private readonly attempts = new Map<string, number>();
  private readonly heard = new Set<string>();
  private readonly ble = new Map<string, BleLike>();
  private readonly manualBle = new WeakSet<BleLike>();
  private bleBusy = false;
  private automaticBle?: { peer: string; link: BleLike };
  private readonly bleNext = new Map<string, { at: number; attempt: number }>();
  private readonly unsubscribe: (() => void)[] = [];
  private ownUid = '';
  private stopped = false;
  private wasOnline = false;
  private expiry?: ReturnType<typeof setTimeout>;
  private watcher: ReturnType<typeof setInterval> | null = null;

  /** 0..1 for files being sent or received, by message id (read by the state shaper). */
  readonly progress = new Map<string, number>();
  readonly incoming = new Map<string, { conversation: string; sender: string; name: string; size: number; since: number; moved: number }>();
  /** Per outgoing file transfer: how many frames it is, and the queued-frame count at which it is complete. */
  private readonly sending = new Map<string, { peer: string; frames: number; end: number }>();
  private readonly written = new Map<string, number>();
  private readonly queuedTotal = new Map<string, number>();
  /** Friends the engine sent a frame to with no link here, and was told so (until that `link_down` is done). */
  private readonly orphaned = new Set<string>();
  /** Reliable game frames reach the engine in arrival order, through this chain (never retried: see deliverGameFrame). */
  private gameInbound: Promise<void> = Promise.resolve();
  /** Per peer, bumped whenever the game channels are taken down: reliable frames queued before that are stale. */
  private gameEpoch = new Map<string, number>();
  private gameQueued = new Map<string, number>();

  constructor(private readonly o: RuntimeOptions) {}

  setOwnUid(uid: string): void {
    if (uid && uid !== this.ownUid && !this.o.nativeSignaling) void this.listenOnOwnMailbox(uid);
    this.ownUid = uid;
  }

  /**
   * The engine subscribes to our own mailbox as soon as it starts, which can be before the page is listening to its events
   * (an event nobody heard is gone). Everything friends send us arrives there, so the page opens it on its own, from the
   * same derivation the engine uses. Opening it again when the engine's event arrives is harmless.
   */
  private async listenOnOwnMailbox(uid: string): Promise<void> {
    const mailbox = await mailboxFor(uid);
    if (!this.stopped && uid === this.ownUid && !this.mailboxes.has(mailbox)) this.subscribe(mailbox);
  }

  private now(): number {
    return (this.o.now ?? Date.now)();
  }

  /** Start listening to what the engine asks for. */
  async attach(): Promise<void> {
    const on = async <T>(event: string, handler: (payload: T) => void) => {
      if (this.stopped) return;
      const off = await this.o.engine.on(event, (payload) => {
        if (!this.stopped) handler(payload as T);
      });
      if (this.stopped) off();
      else this.unsubscribe.push(off);
    };
    await on('event', (e: unknown) => this.onEngineEvent(e));
    await on('frame', (p: { peer: string; frame: string }) => this.onFrame(p.peer, p.frame));
    await on('game-frame', (p: { peer: string; reliable: boolean; data: string }) => {
      const reliable = p.reliable === true;
      const taken = this.links.get(p.peer)?.transport.sendGame?.(fromBase64(p.data ?? ''), reliable) ?? false;
      // The engine already sealed this frame, so a reliable one that was not taken leaves a gap the friend would
      // fail on: take the game channels down and let them reopen with a resync. A lost unreliable frame is just lost.
      if (!taken && reliable) this.closeGameChannels(p.peer);
    });
    await on('close', (p: { peer: string }) => {
      const ble = this.ble.get(p.peer);
      this.closeLink(p.peer, true);
      this.ble.delete(p.peer);
      ble?.close();
      if (ble) {
        this.clearPeerTransfers(p.peer);
        this.o.changed();
      }
    });
    // Idempotent: the engine subscribes again whenever signaling comes back, and reopening a socket that is already open
    // would take it offline and start that over.
    await on('signal-subscribe', (p: { mailbox: string }) => {
      if (!this.mailboxes.has(p.mailbox)) this.subscribe(p.mailbox);
    });
    await on('signal-unsubscribe', (p: { mailbox: string }) => this.unsubscribeMailbox(p.mailbox));
    await on('signal-put', (p: { mailbox: string; blob: string; kind: string; ttlSec: number }) => void this.put(p));
    if (this.o.nativeSignaling) {
      let receivedStatus = false;
      await on('signal-status', (p: { online: boolean }) => {
        receivedStatus = true;
        const online = p.online === true;
        if (online !== this.nativeOnline) diag('net', 'native relay status', online ? 'online' : 'offline');
        this.nativeOnline = online;
        this.checkOnline();
      });
      if (this.stopped) return;
      const initial = await this.o.nativeSignaling().catch(() => false);
      if (this.stopped) return;
      if (!receivedStatus) {
        this.nativeOnline = initial;
        this.checkOnline();
      }
      diag('net', 'native relay status at start', this.nativeOnline ? 'online' : 'offline');
    }
    // Dial everyone the moment the relays come online instead of waiting out the engine's retry delay.
    if (this.stopped) return;
    // Native sockets already signal every transition. Poll only the legacy page-owned hubs.
    if (!this.o.nativeSignaling && this.o.createHub) this.watcher = setInterval(() => this.checkOnline(), 1_000);
  }

  stop(): void {
    this.stopped = true;
    if (this.watcher) clearInterval(this.watcher);
    for (const off of this.unsubscribe.splice(0)) off();
    if (this.expiry !== undefined) clearTimeout(this.expiry);
    for (const link of this.links.values()) {
      link.closing = true;
      link.outbound.length = 0;
      link.outboundChars = 0;
      link.transport.close();
    }
    this.progress.clear();
    this.incoming.clear();
    this.sending.clear();
    this.queuedTotal.clear();
    this.written.clear();
    this.links.clear();
    for (const b of this.ble.values()) b.close();
    this.ble.clear();
    for (const hub of this.hubs.values()) hub.stop();
    this.hubs.clear();
    this.mailboxes.clear();
  }

  /* ------------------------------------------------------------------ what the screens ask about */

  signalingStatus(): SignalingStatus {
    if (!allowsInternetTransport(this.o.network().transportMode)) return 'idle';
    if (this.o.nativeSignaling) return this.nativeOnline ? 'online' : 'connecting';
    const states = [...this.hubs.values()].map((h) => h.status());
    if (states.includes('online')) return 'online';
    if (states.includes('connecting')) return 'connecting';
    return states.length === 0 ? 'idle' : 'error';
  }

  factsFor(uid: string): LinkFacts | undefined {
    const attempts = this.attempts.get(uid);
    if (!attempts) return undefined;
    const link = this.links.get(uid);
    return {
      attempts,
      sawPeerReply: this.heard.has(uid),
      localCandidates: link?.transport.candidates ?? null,
      iceState: link?.transport.iceState ?? null,
    };
  }

  /** The network settings changed: reopen the relay sockets of every mailbox with the new settings. */
  reloadNetwork(): void {
    const network = this.o.network();
    const rtcKey = JSON.stringify(this.o.rtcConfig());
    for (const [peer, link] of this.links) {
      if (!allowsInternetTransport(network.transportMode) || network.torMode ||
          (network.forceRelay && !link.relayOnly)) {
        this.closeLink(peer, true);
      } else if (!link.transport.isOpen && !link.manual && link.rtcKey !== rtcKey) {
        // A pending connection using the previous TURN/STUN settings will not pick up corrected settings.
        this.closeLink(peer, false);
        void this.o.engine.call('reset_dial_backoff', { peer }).catch(() => undefined);
      }
    }
    const search = this.automaticBle;
    if (!allowsAutomaticBluetooth(network.transportMode) && search &&
        !search.link.isOpen && this.ble.get(search.peer) === search.link) {
      this.automaticBle = undefined;
      this.ble.delete(search.peer);
      search.link.close();
    }
    if (!allowsBluetoothTransport(network.transportMode) || !network.bluetooth) {
      for (const [peer, link] of [...this.ble]) {
        if (allowsBluetoothTransport(network.transportMode) && this.manualBle.has(link)) continue;
        const wasOpen = link.isOpen;
        this.ble.delete(peer);
        link.close();
        if (wasOpen && !this.isOpen(peer)) {
          this.clearPeerTransfers(peer);
          if (!this.stopped) void this.o.engine.linkDown(peer).catch(() => undefined);
          this.o.changed();
        }
      }
    }
    // With the shell's sockets, saving the settings already handed them over (network.ts).
    if (this.o.nativeSignaling) return;
    for (const mailbox of this.mailboxes) this.subscribe(mailbox);
  }

  isOpen(uid: string): boolean {
    return this.links.get(uid)?.transport.isOpen === true;
  }

  /* ------------------------------------------------------------------ Bluetooth */

  async bluetoothAvailable(): Promise<boolean> {
    if (this.o.createBle) return (await this.o.createBle({ onOpen() {}, onClose() {}, onFrame() {}, onError() {} })) !== null;
    return (await getBleBridge()) !== null;
  }

  /** Search for one friend over Bluetooth (no internet needed, within radio range). The engine runs the encrypted handshake. */
  async connectBluetooth(peer: string, manual = true): Promise<void> {
    const network = this.o.network();
    if (this.stopped) throw new Error('The engine is not ready yet.');
    if (!allowsBluetoothTransport(network.transportMode) || (!manual && (!network.bluetooth || !allowsAutomaticBluetooth(network.transportMode)))) {
      throw new Error('Bluetooth is disabled by the current connection settings.');
    }
    if (this.isOpen(peer) || this.ble.get(peer)?.isOpen) return;
    if (this.bleBusy) throw new Error('Already searching over Bluetooth.');
    if (this.ble.size > 0) throw new Error('Bluetooth is already in use for another friend.');
    // Claim the single scan slot before the first await: simultaneous dial requests must not start concurrent scans.
    this.bleBusy = true;
    diag('ble', 'nearby search started', `manual=${manual}`);
    let link: BleLike | null = null;
    let inbound = Promise.resolve();
    const eligible = () => {
      const current = this.o.network();
      return !this.stopped && allowsBluetoothTransport(current.transportMode) &&
        (manual || (current.bluetooth && allowsAutomaticBluetooth(current.transportMode))) && !this.isOpen(peer) && !this.links.get(peer)?.manual;
    };
    const handlers: BleHandlers = {
      onOpen: () => {
        if (!link) return;
        if (this.automaticBle?.link === link) this.automaticBle = undefined;
        if (this.ble.get(peer) !== link || !eligible()) {
          if (this.ble.get(peer) === link) this.ble.delete(peer);
          link.close();
          return;
        }
        // A pending automatic WebRTC negotiation must not replace the radio handshake.
        this.closeLink(peer, false);
        this.bleNext.delete(peer);
        diag('ble', 'nearby link opened');
        // Bluetooth is not encrypted: the engine does the secure-channel handshake itself ("layered").
        const opened = link;
        inbound = this.o.engine.linkUp(peer, 'bluetooth', 'layered').catch(() => {
          if (this.ble.get(peer) !== opened) return;
          this.ble.delete(peer);
          opened.close();
          diag('ble', 'Bluetooth link registration failed');
          this.o.changed();
        });
        this.o.changed();
      },
      onClose: () => {
        if (this.automaticBle?.link === link) this.automaticBle = undefined;
        if (this.ble.get(peer) !== link) return;
        this.ble.delete(peer);
        diag('ble', 'nearby link closed');
        if (!this.isOpen(peer)) {
          this.clearPeerTransfers(peer);
          if (!this.stopped) void this.o.engine.linkDown(peer).catch(() => undefined);
        }
        this.o.changed();
      },
      onFrame: (data) => {
        if (!this.stopped && link?.isOpen && this.ble.get(peer) === link) {
          inbound = inbound.then(async () => {
            if (!this.stopped && this.ble.get(peer) === link) await this.o.engine.frameReceived(peer, data);
          }).catch(() => {
            if (this.stopped || this.ble.get(peer) !== link) return;
            diag('ble', 'incoming frame could not be processed; reconnecting');
            link?.close();
          });
        }
      },
      onError: () => diag('ble', 'Bluetooth transport error'),
    };
    try {
      link = this.o.createBle
        ? await this.o.createBle(handlers)
        : await getBleBridge().then((bridge) => (bridge ? new BleTransport(bridge, handlers) : null));
      if (!link) throw new Error('Bluetooth is not available in this build or on this computer.');
      const secretHex = await this.o.engine.call<string>('ble_secret', { peer });
      if (!eligible()) throw new Error('Bluetooth search was cancelled.');
      if (manual) this.manualBle.add(link);
      this.ble.set(peer, link);
      if (!manual) this.automaticBle = { peer, link };
      await link.connect(Uint8Array.from(secretHex.match(/../g) ?? [], (h) => Number.parseInt(h, 16)));
    } catch (error) {
      diag('ble', 'nearby search ended without a link', `manual=${manual}`);
      if (this.automaticBle?.link === link) this.automaticBle = undefined;
      if (this.ble.get(peer) === link) this.ble.delete(peer);
      link?.close();
      throw error;
    } finally {
      this.bleBusy = false;
    }
  }

  /** The engine asked for a dial: try Bluetooth too (one search at a time, backing off), as the old engine did. */
  private maybeBluetooth(peer: string): void {
    const network = this.o.network();
    if (!allowsAutomaticBluetooth(network.transportMode) || !network.bluetooth || this.bleBusy || this.ble.get(peer)?.isOpen || this.isOpen(peer)) return;
    const now = this.now();
    if (this.ble.size || this.links.get(peer)?.manual) return;
    const next = this.bleNext.get(peer) ?? { at: 0, attempt: 0 };
    if (now < next.at) return;
    this.bleNext.set(peer, { at: now + Math.min(120_000, 15_000 * 2 ** Math.min(next.attempt, 3)), attempt: next.attempt + 1 });
    void this.connectBluetooth(peer, false).catch(() => undefined); // the next try backs off further
  }

  /* ------------------------------------------------------------------ manual connection codes */

  /** Start a link by hand: the offer to send to the friend. */
  async manualOffer(peer: string): Promise<string> {
    const link = this.newLink(peer);
    link.manual = true;
    try {
      const offer = await link.transport.createOffer();
      if (this.links.get(peer) !== link) throw new Error('This connection attempt ended.');
      link.awaitingManualAnswer = true;
      return offer;
    } catch (error) {
      if (this.links.get(peer) === link) this.closeLink(peer, false);
      throw error;
    }
  }

  /** The friend's offer, answered by hand: the answer to send back. */
  async manualAccept(peer: string, sdp: string): Promise<string> {
    const link = this.newLink(peer);
    link.manual = true;
    try {
      const answer = await link.transport.acceptOffer(sdp);
      if (this.links.get(peer) !== link) throw new Error('This connection attempt ended.');
      return answer;
    } catch (error) {
      if (this.links.get(peer) === link) this.closeLink(peer, false);
      throw error;
    }
  }

  /** The friend's answer to our offer. */
  async manualApply(peer: string, sdp: string): Promise<void> {
    const link = this.links.get(peer);
    if (!link?.manual || !link.awaitingManualAnswer || link.transport.isOpen) throw new Error('There is no offer waiting for that friend. Start again from "Make an offer".');
    link.awaitingManualAnswer = false;
    try {
      await link.transport.applyAnswer(sdp);
      if (this.links.get(peer) !== link) throw new Error('This connection attempt ended.');
    } catch (error) {
      if (this.links.get(peer) === link) link.awaitingManualAnswer = true;
      throw error;
    }
  }

  cancelManual(): void {
    for (const [peer, link] of [...this.links]) if (link.manual && !link.transport.isOpen) this.closeLink(peer, false);
  }

  /* ------------------------------------------------------------------ linked play (game channels) */

  /** Ask the engine to open linked play with a peer. Resolves to its action string.
   * `offer_renegotiation` (this side creates the channels) starts the offer here: with the link and caps already up,
   * no `GameRenegotiationRequested` event follows. */
  async openGame(peer: string): Promise<string> {
    const action = String(await this.o.engine.call('open_game', { peer }));
    if (action === 'offer_renegotiation') await this.beginGameRenegotiation(peer);
    return action;
  }

  closeGame(peer: string): void {
    void this.o.engine.call('close_game', { peer }).catch(() => undefined);
  }

  /** Send one plaintext game frame. Resolves false when the engine did not take it. */
  async sendGame(peer: string, reliable: boolean, data: Uint8Array): Promise<boolean> {
    try {
      await this.o.engine.sendGame(peer, reliable, data);
      return true;
    } catch {
      return false;
    }
  }

  /**
   * Hand one arrived game frame to the engine. Unlike chat frames this is
   * never retried on Busy: Busy means the frame was not delivered, and for a
   * reliable frame the game channels then close and reopen with a resync
   * (the engine's adapter contract). Unreliable frames are simply dropped.
   * Reliable frames are chained so they reach the engine in arrival order.
   */
  private deliverGameFrame(peer: string, reliable: boolean, data: Uint8Array): Promise<void> {
    const epoch = this.gameEpoch.get(peer) ?? 0;
    const run = async () => {
      // After a refused reliable frame the channels went down; frames queued behind it would reach the engine with a
      // gap in the counters (before the close report does) and end the game as a crypto mismatch, not a clean close.
      if (reliable && (this.gameEpoch.get(peer) ?? 0) !== epoch) return;
      try {
        await this.o.engine.gameBytesReceived(peer, reliable, data);
      } catch {
        if (reliable) this.closeGameChannels(peer);
      }
    };
    if (!reliable) return run();
    const waiting = this.gameQueued.get(peer) ?? 0;
    if (waiting >= GAME_INBOUND_MAX) {
      this.closeGameChannels(peer);
      return Promise.resolve();
    }
    this.gameQueued.set(peer, waiting + 1);
    const queued = () => run().finally(() => {
      const left = (this.gameQueued.get(peer) ?? 1) - 1;
      if (left > 0) this.gameQueued.set(peer, left);
      else this.gameQueued.delete(peer);
    });
    const next = this.gameInbound.then(queued, queued);
    this.gameInbound = next.then(() => undefined, () => undefined);
    return next;
  }

  private closeGameChannels(peer: string): void {
    this.gameEpoch.set(peer, (this.gameEpoch.get(peer) ?? 0) + 1);
    this.links.get(peer)?.transport.closeGameChannels?.();
    void this.o.engine.gameChannel(peer, true, false).catch(() => undefined);
    void this.o.engine.gameChannel(peer, false, false).catch(() => undefined);
  }

  private async beginGameRenegotiation(peer: string): Promise<void> {
    const link = this.links.get(peer);
    if (!link || !link.transport.isOpen || !link.transport.beginGameRenegotiation) return;
    try {
      const sdp = await link.transport.beginGameRenegotiation();
      if (this.links.get(peer) !== link) return;
      await this.send_signal(peer, 'renegotiate_offer', sdp);
    } catch {
      diag('link', 'game renegotiation could not start');
    }
  }

  /* ------------------------------------------------------------------ engine events */

  /** Engine events are serde JSON: unit variants are strings (`"Ready"`), the others `{ Name: {..} }`. */
  private onEngineEvent(event: unknown): void {
    if (typeof event === 'object' && event !== null) {
      const e = event as Record<string, Record<string, unknown>>;
      if (e.DialRequested) {
        this.initiatorOf.set(String(e.DialRequested.peer), e.DialRequested.initiator === true);
        diag('link', 'dial requested', e.DialRequested.initiator === true ? 'offer side' : 'answer side');
        void this.dial(String(e.DialRequested.peer), e.DialRequested.initiator === true);
      }
      else if (e.SignalReceived) {
        diag('link', 'signaling message received', String(e.SignalReceived.kind));
        void this.onSignal(String(e.SignalReceived.peer), String(e.SignalReceived.kind), (e.SignalReceived.sdp as string | null) ?? null);
      }
      else if (e.GameRenegotiationRequested) {
        void this.beginGameRenegotiation(String(e.GameRenegotiationRequested.peer));
      } else if (e.GameBytes) {
        const g = e.GameBytes;
        this.o.onGameBytes?.(String(g.peer), g.reliable === true, fromBase64(String(g.bytes ?? '')));
      } else if (e.GameReady) {
        this.o.onGameReady?.(String(e.GameReady.peer));
      } else if (e.GameFailed) {
        // The engine is done with this game: drop the channels too, or a later open would find them still there,
        // see no "open" event for them, and time out.
        this.links.get(String(e.GameFailed.peer))?.transport.closeGameChannels?.();
        this.o.onGameFailed?.(String(e.GameFailed.peer), String(e.GameFailed.reason));
      } else if (e.GameClosed) {
        this.links.get(String(e.GameClosed.peer))?.transport.closeGameChannels?.();
        this.o.onGameClosed?.(String(e.GameClosed.peer));
      }
      else if (e.Lagged) {
        // Missed events may include a transfer's closing 100%: an outgoing file's ring would then spin forever. Drop the
        // bars nothing else expires; a transfer still moving shows again with its next progress event.
        for (const id of this.progress.keys()) if (!this.incoming.has(id) && !this.sending.has(id)) this.progress.delete(id);
      }
      else if (e.FileProgress) {
        const id = String(e.FileProgress.message_id);
        const percent = Number(e.FileProgress.percent);
        if (percent >= 100) {
          this.progress.delete(id);
          this.incoming.delete(id);
        } else {
          this.progress.set(id, percent / 100);
          // Still moving: a placeholder is only dropped when it has stalled (see expireTransfers).
          const f = this.incoming.get(id);
          if (f) f.moved = this.now();
        }
      } else if (e.FileIncoming) {
        const id = String(e.FileIncoming.message_id);
        const conversation = String(e.FileIncoming.conversation);
        this.incoming.set(id, {
          conversation,
          sender: String(e.FileIncoming.sender ?? conversation.replace(/^chan:/, '')),
          name: String(e.FileIncoming.name),
          size: Number(e.FileIncoming.size),
          since: this.now(),
          moved: this.now(),
        });
        if (!this.progress.has(id)) this.progress.set(id, 0);
      } else if (e.FileQueued) {
        const peer = String(e.FileQueued.peer);
        const id = String(e.FileQueued.message_id);
        const frames = Math.max(1, Number(e.FileQueued.frames));
        this.sending.set(id, { peer, frames, end: this.queuedTotal.get(peer) ?? 0 });
        this.showSendProgress(id);
      } else if (e.MessageAdded) {
        // The last chunk is the file arriving whole: the real message replaces its bubble.
        this.incoming.delete(String(e.MessageAdded.message_id));
        this.progress.delete(String(e.MessageAdded.message_id));
      }
    }
    if (this.incoming.size || this.expiry !== undefined) this.scheduleExpiry();
    if (isTransferUpdate(event)) (this.o.transferChanged ?? this.o.changed)();
    else this.o.changed();
  }

  /* ------------------------------------------------------------------ WebRTC links */

  /**
   * Who sends the offer on a link is the engine's decision (it knows which of our addresses the link is on, so another
   * device of the same account gets it right). We keep its last answer for each friend; only before it has spoken do we
   * compare ids.
   */
  private readonly initiatorOf = new Map<string, boolean>();

  private isInitiator(peer: string): boolean {
    return this.initiatorOf.get(peer) ?? this.ownUid < peer;
  }

  private hubsOnline(): boolean {
    return this.signalingStatus() === 'online';
  }

  private dialClock(): number {
    return this.o.now?.() ?? performance.now();
  }

  private async dial(peer: string, initiator: boolean): Promise<void> {
    if (this.stopped) return;
    const network = this.o.network();
    if (allowsBluetoothTransport(network.transportMode)) this.maybeBluetooth(peer);
    if (!allowsInternetTransport(network.transportMode) || network.torMode) return; // local-only or private mode: never start WebRTC
    if (this.isOpen(peer) || this.ble.get(peer)?.isOpen) return;
    const waiting = this.links.get(peer);
    if (waiting?.manual && !waiting.transport.isOpen) return; // a code is out: leave it alone
    if (!this.hubsOnline()) {
      // The relays are not up yet, so this try could not have worked. Do not let it count against the retry delay: the
      // engine asks again at its next tick, and `checkOnline` dials the moment the relays are up.
      void this.o.engine.call('reset_dial_backoff', { peer }).catch(() => undefined);
      return;
    }
    const existing = this.links.get(peer);
    const now = this.dialClock();
    if (existing && !existing.transport.isOpen && now - existing.startedAt < OFFER_TIMEOUT_MS) return;
    this.attempts.set(peer, (this.attempts.get(peer) ?? 0) + 1);
    if (initiator) await this.offer(peer);
    else await this.send_signal(peer, 'ready').catch(() => diag('link', 'ready signal failed'));
  }

  private async send_signal(peer: string, kind: 'ready' | 'offer' | 'answer' | 'renegotiate_offer' | 'renegotiate_answer', sdp?: string): Promise<void> {
    await this.o.engine.call('send_signal', { peer, kind, sdp });
  }

  private newLink(peer: string): Link {
    if (this.stopped) throw new Error('The engine is not ready yet.');
    // Private mode: a WebRTC connection would go around Tor and show our address, so there are none.
    if (this.ble.get(peer)?.isOpen) throw new Error('This friend is already connected over Bluetooth.');
    if (this.o.network().torMode) throw new Error('Direct connections are off in private mode (Tor).');
    if (!allowsInternetTransport(this.o.network().transportMode)) {
      throw new Error('WebRTC is disabled by the current connection mode.');
    }
    // An open link being replaced (the friend dialled again after their side dropped) is reported down: otherwise the
    // engine kept sending its session's frames into the new, still-negotiating link, which then failed, and was never
    // told to dial again.
    // The old link reports its closing a moment after the new one is in place; that must not take the new one down.
    let mine: LinkTransport | undefined;
    const current = () => !this.stopped && !!mine && this.links.get(peer)?.transport === mine;
    const handlers: PeerTransportHandlers = {
      onOpen: () => { if (current()) void this.opened(peer); },
      onClose: () => { if (current()) this.closeLink(peer, true); },
      onFrame: (data) => {
        if (current()) void this.o.engine.frameReceived(peer, data).catch(() => {
          if (!current()) return;
          diag('link', 'incoming frame could not be processed; reconnecting');
          this.closeLink(peer, true);
        });
      },
      onGameFrame: (reliable, data) => {
        if (current()) void this.deliverGameFrame(peer, reliable, new Uint8Array(data));
      },
      onGameChannelOpen: (reliable) => {
        if (current()) void this.o.engine.gameChannel(peer, reliable, true).catch(() => undefined);
      },
      onGameChannelClosed: (reliable) => {
        if (current()) void this.o.engine.gameChannel(peer, reliable, false).catch(() => undefined);
      },
      onStateChange: () => { if (current()) this.o.changed(); },
      onError: () => { if (current()) diag('link', 'WebRTC transport error'); },
    };
    const rtc = this.o.rtcConfig();
    const transport = this.o.createTransport ? this.o.createTransport(rtc, handlers) : new PeerTransport(rtc, handlers);
    mine = transport;
    const link: Link = { transport, relayOnly: rtc.iceTransportPolicy === 'relay', rtcKey: JSON.stringify(rtc), startedAt: this.dialClock(), outbound: [], outboundChars: 0, writing: false, closing: false, manual: false };
    // Keep the previous link if constructing its replacement throws.
    this.closeLink(peer, this.links.get(peer)?.up === true);
    this.links.set(peer, link);
    return link;
  }

  private async offer(peer: string): Promise<void> {
    let link: Link | undefined;
    try {
      link = this.newLink(peer);
      const sdp = await link.transport.createOffer();
      if (this.links.get(peer) === link) await this.send_signal(peer, 'offer', sdp);
    } catch {
      if (link && this.links.get(peer) !== link) return;
      diag('link', 'offer could not be created or sent');
      if (link) this.closeLink(peer, false);
    }
  }

  private async onSignal(peer: string, kind: string, sdp: string | null): Promise<void> {
    this.heard.add(peer);
    const network = this.o.network();
    if (network.torMode || !allowsInternetTransport(network.transportMode)) return; // direct connections are disabled by this policy
    if (this.ble.get(peer)?.isOpen) return;
    const manual = this.links.get(peer);
    if (manual?.manual) return;
    if (kind === 'Ready') {
      if (this.isOpen(peer)) return;
      // They are online right now: forget the retry delay for this friend and offer without waiting.
      void this.o.engine.call('reset_dial_backoff', { peer }).catch(() => undefined);
      const existing = this.links.get(peer);
      const busy = existing && !existing.transport.isOpen && this.dialClock() - existing.startedAt < OFFER_TIMEOUT_MS;
      if (this.isInitiator(peer) && !busy) await this.offer(peer);
    } else if (kind === 'RenegotiateOffer' && sdp) {
      // Linked play: add the game channels to the live connection (no new link).
      const link = this.links.get(peer);
      if (!link || !link.transport.isOpen || !link.transport.acceptGameRenegotiation) return;
      try {
        const answer = await link.transport.acceptGameRenegotiation(sdp);
        if (this.links.get(peer) !== link) return;
        await this.send_signal(peer, 'renegotiate_answer', answer);
      } catch {
        diag('link', 'game renegotiation could not be answered');
      }
    } else if (kind === 'RenegotiateAnswer' && sdp) {
      const link = this.links.get(peer);
      if (!link || !link.transport.isOpen || !link.transport.applyGameAnswer) return;
      try {
        await link.transport.applyGameAnswer(sdp);
      } catch {
        diag('link', 'game renegotiation answer could not be applied');
      }
    } else if (kind === 'Offer' && sdp) {
      // Another relay can deliver the same offer while we gather candidates or after the reply was lost.
      const existing = this.links.get(peer);
      if (existing?.incomingOffer === sdp) {
        if (!existing.transport.isOpen && existing.localAnswer) {
          await this.send_signal(peer, 'answer', existing.localAnswer).catch(() => diag('link', 'answer retry failed'));
        }
        return;
      }
      let link: Link | undefined;
      try {
        link = this.newLink(peer);
        link.incomingOffer = sdp;
        const answer = await link.transport.acceptOffer(sdp);
        if (this.links.get(peer) !== link) return;
        link.localAnswer = answer;
        await this.send_signal(peer, 'answer', answer);
      } catch {
        if (link && this.links.get(peer) !== link) return;
        diag('link', 'offer could not be answered');
        if (link) this.closeLink(peer, false);
      }
    } else if (kind === 'Answer' && sdp) {
      const link = this.links.get(peer);
      if (!link || link.incomingOffer || link.transport.isOpen || link.applyingAnswer) return;
      link.applyingAnswer = true;
      try {
        await link.transport.applyAnswer(sdp);
        // Allow at least 12 seconds for ICE checks after a slow round trip. Replays cannot extend this.
        link.startedAt = Math.max(link.startedAt, this.dialClock() - OFFER_TIMEOUT_MS + 12_000);
      } catch {
        link.applyingAnswer = false;
        diag('link', 'answer could not be applied');
      }
    }
  }

  private async opened(peer: string): Promise<void> {
    const link = this.links.get(peer);
    if (!link) return;
    const scan = this.ble.get(peer);
    if (scan && !scan.isOpen) {
      this.ble.delete(peer);
      scan.close();
    }
    this.attempts.delete(peer);
    link.manual = false;
    link.localAnswer = undefined;
    // Open the link in the engine at once; how it is routed (direct, relayed) is found out in the background.
    link.up = true;
    try {
      await this.o.engine.linkUp(peer, 'unknown', 'encrypted');
    } catch {
      if (this.links.get(peer) === link) this.closeLink(peer, true);
      diag('link', 'secure link could not be registered');
      return;
    }
    if (this.links.get(peer) !== link) return;
    diag('link', 'secure data channel open');
    this.o.changed();
    void this.measurePath(peer, link);
  }

  private async measurePath(peer: string, link: Link, retry = true): Promise<void> {
    try {
      const stats = await link.transport.getStats();
      if (this.links.get(peer) !== link) return;
      const pair = stats ? selectedPairFromStats(stats as never) : null;
      const path = pair ? classifyPath(pair.local, pair.remote) : classifyPath('unknown', 'unknown');
      await this.o.engine.call('set_link_path', { peer, path: PATH_NAMES[path.kind] ?? 'unknown' });
      this.o.changed();
      if (retry && path.kind === 'unknown') {
        await sleep(1500);
        if (this.links.get(peer) === link) await this.measurePath(peer, link, false);
        return;
      }
    } catch {
      // The path stays "unknown"; the link itself works.
    }
  }

  private closeLink(peer: string, tellEngine: boolean): void {
    const link = this.links.get(peer);
    if (!link || link.closing) return;
    link.closing = true;
    link.outbound.length = 0;
    link.outboundChars = 0;
    this.links.delete(peer);
    link.transport.close();
    this.clearPeerTransfers(peer);
    if (tellEngine && !this.stopped && !this.ble.get(peer)?.isOpen) {
      void this.o.engine.linkDown(peer).catch(() => undefined);
    }
    if (tellEngine) diag('link', 'connection closed');
    this.o.changed();
  }

  private clearPeerTransfers(peer: string): void {
    // A transfer cut by the link going down is not coming back as it was: its half-file bubble goes.
    // The replacement link starts its frame counts from zero.
    this.queuedTotal.delete(peer);
    this.written.delete(peer);
    for (const [id, f] of this.incoming) if (f.sender === peer) {
      this.incoming.delete(id);
      this.progress.delete(id);
    }
    for (const [id, s] of this.sending) if (s.peer === peer) {
      this.sending.delete(id);
      this.progress.delete(id);
    }
    this.scheduleExpiry();
  }

  /** A frame the engine wants sent: queued per friend and written in order, waiting while the channel's buffer is full. */
  private onFrame(peer: string, frame: string): void {
    const link = this.links.get(peer);
    const ble = this.ble.get(peer);
    if (ble?.isOpen && !link?.transport.isOpen) {
      // Bluetooth is the link that is up: the frame goes out in radio-sized chunks, in order.
      if (!ble.sendText(frame)) ble.close();
      return;
    }
    if (!link) {
      // The engine thinks a link to this friend is up, but this page has none (it was reloaded with the engine running in
      // the shell): every frame would vanish while the chat looks connected, until the engine's liveness gives up. Say
      // the link is down, once, so the engine redials.
      if (!this.stopped && !this.orphaned.has(peer)) {
        this.orphaned.add(peer);
        void this.o.engine.linkDown(peer).catch(() => undefined).finally(() => this.orphaned.delete(peer));
      }
      return;
    }
    if (link.outboundChars + frame.length > OUTBOUND_QUEUE_MAX_CHARS) {
      diag('link', 'outbound queue reached its memory limit; reconnecting');
      this.closeLink(peer, true);
      return;
    }
    link.outbound.push(frame);
    link.outboundChars += frame.length;
    this.queuedTotal.set(peer, (this.queuedTotal.get(peer) ?? 0) + 1);
    void this.writeOut(peer, link);
  }

  private async writeOut(peer: string, link: Link): Promise<void> {
    if (link.writing) return;
    link.writing = true;
    try {
      while (link.outbound.length > 0 && !link.closing) {
        const ready = await link.transport.drain(1_000_000, 60_000).catch(() => false);
        if (this.links.get(peer) !== link) return;
        if (!ready) {
          diag('link', 'data channel stayed backed up');
          this.closeLink(peer, true);
          return;
        }
        const frame = link.outbound.shift() as string;
        link.outboundChars = Math.max(0, link.outboundChars - frame.length);
        if (!link.transport.sendText(frame)) {
          diag('link', 'data channel rejected a frame');
          this.closeLink(peer, true);
          return;
        }
        this.written.set(peer, (this.written.get(peer) ?? 0) + 1);
        this.sendProgressFor(peer);
      }
    } finally {
      link.writing = false;
    }
  }

  private sendProgressFor(peer: string): void {
    for (const [id, s] of this.sending) if (s.peer === peer) this.showSendProgress(id);
  }

  private showSendProgress(id: string): void {
    const s = this.sending.get(id);
    if (!s) return;
    const left = Math.max(0, s.end - (this.written.get(s.peer) ?? 0));
    if (left === 0) {
      this.sending.delete(id);
      this.progress.delete(id);
    } else {
      const fraction = Math.min(0.99, Math.max(0, (s.frames - left) / s.frames));
      const previous = this.progress.get(id);
      if (previous !== undefined && Math.floor(previous * 100) === Math.floor(fraction * 100)) return;
      this.progress.set(id, fraction);
    }
    (this.o.transferChanged ?? this.o.changed)();
  }

  /* ------------------------------------------------------------------ relay sockets (one hub per mailbox) */

  private subscribe(mailbox: string): void {
    if (this.o.nativeSignaling) return;
    this.mailboxes.add(mailbox);
    this.hubs.get(mailbox)?.stop();
    this.hubs.delete(mailbox);
    const net = this.o.network();
    if (!allowsInternetTransport(net.transportMode)) return;
    const hub = this.o.createHub?.(net);
    // In the app the relay sockets are the native Rust worker's; there is no page-side fallback any more.
    if (!hub) return;
    this.hubs.set(mailbox, hub);
    hub.start(mailbox, (blob) => {
      if (this.hubs.get(mailbox) === hub && allowsInternetTransport(this.o.network().transportMode)) {
        void this.o.engine.signalBlob(mailbox, encodeBlob(blob as never)).catch(() => undefined);
      }
    });
    this.o.changed();
  }

  private unsubscribeMailbox(mailbox: string): void {
    this.mailboxes.delete(mailbox);
    this.hubs.get(mailbox)?.stop();
    this.hubs.delete(mailbox);
  }

  /** Publish a blob: right after start (or a network change) the sockets are still opening, so wait for one that is online. */
  private async put(p: { mailbox: string; blob: string; kind: string; ttlSec: number }): Promise<void> {
    const blob = decodeBlob(p.blob);
    if (!blob) return;
    const deadline = this.now() + PUT_WAIT_MS;
    const opts = { kind: p.kind === 'stored' ? ('msg' as const) : ('sig' as const), ttlSec: p.ttlSec };
    while (!this.stopped && allowsInternetTransport(this.o.network().transportMode) && this.now() < deadline) {
      const preferred = this.hubs.get(p.mailbox);
      // A publish is addressed to the requested mailbox regardless of which configured relay hub carries it.
      const hubs = [...new Set([preferred, ...this.hubs.values()])];
      for (const hub of hubs) {
        if (this.stopped || !allowsInternetTransport(this.o.network().transportMode) || this.now() >= deadline) return;
        if (!hub || hub.status() !== 'online') continue;
        try {
          await hub.put(p.mailbox, blob as never, opts);
          return;
        } catch {
          // Try another connected hub before sleeping; the preferred hub may be reconnecting or refusing sends.
        }
      }
      await sleep(PUT_RETRY_MS);
    }
  }

  // A single deadline covers all transfers. Progress moves the deadline without rearming per chunk.
  private scheduleExpiry(): void {
    if (this.watcher || this.stopped) return;
    if (!this.incoming.size) {
      if (this.expiry !== undefined) clearTimeout(this.expiry);
      this.expiry = undefined;
      return;
    }
    if (this.expiry !== undefined) return;
    let first = Infinity;
    for (const file of this.incoming.values()) first = Math.min(first, file.moved);
    this.expiry = setTimeout(() => {
      this.expiry = undefined;
      this.expireTransfers();
      this.scheduleExpiry();
    }, Math.max(1, first + STALLED_INCOMING_MS - this.now()));
  }

  private expireTransfers(): void {
    // A file that stopped arriving (its sender's link dropped; for a group file the event does not say who that was) leaves
    // no half-finished bubble behind: a placeholder with no progress for this long goes.
    let dropped = false;
    for (const [id, f] of this.incoming) {
      if (this.now() - f.moved >= STALLED_INCOMING_MS) {
        this.incoming.delete(id);
        this.progress.delete(id);
        dropped = true;
      }
    }
    if (dropped) this.o.changed();
  }

  private checkOnline(): void {
    if (!this.o.nativeSignaling) this.expireTransfers();
    const online = this.hubsOnline();
    if (online && !this.wasOnline) {
      void this.o.engine.call('reset_dial_backoff', {}).catch(() => undefined);
      this.o.changed();
    }
    if (online !== this.wasOnline) {
      void this.o.engine.signalStatus(online).catch(() => undefined);
      this.o.changed();
    }
    this.wasOnline = online;
  }
}

/** Game bytes cross the shell as base64 text: a JSON number array would be about five times the size. */
function fromBase64(text: string): Uint8Array {
  const binary = atob(text);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) out[i] = binary.charCodeAt(i);
  return out;
}
