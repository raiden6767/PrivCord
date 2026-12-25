/**
 * Bluetooth LE transport for the desktop app (docs/BLE_TRANSPORT.md). UNTESTED on hardware.
 *
 * The desktop is central-only (btleplug cannot advertise or host GATT on Windows): it scans for the
 * paired phone's rotating tag, connects, and exchanges the same JSON frames as the WebRTC transport.
 * The native side (src-tauri/src/ble.rs) moves raw chunks; framing is done here.
 */
import { BleFramingError, Reassembler, bleAcceptTags, chunkMessage, encodeJsonFrame } from './bleFraming';

/** Common shape of every transport (docs/CONNECTIVITY.md section 8). */
export interface MessageTransport {
  readonly kind: 'webrtc' | 'ble';
  readonly isOpen: boolean;
  sendJson(value: unknown): boolean;
  close(): void;
}

export type BleBridgeEvent =
  | { kind: 'open'; maxChunk: number }
  | { kind: 'chunk'; data: string }
  | { kind: 'close' }
  | { kind: 'error'; message: string };

/** Thin seam over the Tauri commands so the transport is testable without hardware. */
export interface BleBridge {
  capabilities(): Promise<{ central: boolean; peripheral: boolean; platform: string }>;
  connect(acceptTagsHex: string[], timeoutSecs: number): Promise<number>;
  write(chunkHex: string): Promise<void>;
  disconnect(): Promise<void>;
  onEvent(handler: (event: BleBridgeEvent) => void): Promise<() => void>;
}

export interface BleHandlers {
  onOpen(): void;
  onClose(): void;
  onFrame(data: string): void;
  onError(message: string): void;
}

const hex = (bytes: Uint8Array) => [...bytes].map((b) => b.toString(16).padStart(2, '0')).join('');
const unhex = (s: string) => {
  if (s.length % 2 !== 0 || !/^[0-9a-f]+$/i.test(s)) throw new BleFramingError('Invalid chunk encoding.');
  return Uint8Array.from(s.match(/../g) ?? [], (h) => Number.parseInt(h, 16));
};

export class BleTransport implements MessageTransport {
  readonly kind = 'ble' as const;
  private open = false;
  private maxChunk = 20;
  private writes: Promise<void> = Promise.resolve();
  private reassembler = new Reassembler();
  private unlisten: (() => void) | null = null;
  private closed = false;
  private connecting = false;

  constructor(
    private readonly bridge: BleBridge,
    private readonly handlers: BleHandlers,
  ) {}

  get isOpen(): boolean {
    return this.open;
  }

  /** `secret` is the 32-byte ECDH secret shared with the pinned contact (never sent anywhere). */
  async connect(secret: Uint8Array, timeoutSecs = 30, nowMs = Date.now()): Promise<void> {
    if (this.closed) throw new Error('Bluetooth search was cancelled.');
    if (this.connecting) throw new Error('Bluetooth search is already running.');
    this.connecting = true;
    const caps = await this.bridge.capabilities();
    if (!caps.central) throw new Error('Bluetooth is not available on this computer.');
    const tags = (await bleAcceptTags(secret, nowMs)).map(hex);
    const unlisten = await this.bridge.onEvent((event) => this.handleEvent(event));
    if (this.closed) {
      unlisten();
      throw new Error('Bluetooth search was cancelled.');
    }
    this.unlisten = unlisten;
    try {
      const size = await this.bridge.connect(tags, timeoutSecs);
      if (!this.open) this.maxChunk = size;
      if (this.closed) throw new Error('Bluetooth connection closed.');
    } catch (error) {
      this.close();
      throw error instanceof Error ? error : new Error(String(error));
    }
  }

  private handleEvent(event: BleBridgeEvent): void {
    if (this.closed) return;
    switch (event.kind) {
      case 'open':
        if (this.open) return;
        if (!Number.isInteger(event.maxChunk) || event.maxChunk < 4) {
          this.handlers.onError('Bluetooth negotiated an unusable chunk size.');
          this.close();
          return;
        }
        this.maxChunk = event.maxChunk;
        this.reassembler.reset();
        this.open = true;
        this.handlers.onOpen();
        return;
      case 'chunk':
        if (!this.open) return;
        try {
          const message = this.reassembler.push(unhex(event.data));
          if (message) this.handlers.onFrame(new TextDecoder().decode(message));
        } catch (error) {
          if (error instanceof BleFramingError) this.handlers.onError(`Bluetooth framing error: ${error.message}`);
          else throw error;
        }
        return;
      case 'close':
        this.markClosed();
        return;
      case 'error':
        this.handlers.onError(event.message);
        return;
    }
  }

  /** Frames are chunked and written strictly in order; returns false if the link is not open or the frame is invalid. */
  sendJson(value: unknown): boolean {
    let chunks: Uint8Array[];
    try {
      chunks = encodeJsonFrame(value, this.maxChunk);
    } catch {
      return false;
    }
    return this.writeChunks(chunks);
  }

  /** The same, for a frame that is already text (the hosted engine hands over finished frames). */
  sendText(text: string): boolean {
    let chunks: Uint8Array[];
    try {
      chunks = chunkMessage(new TextEncoder().encode(text), this.maxChunk);
    } catch {
      return false;
    }
    return this.writeChunks(chunks);
  }

  private writeChunks(chunks: Uint8Array[]): boolean {
    if (!this.open) return false;
    // Queue a frame, not thousands of promise callbacks for its individual chunks.
    this.writes = this.writes.then(async () => {
      for (const chunk of chunks) {
        if (!this.open) return;
        const timer = setTimeout(() => {
          if (!this.open) return;
          this.handlers.onError('Bluetooth write timed out.');
          this.close();
        }, 30_000);
        try {
          await this.bridge.write(hex(chunk));
        } finally {
          clearTimeout(timer);
        }
      }
    }).catch((error) => {
      if (!this.open) return;
      this.handlers.onError(`Bluetooth write failed: ${String(error)}`);
      this.close();
    });
    return true;
  }

  close(): void {
    if (this.closed) return;
    void this.bridge.disconnect().catch(() => undefined);
    this.markClosed();
  }

  private markClosed(): void {
    if (this.closed) return;
    this.closed = true;
    const wasOpen = this.open;
    this.open = false;
    this.teardownListener();
    this.reassembler.reset();
    if (wasOpen) this.handlers.onClose();
  }

  private teardownListener(): void {
    this.unlisten?.();
    this.unlisten = null;
  }
}

/** Real bridge backed by the Tauri commands in src-tauri/src/lib.rs. Desktop (Tauri) only. */
export async function tauriBleBridge(): Promise<BleBridge> {
  const { invoke } = await import('@tauri-apps/api/core');
  const { listen } = await import('@tauri-apps/api/event');
  const sessionId = crypto.randomUUID();
  return {
    capabilities: () => invoke('ble_capabilities'),
    connect: (acceptTagsHex, timeoutSecs) => invoke('ble_connect', { sessionId, acceptTagsHex, timeoutSecs }),
    write: (chunkHex) => invoke('ble_write', { sessionId, chunkHex }),
    disconnect: () => invoke('ble_disconnect', { sessionId }),
    onEvent: (handler) => listen<BleBridgeEvent & { sessionId: string }>('duochat://ble', ({ payload }) => {
      if (payload.sessionId === sessionId) handler(payload);
    }),
  };
}
