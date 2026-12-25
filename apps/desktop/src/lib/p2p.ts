import { countSdpCandidates } from '@duochat/protocol';

export interface PeerTransportHandlers {
  onOpen: () => void;
  onClose: () => void;
  onFrame: (data: string) => void;
  onStateChange: (state: RTCPeerConnectionState) => void;
  onError: (message: string) => void;
  /** One binary game frame arrived, on the reliable channel if `reliable`. */
  onGameFrame?: (reliable: boolean, data: ArrayBuffer) => void;
  /** One of this peer's game channels opened. */
  onGameChannelOpen?: (reliable: boolean) => void;
  /** One of this peer's game channels closed (the chat channel is unaffected). */
  onGameChannelClosed?: (reliable: boolean) => void;
}

/** The reliable binary game channel added by renegotiation (linked play). */
export const GAME_CHANNEL_RELIABLE = 'duochat-game';
/** The unordered, no-retransmit game channel for snapshots and inputs. */
export const GAME_CHANNEL_UNRELIABLE = 'duochat-game-unrel';

// An unreliable frame behind more buffer than this is stale before it sends:
// dropping it (still "taken") beats queueing a snapshot nobody can use.
const GAME_UNRELIABLE_HIGH_WATER = 256_000;
// A reliable frame is never dropped silently: past this the caller takes the
// channel down and reopens it with a resync instead.
const GAME_RELIABLE_HIGH_WATER = 1_000_000;

// Slow mobile networks can need several seconds to hear back from a STUN server.
const ICE_GATHER_TIMEOUT_MS = 12_000;

// Give a Wi-Fi handoff time to recover without leaving a dead channel open indefinitely.
const DISCONNECT_GRACE_MS = 8_000;

export class PeerTransport {
  private readonly pendingDrains = new Set<() => void>();
  private disconnectTimer?: number;
  readonly kind = 'webrtc' as const;
  private pc: RTCPeerConnection | null = null;
  private channel: RTCDataChannel | null = null;
  private gameReliable: RTCDataChannel | null = null;
  private gameUnreliable: RTCDataChannel | null = null;
  private closedByUs = false;
  private closeReported = false;
  /** Address kinds this side found while preparing the connection (host, srflx = via STUN, relay = TURN). */
  candidates: { host: number; srflx: number; relay: number } | null = null;
  /** WebRTC's own view of the connection attempt. */
  iceState: string | null = null;

  constructor(
    private readonly rtcConfig: RTCConfiguration,
    private readonly handlers: PeerTransportHandlers,
  ) {}

  get isOpen(): boolean {
    return this.channel?.readyState === 'open';
  }

  get state(): RTCPeerConnectionState {
    return this.pc?.connectionState ?? 'closed';
  }

  async createOffer(): Promise<string> {
    this.close();
    this.closedByUs = false;
    this.closeReported = false;
    const pc = this.createPeerConnection();
    const channel = pc.createDataChannel('duochat', { ordered: true });
    this.bindChannel(channel);
    const offer = await pc.createOffer();
    this.requireCurrent(pc);
    await pc.setLocalDescription(offer);
    this.requireCurrent(pc);
    await waitForIceGathering(pc);
    this.requireCurrent(pc);
    const sdp = pc.localDescription?.sdp;
    if (!sdp) throw new Error('Failed to create a connection offer.');
    this.candidates = countSdpCandidates(sdp);
    return sdp;
  }

  async acceptOffer(offerSdp: string): Promise<string> {
    this.close();
    this.closedByUs = false;
    this.closeReported = false;
    const pc = this.createPeerConnection();
    await pc.setRemoteDescription({ type: 'offer', sdp: offerSdp });
    this.requireCurrent(pc);
    const answer = await pc.createAnswer();
    this.requireCurrent(pc);
    await pc.setLocalDescription(answer);
    this.requireCurrent(pc);
    await waitForIceGathering(pc);
    this.requireCurrent(pc);
    const sdp = pc.localDescription?.sdp;
    if (!sdp) throw new Error('Failed to create a connection answer.');
    this.candidates = countSdpCandidates(sdp);
    return sdp;
  }

  async applyAnswer(answerSdp: string): Promise<void> {
    if (!this.pc) throw new Error('No pending connection offer.');
    await this.pc.setRemoteDescription({ type: 'answer', sdp: answerSdp });
  }

  /**
   * Linked play: add the two binary game channels to the *live* connection
   * and offer again. The chat channel, ICE and the peer are untouched; the
   * new description goes to the friend through the existing signaling.
   */
  async beginGameRenegotiation(): Promise<string> {
    const pc = this.pc;
    if (!pc) throw new Error('No live connection to add game channels to.');
    if (!this.gameReliable || this.gameReliable.readyState === 'closed' || this.gameReliable.readyState === 'closing') {
      this.bindGameChannel(pc.createDataChannel(GAME_CHANNEL_RELIABLE, { ordered: true }), true);
    }
    if (!this.gameUnreliable || this.gameUnreliable.readyState === 'closed' || this.gameUnreliable.readyState === 'closing') {
      this.bindGameChannel(
        pc.createDataChannel(GAME_CHANNEL_UNRELIABLE, { ordered: false, maxRetransmits: 0 }),
        false,
      );
    }
    const offer = await pc.createOffer();
    this.requireCurrent(pc);
    await pc.setLocalDescription(offer);
    this.requireCurrent(pc);
    await waitForIceGathering(pc);
    this.requireCurrent(pc);
    const sdp = pc.localDescription?.sdp;
    if (!sdp) throw new Error('Failed to create a game renegotiation offer.');
    return sdp;
  }

  /** Linked play, answering side: take the friend's renegotiation offer on the live connection. */
  async acceptGameRenegotiation(offerSdp: string): Promise<string> {
    const pc = this.pc;
    if (!pc) throw new Error('No live connection to renegotiate.');
    await pc.setRemoteDescription({ type: 'offer', sdp: offerSdp });
    this.requireCurrent(pc);
    const answer = await pc.createAnswer();
    this.requireCurrent(pc);
    await pc.setLocalDescription(answer);
    this.requireCurrent(pc);
    await waitForIceGathering(pc);
    this.requireCurrent(pc);
    const sdp = pc.localDescription?.sdp;
    if (!sdp) throw new Error('Failed to create a game renegotiation answer.');
    return sdp;
  }

  /** Linked play, offering side: apply the renegotiation answer. */
  async applyGameAnswer(answerSdp: string): Promise<void> {
    if (!this.pc) throw new Error('No live connection to renegotiate.');
    await this.pc.setRemoteDescription({ type: 'answer', sdp: answerSdp });
  }

  /**
   * Send one binary game frame. False means it could not be taken (channel
   * missing/closed, or a reliable frame behind a full buffer); a dropped
   * stale *unreliable* frame still returns true, by contract with the engine.
   */
  sendGame(data: Uint8Array, reliable: boolean): boolean {
    const channel = reliable ? this.gameReliable : this.gameUnreliable;
    if (!channel || channel.readyState !== 'open') return false;
    if (!reliable && channel.bufferedAmount > GAME_UNRELIABLE_HIGH_WATER) return true;
    if (reliable && channel.bufferedAmount > GAME_RELIABLE_HIGH_WATER) return false;
    try {
      channel.send(data.slice());
      return true;
    } catch (error) {
      this.handlers.onError(`Direct game send failed: ${String(error)}`);
      return false;
    }
  }

  isGameOpen(reliable: boolean): boolean {
    return (reliable ? this.gameReliable : this.gameUnreliable)?.readyState === 'open';
  }

  /** Close just the game channels (the chat channel stays up). */
  closeGameChannels(): void {
    for (const channel of [this.gameReliable, this.gameUnreliable]) {
      if (!channel) continue;
      channel.onopen = null;
      channel.onclose = null;
      channel.onmessage = null;
      channel.onerror = null;
      try {
        channel.close();
      } catch {
        // Ignore double-close.
      }
    }
    this.gameReliable = null;
    this.gameUnreliable = null;
  }

  /** Raw stats of the live connection, used to report whether it is direct or relayed. */
  async getStats(): Promise<RTCStatsReport | null> {
    return this.pc ? this.pc.getStats() : null;
  }

  /**
   * Resolves true once the channel's send buffer has room, false if the channel closed or stalled.
   * Without this a big file would pile up in memory instead of flowing at the link's speed.
   */
  async drain(highWater = 1_000_000, timeoutMs = 20_000): Promise<boolean> {
    const channel = this.channel;
    if (!channel) return false;
    if (channel.readyState !== 'open') return false;
    if (channel.bufferedAmount <= highWater) return true;
    // The wake-up threshold must match the amount drain() promises, especially on slow relayed links.
    channel.bufferedAmountLowThreshold = highWater;
    return new Promise<boolean>((resolve) => {
      const done = (ok: boolean) => {
        this.pendingDrains.delete(onClose);
        window.clearTimeout(timer);
        channel.removeEventListener('bufferedamountlow', onLow);
        channel.removeEventListener('close', onClose);
        resolve(ok);
      };
      const onLow = () => {
        if (channel !== this.channel || channel.readyState !== 'open') done(false);
        else if (channel.bufferedAmount <= highWater) done(true);
      };
      const onClose = () => done(false);
      // A slow connection can take longer than one timeout to drain a full buffer.
      let previous = channel.bufferedAmount;
      const check = () => {
        if (channel.readyState !== 'open' || channel !== this.channel) return done(false);
        const level = channel.bufferedAmount;
        if (level <= highWater) return done(true);
        if (level >= previous) return done(false);
        previous = level;
        timer = window.setTimeout(check, timeoutMs);
      };
      let timer = window.setTimeout(check, timeoutMs);
      this.pendingDrains.add(onClose);
      channel.addEventListener('bufferedamountlow', onLow);
      channel.addEventListener('close', onClose);
    });
  }

  /** Send a frame the caller already made (the hosted engine hands over finished text). */
  sendText(text: string): boolean {
    if (!this.channel || this.channel.readyState !== 'open') return false;
    try {
      this.channel.send(text);
      return true;
    } catch (error) {
      this.handlers.onError(`Direct send failed: ${String(error)}`);
      return false;
    }
  }

  sendJson(value: unknown): boolean {
    if (!this.channel || this.channel.readyState !== 'open') return false;
    try {
      this.channel.send(JSON.stringify(value));
      return true;
    } catch (error) {
      this.handlers.onError(`Direct send failed: ${String(error)}`);
      return false;
    }
  }

  close(): void {
    this.closedByUs = true;
    for (const cancel of this.pendingDrains) cancel();
    this.clearDisconnectTimer();
    this.closeGameChannels();
    if (this.channel) {
      this.channel.onopen = null;
      this.channel.onclose = null;
      this.channel.onmessage = null;
      this.channel.onerror = null;
      try {
        this.channel.close();
      } catch {
        // Ignore double-close.
      }
      this.channel = null;
    }
    if (this.pc) {
      this.pc.oniceconnectionstatechange = null;
      this.pc.onconnectionstatechange = null;
      this.pc.ondatachannel = null;
      try {
        this.pc.close();
      } catch {
        // Ignore double-close.
      }
      this.pc = null;
    }
  }

  private requireCurrent(pc: RTCPeerConnection): void {
    if (this.pc !== pc || this.closedByUs) throw new Error('Connection attempt was superseded.');
  }

  private reportClose(): void {
    if (this.closeReported || this.closedByUs) return;
    this.closeReported = true;
    for (const cancel of this.pendingDrains) cancel();
    this.handlers.onClose();
  }

  private clearDisconnectTimer(): void {
    if (this.disconnectTimer !== undefined) window.clearTimeout(this.disconnectTimer);
    this.disconnectTimer = undefined;
  }

  private createPeerConnection(): RTCPeerConnection {
    const pc = new RTCPeerConnection(this.rtcConfig);
    this.pc = pc;
    this.iceState = null;
    this.candidates = null;
    const disconnected = () => pc.iceConnectionState === 'disconnected' || pc.connectionState === 'disconnected';
    const check = () => {
      if (this.pc !== pc || this.closedByUs) return;
      if ([pc.iceConnectionState, pc.connectionState].some(state => state === 'failed' || state === 'closed')) {
        this.clearDisconnectTimer();
        this.reportClose();
      } else if (!disconnected()) {
        this.clearDisconnectTimer();
      } else if (this.disconnectTimer === undefined) {
        this.disconnectTimer = window.setTimeout(() => {
          this.disconnectTimer = undefined;
          if (this.pc === pc && !this.closedByUs && disconnected()) this.reportClose();
        }, DISCONNECT_GRACE_MS);
      }
    };
    pc.oniceconnectionstatechange = () => {
      if (this.pc !== pc) return;
      this.iceState = pc.iceConnectionState;
      check();
    };
    pc.onconnectionstatechange = () => {
      if (this.pc !== pc || this.closedByUs) return;
      this.handlers.onStateChange(pc.connectionState);
      check();
    };
    pc.ondatachannel = (event) => {
      // A callback queued by the connection we replaced must never replace the new channel.
      if (this.pc !== pc || this.closedByUs) {
        try { event.channel.close(); } catch { /* already closed */ }
        return;
      }
      this.bindChannel(event.channel);
    };
    return pc;
  }

  private bindChannel(channel: RTCDataChannel): void {
    // Demultiplex by label: the chat channel keeps its exact old behaviour,
    // the game channels report separately, anything else is not ours.
    if (channel.label === GAME_CHANNEL_RELIABLE) {
      this.bindGameChannel(channel, true);
      return;
    }
    if (channel.label === GAME_CHANNEL_UNRELIABLE) {
      this.bindGameChannel(channel, false);
      return;
    }
    if (channel.label !== 'duochat') {
      try {
        channel.close();
      } catch {
        // Ignore.
      }
      return;
    }
    if (this.channel && this.channel !== channel) {
      // Retiring a channel must release its waiting file writers immediately.
      for (const cancel of this.pendingDrains) cancel();
      this.retireChannel(this.channel);
    }
    this.channel = channel;
    const current = () => !this.closedByUs && this.channel === channel;
    channel.onopen = () => { if (current()) this.handlers.onOpen(); };
    channel.onclose = () => { if (current()) this.reportClose(); };
    channel.onerror = () => {
      if (current()) this.handlers.onError('The direct channel reported an error.');
    };
    channel.onmessage = (event) => {
      if (current() && typeof event.data === 'string') this.handlers.onFrame(event.data);
    };
  }

  private retireChannel(channel: RTCDataChannel): void {
    channel.onopen = null;
    channel.onclose = null;
    channel.onerror = null;
    channel.onmessage = null;
    try { channel.close(); } catch { /* already closed */ }
  }

  private bindGameChannel(channel: RTCDataChannel, reliable: boolean): void {
    const previous = reliable ? this.gameReliable : this.gameUnreliable;
    if (previous && previous !== channel) this.retireChannel(previous);
    if (reliable) this.gameReliable = channel;
    else this.gameUnreliable = channel;
    const current = () => !this.closedByUs && (reliable ? this.gameReliable : this.gameUnreliable) === channel;
    channel.binaryType = 'arraybuffer';
    channel.onopen = () => { if (current()) this.handlers.onGameChannelOpen?.(reliable); };
    channel.onclose = () => { if (current()) this.handlers.onGameChannelClosed?.(reliable); };
    channel.onerror = () => {
      if (current()) this.handlers.onError('The game channel reported an error.');
    };
    channel.onmessage = (event) => {
      if (current() && event.data instanceof ArrayBuffer) this.handlers.onGameFrame?.(reliable, event.data);
    };
  }
}

async function waitForIceGathering(
  pc: RTCPeerConnection,
  timeoutMs = ICE_GATHER_TIMEOUT_MS,
): Promise<void> {
  if (pc.iceGatheringState === 'complete') return;
  await new Promise<void>((resolve) => {
    let timer = 0;
    const cleanup = () => {
      window.clearTimeout(timer);
      pc.removeEventListener('icegatheringstatechange', check);
      pc.removeEventListener('icecandidate', onCandidate);
    };
    const finish = () => {
      cleanup();
      resolve();
    };
    const check = () => {
      if (pc.iceGatheringState === 'complete') finish();
    };
    const onCandidate = (event: RTCPeerConnectionIceEvent) => {
      if (!event.candidate) finish();
    };
    pc.addEventListener('icegatheringstatechange', check);
    pc.addEventListener('icecandidate', onCandidate);
    timer = window.setTimeout(finish, timeoutMs);
  });
}
