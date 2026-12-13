import { countSdpCandidates } from '@duochat/protocol';

export interface PeerTransportHandlers {
  onOpen: () => void;
  onClose: () => void;
  onFrame: (data: string) => void;
  onStateChange: (state: RTCPeerConnectionState) => void;
  onError: (message: string) => void;
}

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
  private closedByUs = false;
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
    const pc = this.createPeerConnection();
    const channel = pc.createDataChannel('duochat', { ordered: true });
    this.bindChannel(channel);
    const offer = await pc.createOffer();
    await pc.setLocalDescription(offer);
    await waitForIceGathering(pc);
    const sdp = pc.localDescription?.sdp;
    if (!sdp) throw new Error('Failed to create a connection offer.');
    this.candidates = countSdpCandidates(sdp);
    return sdp;
  }

  async acceptOffer(offerSdp: string): Promise<string> {
    this.close();
    this.closedByUs = false;
    const pc = this.createPeerConnection();
    await pc.setRemoteDescription({ type: 'offer', sdp: offerSdp });
    const answer = await pc.createAnswer();
    await pc.setLocalDescription(answer);
    await waitForIceGathering(pc);
    const sdp = pc.localDescription?.sdp;
    if (!sdp) throw new Error('Failed to create a connection answer.');
    this.candidates = countSdpCandidates(sdp);
    return sdp;
  }

  async applyAnswer(answerSdp: string): Promise<void> {
    if (!this.pc) throw new Error('No pending connection offer.');
    await this.pc.setRemoteDescription({ type: 'answer', sdp: answerSdp });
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
    channel.bufferedAmountLowThreshold = highWater / 4;
    return new Promise<boolean>((resolve) => {
      const done = (ok: boolean) => {
        this.pendingDrains.delete(onClose);
        window.clearTimeout(timer);
        channel.removeEventListener('bufferedamountlow', onLow);
        channel.removeEventListener('close', onClose);
        resolve(ok);
      };
      const onLow = () => done(channel.readyState === 'open');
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
        this.handlers.onClose();
      } else if (!disconnected()) {
        this.clearDisconnectTimer();
      } else if (this.disconnectTimer === undefined) {
        this.disconnectTimer = window.setTimeout(() => {
          this.disconnectTimer = undefined;
          if (this.pc === pc && !this.closedByUs && disconnected()) this.handlers.onClose();
        }, DISCONNECT_GRACE_MS);
      }
    };
    pc.oniceconnectionstatechange = () => {
      if (this.pc !== pc) return;
      this.iceState = pc.iceConnectionState;
      check();
    };
    pc.onconnectionstatechange = () => {
      this.handlers.onStateChange(pc.connectionState);
      check();
    };
    pc.ondatachannel = (event) => {
      this.bindChannel(event.channel);
    };
    return pc;
  }

  private bindChannel(channel: RTCDataChannel): void {
    this.channel = channel;
    channel.onopen = () => this.handlers.onOpen();
    channel.onclose = () => {
      if (!this.closedByUs) this.handlers.onClose();
    };
    channel.onerror = () => {
      this.handlers.onError('The direct channel reported an error.');
    };
    channel.onmessage = (event) => {
      if (typeof event.data === 'string') this.handlers.onFrame(event.data);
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
