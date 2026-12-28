import { localScheduleTimes } from '../localScheduleTimes';
/**
 * The desktop's chat engine, run by the Rust engine hosted in the Tauri shell (milestone M7). It gives the screens exactly the
 * `ChatEngineApi` the TypeScript `ChatEngine` gives them: commands go to the Rust engine, and the engine's snapshot is shaped
 * into the `ChatState` the screens read (`shape.ts`). WebRTC and the relay sockets live in `runtime.ts`.
 *
 * Same job as `RustChatEngine` on Android.
 */
import {
  allowsBluetoothTransport,
  allowsInternetTransport,
  MAX_DIRECT_FILE_BYTES,
  MAX_FILE_BYTES,
  UPLOAD_SLICE_BYTES,
  formatBytes,
  createManualSignal,
  decodeManualSignal,
  encodeManualSignal,
  randomNonce,
  validateFileSize,
  type NetworkConfig,
} from '@duochat/protocol';
import { NO_PREFS, type ChatState, type DeviceLinkState, type PrefsView, type SearchHit } from '../chatTypes';
import type { BigFileProgress, ChatEngineApi, DeviceReceipt, SendResult } from '../engineApi';
import { HostedEngine, type EngineBridge } from '../engineBridge';
import { uidMatchesKeys, type DeviceIdentity } from '../identity';
import type { FileMeta, StoredMessage, WipeStore } from '../chatTypes';
import { HostedRuntime, isTransferUpdate, type RuntimeOptions } from './runtime';
import { applyChatRefresh, shapeState, type ChatRefresh, type DesktopSnapshot } from './shape';

export interface HostedDeps {
  bridge: EngineBridge;
  network: () => NetworkConfig;
  rtcConfig: () => RTCConfiguration;
  /** The name on our invite card (Settings). */
  ownName: () => string;
  /** `title` is already worded for the user ("Sam" or "Sam in Trip"). */
  onNotify: (message: StoredMessage, title: string, silent?: boolean) => void;
  /** Turn the "store messages on the relays" setting on and remember it. */
  persistStoreForward: () => void;
  /** Delete a secret from the OS credential store (the engine's identity, on a full wipe). */
  deleteSecret: (key: string) => Promise<void>;
  /** The identity the app holds (its public parts go into manual connection codes) and the conversation id both apps share. */
  identity?: Pick<DeviceIdentity, 'uid' | 'deviceId' | 'publicJwk' | 'dhPublicJwk' | 'identityProof'>;
  context?: string;
  /** The identity the app holds. If the engine reports a different one, starting stops with a clear message. */
  expectedUid?: string;
  /** Tests replace the WebRTC links and relay sockets. */
  runtimeOverrides?: Partial<Pick<RuntimeOptions, 'createTransport' | 'createHub' | 'createBle' | 'now' | 'nativeSignaling'>>;
  /** How long linking waits for the connection services to come online (tests shorten it). */
  relayWaitMs?: number;
}

/** The credential-store key the shell keeps the engine's identity under (see `engine_host.rs`). */
export const ENGINE_IDENTITY_KEY = 'engine-identity-v1';

const LOOKUP_WAIT_MS = 42_000;
/** Linking needs a relay. Right after the app starts the relay sockets are still connecting, so it waits this long, not fail at once. */
const RELAY_WAIT_MS = 15_000;
const RELAY_POLL_MS = 700;
const REFRESH_DELAY_MS = 30;
/** Messages of each chat the snapshot carries: the screens stay as fast on a long history as on a short one. */
const WINDOW = 200;
/** Older messages loaded by one tap on "Load earlier". */
const PAGE = 100;

/** The engine's error names, in words (the Android adapter has the same table). */
export function friendly(error: unknown): string {
  const text = error instanceof Error ? error.message : String(error);
  const table: [string, string][] = [
    ['EmptyMessage', 'Write something first.'],
    ['MessageTooLong', 'That message is too long.'],
    ['DirectNotAllowed', 'Direct messages with this person are off (group-only).'],
    ['InvalidCard', 'That is not a valid invite. Check the words, or ask your friend to share it again.'],
    ['OwnCard', 'That is your own invite. Send it to a friend instead.'],
    ['InvalidInvite', 'That is not a valid invite. Check the words, or ask your friend to share it again.'],
    ['InviteNotFound', 'Could not find that invite. Check the words, or ask your friend to share it again.'],
    ['InvalidPhrase', "That is not your account's recovery phrase (or its passphrase, if it has one)."],
    ['UnknownDevice', "That device is not on your account's list any more."],
    ['NeedsAccountKey', 'Only the device that holds your account key can do that. Use your recovery phrase instead.'],
    ['SecureStorage', 'This computer could not save that. Check free disk space and try again.'],
    ['UnknownContact', 'That person is not in your friends.'],
    ['NoSuchGroup', 'That group no longer exists.'],
    ['GroupFull', 'That group is full.'],
    ['NotAdmin', 'Only the person who made the group can do that.'],
    ['BadFile', 'That file could not be sent.'],
    ['DiskFull', 'There is not enough free space on this device for a file this big.'],
    ['OutboxFull', 'The outgoing queue is full. Let pending messages deliver, or cancel some before sending.'],
    ['WeakPassphrase', 'Use a longer passphrase (at least 12 characters).'],
    ['BackupUnreadable', 'That backup could not be opened. Check the passphrase and the file.'],
    ['BackupNotYours', 'That backup belongs to a different identity.'],
    ['BackupIncomplete', 'Some attachments are not on this device yet. Let file and voice message sync finish, then try the backup again.'],
    ['Busy', 'The engine is busy. Try again in a moment.'],
    ['NoSignaling', 'Could not reach a connection service. Check that you are online and try again in a moment. If none is turned on, turn one on in Settings > Connection.'],
  ];
  for (const [code, words] of table) if (text.includes(code)) return words;
  return text || 'Something went wrong.';
}

function toBase64(bytes: Uint8Array): string {
  let binary = '';
  const step = 0x8000;
  for (let i = 0; i < bytes.length; i += step) binary += String.fromCharCode(...bytes.subarray(i, i + step));
  return btoa(binary);
}

function fromBase64(text: string): Uint8Array {
  const binary = atob(text);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) out[i] = binary.charCodeAt(i);
  return out;
}

export class HostedChatEngine implements ChatEngineApi {
  private readonly engine: HostedEngine;
  private runtime: HostedRuntime | null = null;
  private manualGeneration = 0;
  private snapshot: DesktopSnapshot | null = null;
  private revision: string | null = null;
  private clearing = false;
  private refreshEpoch = 0;
  private state: ChatState;
  private readonly listeners = new Set<(state: ChatState) => void>();
  private card = '';
  private visible = false;
  private stopPromise?: Promise<void>;
  private active: string | null = null;
  private stopped = false;
  private phase: ChatState['phase'] = 'starting';
  private notice: string | null = null;
  private deviceLink: DeviceLinkState | null = null;
  private prefs: PrefsView = NO_PREFS;
  private error: string | null = null;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private needsSnapshot = false;
  private refreshing = false;
  private again = false;
  /** Number of additional older messages to keep in view for each chat. */
  private extra = new Map<string, number>();
  private current: Promise<boolean> = Promise.resolve(false);
  private lookup: { resolve: (p: { uid: string; name: string; safetyNumber: string; already: boolean }) => void; reject: (e: Error) => void } | null = null;
  private off: (() => void) | null = null;
  private offFocus: (() => void) | undefined;
  private draftRevision = 0;

  constructor(private readonly deps: HostedDeps) {
    this.engine = new HostedEngine(deps.bridge);
    this.state = this.shape(null);
  }

  /* ------------------------------------------------------------------ state */

  getState(): ChatState {
    return this.state;
  }

  subscribe(listener: (state: ChatState) => void): () => void {
    this.listeners.add(listener);
    listener(this.state);
    return () => this.listeners.delete(listener);
  }

  private shape(s: DesktopSnapshot | null): ChatState {
    const net = this.deps.network();
    const r = this.runtime;
    if (!s) {
      return {
        channels: [], answer: null, invite: null, requests: [], phase: this.phase, uid: '', contacts: [], groups: [], messages: {},
        signaling: 'idle', storageBackend: 'sqlite', queued: 0, error: this.error, notice: this.notice,
      };
    }
    const shaped = shapeState(s, {
      ownName: this.deps.ownName(),
      signaling: r?.signalingStatus() ?? 'idle',
      signalingConfigured: net.signaling.length > 0,
      hasTurn: net.turn.length > 0,
      storeForward: net.storeForward,
      via: () => 'webrtc',
      facts: (uid) => r?.factsFor(uid),
      progress: r?.progress ?? new Map(),
      incoming: r?.incoming ?? new Map(),
      phase: this.phase,
      error: this.error,
      notice: this.notice,
    });
    return { ...shaped, deviceLink: this.deviceLink, prefs: this.prefs, draftRevision: this.draftRevision };
  }

  private emit(): void {
    this.state = this.shape(this.snapshot);
    for (const l of this.listeners) l(this.state);
  }

  /** Build the state again soon (many events arrive together; one rebuild answers them all). */
  private scheduleRefresh(pull = true): void {
    if (this.stopped || this.clearing) return;
    this.needsSnapshot ||= pull;
    if (this.timer) return;
    this.timer = setTimeout(() => {
      this.timer = null;
      const needsSnapshot = this.needsSnapshot;
      this.needsSnapshot = false;
      if (needsSnapshot) void this.refresh();
      else if (!this.stopped && !this.clearing) this.emit();
    }, REFRESH_DELAY_MS);
  }

  /**
   * Read the engine's snapshot and show it. A call made while a read is running is not lost and not answered early: the read
   * runs once more, and every caller gets its promise, so "await refresh()" means the screen state is up to date.
   */
  private refresh(): Promise<boolean> {
    if (this.stopped || this.clearing) return Promise.resolve(false);
    if (this.refreshing) {
      this.again = true;
      return this.current;
    }
    this.refreshing = true;
    this.current = (async () => {
      let applied = false;
      try {
        do {
          this.again = false;
          applied = false;
          try {
            const epoch = this.refreshEpoch;
            const read = (base: string | null) => this.engine.call<ChatRefresh>('chat_refresh', {
              per_chat: WINDOW,
              expanded: Object.fromEntries(this.extra),
              base,
            });
            let update = await read(this.revision);
            if (this.stopped || this.clearing || epoch !== this.refreshEpoch) return false;
            let next = applyChatRefresh(this.snapshot, this.revision, update);
            if (!next) {
              update = await read(null);
              if (this.stopped || this.clearing || epoch !== this.refreshEpoch) return false;
              next = applyChatRefresh(null, null, update);
            }
            if (next) {
              const active = this.visible ? this.active : null;
              if (active) {
                const before = this.snapshot?.conversations.find((chat) => chat.id === active);
                const after = next.conversations.find((chat) => chat.id === active);
                // Linked-device history can arrive without a live MessageAdded event.
                if (after && after.unread > (before?.unread ?? 0)) this.markOpenConversation(active);
              }
              this.snapshot = next;
              this.revision = update.revision;
              this.runtime?.setOwnUid(next.own_uid ?? '');
              this.prefs = shapePrefs(next.prefs) ?? this.prefs;
              applied = true;
            }
          } catch {
            // Keep the picture we have.
          }
          this.emit();
        } while (this.again && !this.stopped);
        return applied;
      } finally {
        this.refreshing = false;
      }
    })();
    return this.current;
  }

  /** Show another page of a chat's older messages. */
  async loadEarlier(convId: string): Promise<void> {
    const before = this.extra.get(convId) ?? 0;
    const expanded = before + PAGE;
    this.extra.set(convId, expanded);
    if (!await this.refresh()) {
      if (this.extra.get(convId) === expanded) this.extra.set(convId, before);
      throw new Error('Could not load earlier messages. Try again.');
    }
  }

  clearNotice(): void {
    this.notice = null;
    this.error = null;
    this.emit();
  }

  private say(notice: string): void {
    this.notice = notice;
    this.emit();
  }

  private fail(error: unknown): string {
    const message = friendly(error);
    this.error = message;
    this.emit();
    return message;
  }

  /* ------------------------------------------------------------------ lifecycle */

  async start(): Promise<void> {
    this.phase = 'starting';
    this.emit();
    try {
      // Listen first: what the engine says while it starts (it subscribes to our mailbox at once) must not be missed.
      this.runtime = new HostedRuntime({
        engine: this.engine,
        network: this.deps.network,
        rtcConfig: this.deps.rtcConfig,
        changed: () => this.scheduleRefresh(),
        transferChanged: () => this.scheduleRefresh(false),
        ...this.deps.runtimeOverrides,
      });
      await this.runtime.attach();
      // Stopped while starting (a reload, the account ending): stopAndWait has already run its cleanup, so nothing more may
      // be added here, and the shell must not be told to start an engine it was just told to stop.
      if (this.stopped) return;
      const off = await this.engine.on('event', (e) => this.onEvent(e));
      if (this.stopped) {
        off();
        return;
      }
      this.off = off;
      await this.engine.start();
      if (this.stopped) return;
      this.updateDialFocus();
      const name = this.deps.ownName();
      if (name) await this.engine.call('set_display_name', { name }).catch(() => undefined);
      // The engine keeps quiet in quiet hours itself, in the person's own time (daylight saving and travel included).
      const zone = () => void this.engine.call('set_utc_offset', { minutes: -new Date().getTimezoneOffset() }).catch(() => undefined);
      zone();
      if (this.stopped) return;
      if (typeof window !== 'undefined') {
        window.addEventListener('focus', zone);
        this.offFocus = () => window.removeEventListener('focus', zone);
      }
      const network = this.deps.network();
      await this.chatTool('battery_idle', '', String(network.transportMode === 'BATTERY_SAVER')).catch(() => undefined);
      await this.engine.call('set_store_forward', {
        value: allowsInternetTransport(network.transportMode) && (network.storeForward || network.torMode === true),
      }).catch(() => undefined);
      // Private mode: files between your devices do not go over Tor (they wait for a direct local path).
      await this.engine.call('set_bulk_allowed', { allowed: this.deps.network().torMode !== true }).catch(() => undefined);
      this.card = (await this.engine.call<string>('own_card', { name: name || null }).catch(() => '')) ?? '';
      const loaded = await this.refresh();
      if (this.stopped) return;
      if (!loaded || !this.snapshot) throw new Error('Could not load your account. Restart PrivCord to try again.');
      const own = this.snapshot?.own_uid ?? null;
      if (this.deps.expectedUid && own !== this.deps.expectedUid) {
        throw new Error(
          own
            ? 'The engine holds a different identity than this app. Restart the app; if this stays, use Settings > Erase everything.'
            : 'The Rust engine has no identity yet.',
        );
      }
      this.phase = 'ready';
      this.emit();
    } catch (error) {
      if (this.stopped) return;
      this.phase = 'error';
      this.error = friendly(error);
      this.emit();
      // Startup already attached listeners; release them even while the fatal screen remains mounted.
      await this.stopAndWait().catch(() => undefined);
      throw error;
    }
  }

  stop(): void {
    void this.stopAndWait().catch(() => undefined);
  }

  /** Stop, and resolve once the shell's engine is gone (a new one started after this gets a fresh engine). */
  stopAndWait(): Promise<void> {
    if (this.stopPromise) return this.stopPromise;
    this.stopped = true;
    if (this.timer) clearTimeout(this.timer);
    this.off?.();
    this.offFocus?.();
    this.offFocus = undefined;
    this.runtime?.stop();
    this.stopPromise = this.engine.stop();
    return this.stopPromise;
  }

  setVisible(visible: boolean): void {
    const changed = this.visible !== visible;
    this.visible = visible;
    if (changed) this.updateDialFocus();
    if (visible && this.active) this.markOpenConversation(this.active);
  }

  openConversation(convId: string | null): void {
    const changed = this.active !== convId;
    this.active = convId;
    if (changed) this.updateDialFocus();
    if (convId && this.visible) this.markOpenConversation(convId);
  }

  private updateDialFocus(): void {
    if (this.stopped) return;
    void this.chatTool('dial_policy', this.visible ? this.active ?? '' : '', 'false').catch(() => undefined);
  }

  markOpenConversation(conversation: string): void {
    void this.engine.call('mark_conversation_read', { conversation })
      .then(() => this.scheduleRefresh()).catch(() => undefined);
  }

  /* ------------------------------------------------------------------ engine events the screens care about */

  private onEvent(event: unknown): void {
    if (isTransferUpdate(event)) return; // The runtime already updates progress and placeholders.
    if (event === 'DraftsChanged' || (typeof event === 'object' && event !== null && 'Lagged' in event)) {
      this.draftRevision++;
      this.emit();
      if (event === 'DraftsChanged') return;
    }
    if (typeof event === 'object' && event !== null) {
      const e = event as Record<string, Record<string, unknown>>;
      if (e.InviteFound && this.lookup) {
        this.lookup.resolve({
          uid: String(e.InviteFound.uid),
          name: String(e.InviteFound.name),
          safetyNumber: String(e.InviteFound.safety_number),
          already: e.InviteFound.already === true,
        });
        this.lookup = null;
      } else if (e.StorageTrouble) {
        this.say('This computer could not save something. Check that its disk has free space, or your chats and settings may not be kept.');
      } else if (e.ScheduledDropped) {
        this.say(`A scheduled message ("${String(e.ScheduledDropped.preview)}") was not sent: the friend or group it was for is no longer here.`);
      } else if (e.FileTurnedAway) {
        this.say(`A file from a friend (${String(e.FileTurnedAway.name)}) was turned away: this device has no room for it. Free some space (delete old files) and ask your friend to send it again.`);
      } else if (e.DeviceLink) {
        const d = e.DeviceLink;
        this.deviceLink = {
          stage: String(d.stage) as DeviceLinkState['stage'],
          ...(typeof d.code === 'string' ? { code: d.code } : {}),
          ...(typeof d.name === 'string' ? { name: d.name } : {}),
        };
      } else if (e.MessageAdded && e.MessageAdded.own === false) {
        void this.incoming(String(e.MessageAdded.conversation), String(e.MessageAdded.message_id));
      }
    } else if (event === 'InviteLookupFailed' && this.lookup) {
      this.lookup.reject(new Error('Could not find that invite. Check the words, make sure your friend still has the invite screen open, then try again.'));
      this.lookup = null;
    }
    this.scheduleRefresh();
  }

  /** A message arrived: read at once if that chat is open on screen, otherwise a notification. */
  private async incoming(conversation: string, messageId: string): Promise<void> {
    if (this.visible && this.active === conversation) return;
    await this.refresh();
    if (this.visible && this.active === conversation) return;
    const message = this.state.messages[conversation]?.find((m) => m.messageId === messageId);
    if (!message) return;
    const person = this.state.contacts.find((c) => c.uid === conversation)?.name;
    const group = this.state.groups.find((g) => g.groupId === conversation);
    const channel = this.state.channels.find((c) => c.id === conversation);
    const title = message.mentionsMe && group ? `Mentioned you in ${group.name}` : person ?? (group ? `${message.senderName} in ${group.name}` : channel ? `${message.senderName} in #${channel.name}` : message.senderName);
    const allowed = await this.chatTool<boolean>('notify', conversation, String(message.mentionsMe === true)).catch(() => false);
    if (allowed && (!this.visible || this.active !== conversation)) {
      this.deps.onNotify(message, title, this.prefs.silentChats.includes(conversation));
    }
  }

  /* ------------------------------------------------------------------ devices of the account */

  /**
   * Linking needs a relay, and just after the app starts its relay sockets are still connecting (the engine answers
   * NoSignaling until one is up). Instead of failing on the first tap, wait for them for a few seconds.
   */
  private async whenRelaysAnswer<T>(call: () => Promise<T>): Promise<T> {
    const until = Date.now() + (this.deps.relayWaitMs ?? RELAY_WAIT_MS);
    for (;;) {
      try {
        return await call();
      } catch (e) {
        const text = e instanceof Error ? e.message : String(e);
        if (!text.includes('NoSignaling') || Date.now() >= until) throw e;
        await new Promise((resolve) => setTimeout(resolve, RELAY_POLL_MS));
      }
    }
  }

  /** On the device holding the account key: a code for the new device to scan or type. */
  async startDeviceLink(): Promise<string> {
    // An earlier link's "linked" or "failed" must not stay on screen while this one starts.
    this.deviceLink = null;
    this.emit();
    try {
      const code = await this.whenRelaysAnswer(() => this.engine.call<string>('start_device_link'));
      this.scheduleRefresh();
      return code;
    } catch (e) {
      throw new Error(friendly(e));
    }
  }

  /** On the new device: join with the code from the other device. */
  async joinDeviceLink(code: string, name: string): Promise<void> {
    // An earlier link's "linked" or "failed" must not stay on screen while this one starts.
    this.deviceLink = null;
    this.emit();
    try {
      await this.whenRelaysAnswer(() => this.engine.call('join_device_link', { code: code.trim(), name: name.trim() || 'Computer' }));
    } catch (e) {
      throw new Error(friendly(e));
    }
  }

  /** On the new device: show a QR for the phone to scan (the phone then shows six digits to type here). */
  async startScanLinkOffer(name: string): Promise<string> {
    // An earlier link's "linked" or "failed" must not stay on screen while this one starts.
    this.deviceLink = null;
    this.emit();
    try {
      const code = await this.whenRelaysAnswer(() => this.engine.call<string>('start_scan_link_offer', { name: name.trim() || 'Computer' }));
      this.scheduleRefresh();
      return code;
    } catch (e) {
      throw new Error(friendly(e));
    }
  }

  /** On the new device: the six digits from the phone. True when they match. */
  async submitLinkCode(digits: string): Promise<boolean> {
    try {
      const ok = await this.engine.call<boolean>('submit_link_code', { digits });
      this.scheduleRefresh();
      return ok === true;
    } catch (e) {
      throw new Error(friendly(e));
    }
  }

  /** On the device holding the account key: a code scanned from the new device's QR. */
  async hostScannedLink(code: string): Promise<void> {
    // An earlier link's "linked" or "failed" must not stay on screen while this one starts.
    this.deviceLink = null;
    this.emit();
    try {
      await this.whenRelaysAnswer(() => this.engine.call('host_scanned_link', { code: code.trim() }));
      this.scheduleRefresh();
    } catch (e) {
      throw new Error(friendly(e));
    }
  }

  /** On the device holding the account key: the 6 digits match (or not). */
  async confirmDeviceLink(accept: boolean): Promise<void> {
    try {
      await this.engine.call('confirm_device_link', { accept });
      this.scheduleRefresh();
    } catch (e) {
      throw new Error(friendly(e));
    }
  }

  async insight(name: string, input: unknown): Promise<unknown> {
    return this.engine.call<unknown>('insight', { name, input: JSON.stringify(input) });
  }

  async diagnostics(app: unknown): Promise<string> {
    return this.engine.call<string>('diagnostics', { app: JSON.stringify(app) });
  }

  diagLog(category: string, event: string, detail: string): void {
    void this.engine.call('diag_log', { category, event, detail }).catch(() => undefined);
  }

  async diagExport(about: string): Promise<string> {
    return this.engine.call<string>('diag_export', { about });
  }

  async diagClear(): Promise<void> {
    await this.engine.call('diag_clear');
  }

  async setDiagEnabled(on: boolean): Promise<void> {
    await this.engine.call('set_diag_enabled', { enabled: on });
  }

  async diagStatus(): Promise<{ enabled: boolean; entries: number }> {
    return this.engine.call<{ enabled: boolean; entries: number }>('diag_status');
  }

  async serverVerifyProof(key: string, nonce: string, sig: string): Promise<boolean> {
    return this.engine.call<boolean>('server_verify_proof', { key, nonce, sig }).catch(() => false);
  }

  async serverVerifyCapabilities(key: string, nonce: string, proof: string): Promise<boolean> {
    return this.engine.call<boolean>('server_verify_capabilities', { key, nonce, proof }).catch(() => false);
  }

  async serverVerifyPrivateProfile(key: string, nonce: string, network: string, proof: string): Promise<string | null> {
    return this.engine.call<string | null>('server_verify_private_profile', { key, nonce, network, proof }).catch(() => null);
  }

  async serverFingerprint(key: string): Promise<string> {
    return this.engine.call<string>('server_fingerprint', { key }).catch(() => '');
  }

  async selfTest(): Promise<Array<{ name: string; ok: boolean; detail: string }>> {
    return this.engine.call<Array<{ name: string; ok: boolean; detail: string }>>('self_test');
  }

  setSecureScreen(on: boolean): void {
    void this.engine.call('set_secure_screen', { on }).then(() => this.refresh(), () => undefined);
  }

  setSyncMedia(on: boolean): void {
    void this.engine.call('set_sync_media', { on }).then(() => this.refresh(), () => undefined);
  }

  async storageByChat(): Promise<Array<{ id: string; messages: number; files: number; bytes: number; fileBytes: number; fileIds: string[] }>> {
    const raw = await this.engine.call<unknown>('storage_by_chat');
    if (!Array.isArray(raw)) throw new Error('Could not load storage by chat.');
    return raw.map((r) => {
      const o = r as Record<string, unknown>;
      return {
        id: String(o.id),
        messages: Number(o.messages ?? 0),
        files: Number(o.files ?? 0),
        bytes: Number(o.bytes ?? 0),
        fileBytes: Number(o.file_bytes ?? 0),
        fileIds: Array.isArray(o.file_ids) ? o.file_ids.map(String) : [],
      };
    });
  }

  async quickTimes(): Promise<{ label: string; at: number }[]> {
    return localScheduleTimes();
  }

  togglePin(conversation: string): void {
    void this.engine.call('toggle_pin', { conversation }).then(() => this.refresh(), () => undefined);
  }

  async setArchived(conversation: string, archived: boolean): Promise<void> {
    await this.engine.call('set_archived', { conversation, archived });
    await this.refresh();
  }

  async setMuteUntil(conversation: string, untilMs: number): Promise<void> {
    await this.engine.call('set_mute_until', { conversation, until_ms: Math.max(0, Math.round(untilMs)) });
    await this.refresh();
  }

  chatTool = async <T>(action: string, id: string, value = ''): Promise<T> => {
    return JSON.parse(await this.engine.call<string>('chat_tool', { action, id, value })) as T;
  };

  async syncNow(): Promise<void> {
    await this.chatTool('sync_now', '');
    this.scheduleRefresh();
  }

  async setSilent(conversation: string, silent: boolean): Promise<void> {
    await this.engine.call('set_silent', { conversation, silent });
    await this.refresh();
  }

  async messageReceipts(messageId: string): Promise<DeviceReceipt[]> {
    return shapeReceipts(await this.engine.call<unknown>('message_receipts', { message_id: messageId }).catch(() => null));
  }

  async meshHops(): Promise<Record<string, number>> {
    return shapeHops(await this.engine.call<unknown>('mesh_hops').catch(() => null));
  }

  setQuietHours(enabled: boolean, from: number, to: number): void {
    void this.engine.call('set_quiet_hours', { enabled, from, to }).then(() => this.refresh(), () => undefined);
  }

  cancelDeviceLink(): void {
    this.deviceLink = null;
    void this.engine.call('cancel_device_link').catch(() => undefined);
    this.scheduleRefresh();
  }

  async scheduleMessage(convId: string, text: string, at: number): Promise<SendResult> {
    try {
      await this.engine.call('schedule_message', { target: convId, group: this.kindOf(convId) === 'group', text, at });
      this.scheduleRefresh();
      return { ok: true };
    } catch (e) {
      return { ok: false, error: friendly(e) };
    }
  }

  async cancelScheduled(id: string): Promise<void> {
    await this.deviceCall('cancel_scheduled', { id });
  }

  async requestDeviceRemoval(deviceId: string): Promise<void> {
    await this.deviceCall('request_device_removal', { device: deviceId });
  }

  async cancelDeviceRemoval(deviceId: string): Promise<void> {
    await this.deviceCall('cancel_device_removal', { device: deviceId });
  }

  async removeDeviceNow(deviceId: string, phrase: string, passphrase = ''): Promise<void> {
    await this.deviceCall('remove_device_now', { device: deviceId, phrase, passphrase });
  }

  private async deviceCall(command: string, args: Record<string, unknown>): Promise<void> {
    try {
      await this.engine.call(command, args);
      this.scheduleRefresh();
    } catch (e) {
      throw new Error(friendly(e));
    }
  }

  /* ------------------------------------------------------------------ identity and friends */

  myInvite(): string {
    return this.card;
  }

  async refreshOwnName(name: string): Promise<void> {
    await this.engine.call('set_display_name', { name: name.trim() });
    this.card = (await this.engine.call<string>('own_card', { name: name.trim() || null })) ?? this.card;
  }

  async createInvite(): Promise<{ words: string; expiresAt: number }> {
    const invite = await this.engine.call<{ words: string; expires_at: number }>('create_invite').catch((e) => {
      throw new Error(friendly(e));
    });
    this.scheduleRefresh();
    return { words: invite.words, expiresAt: invite.expires_at };
  }

  closeInvite(): void {
    void this.engine.call('stop_invite').catch(() => undefined);
  }

  async previewInvite(text: string): Promise<{ uid: string; name: string; safetyNumber: string; already: boolean }> {
    let mine: NonNullable<typeof this.lookup> | null = null;
    const found = new Promise<{ uid: string; name: string; safetyNumber: string; already: boolean }>((resolve, reject) => {
      mine = { resolve, reject };
      this.lookup = mine;
    });
    // Only ever clear our own lookup: a later lookup must not be cancelled by this one's timer.
    const release = () => {
      if (this.lookup === mine) this.lookup = null;
    };
    let preview: { uid: string; name: string; safety_number: string; already: boolean } | null;
    try {
      preview = await this.engine.call('preview_invite', { text });
    } catch (e) {
      release();
      throw new Error(friendly(e));
    }
    if (preview) {
      release();
      return { uid: preview.uid, name: preview.name, safetyNumber: preview.safety_number, already: preview.already };
    }
    // Six words: the search is running.
    let timer: ReturnType<typeof setTimeout> | undefined;
    const timeout = new Promise<never>((_, reject) => {
      timer = setTimeout(() => {
        release();
        reject(new Error('Could not find that invite. Check the words, make sure your friend still has the invite screen open, then try again.'));
      }, LOOKUP_WAIT_MS);
    });
    return Promise.race([found, timeout]).finally(() => clearTimeout(timer));
  }

  async addContact(text: string): Promise<string> {
    const preview = await this.previewInvite(text);
    try {
      const uid = await this.engine.call<string>('accept_invite', { text });
      // The screens show the new friend as soon as this returns, so the state must already have them.
      await this.refresh();
      this.say(preview.already ? `${preview.name} is already in your friends.` : `${preview.name} added. Connecting…`);
      return uid;
    } catch (e) {
      throw new Error(friendly(e));
    }
  }

  retryAnswer(): void {
    void this.engine.call('retry_answer').catch((e) => this.fail(e));
  }

  clearAnswer(): void {
    void this.engine.call('clear_answer').then(() => this.scheduleRefresh()).catch(() => undefined);
  }

  async acceptRequest(uid: string): Promise<string> {
    try {
      const accepted = await this.engine.call<string>('accept_request', { uid });
      this.scheduleRefresh();
      return accepted;
    } catch (e) {
      throw new Error(friendly(e));
    }
  }

  dismissRequest(uid: string): void {
    void this.engine.call('dismiss_request', { uid }).then(() => this.scheduleRefresh()).catch(() => undefined);
  }

  setChecked(uid: string): void {
    void this.engine.call('set_checked', { uid, checked: true }).then(() => this.scheduleRefresh()).catch((e) => this.fail(e));
  }

  async safetyNumberFor(uid: string): Promise<string> {
    return this.snapshot?.contacts.find((c) => c.uid === uid)?.safety_number ?? '';
  }

  setNickname(uid: string, name: string): void {
    void this.engine.call('rename_contact', { uid, name }).then(() => this.scheduleRefresh()).catch((e) => this.fail(e));
  }

  async repairContact(uid: string): Promise<void> {
    try {
      await this.engine.call('repair_contact', { uid });
      this.scheduleRefresh();
    } catch (e) {
      throw new Error(friendly(e));
    }
  }

  removeContact(uid: string): void {
    // The screens call this inside a try/catch and expect a refusal at once, so check the one rule here.
    if (this.state.groups.some((g) => g.members.some((m) => m.uid === uid))) {
      throw new Error('Leave the groups you share first, then you can remove this friend.');
    }
    void this.engine.call('remove_contact', { uid }).then(() => this.scheduleRefresh()).catch((e) => this.fail(e));
  }

  async requestChat(uid: string): Promise<void> {
    try {
      await this.engine.call('request_chat', { uid });
      this.scheduleRefresh();
    } catch (e) {
      throw new Error(friendly(e));
    }
  }

  setAcceptRequests(value: boolean): void {
    void this.engine.call('set_accept_requests', { value }).catch(() => undefined);
  }

  setGroupOnly(value: boolean): void {
    void this.engine.call('set_group_only', { value }).then(() => this.scheduleRefresh()).catch(() => undefined);
  }

  /* ------------------------------------------------------------------ messages and files */

  private kindOf(convId: string): 'channel' | 'group' | 'direct' {
    if (convId.startsWith('chan:')) return 'channel';
    return this.state.groups.some((g) => g.groupId === convId) ? 'group' : 'direct';
  }

  async send(convId: string, rawText: string, replyToId?: string): Promise<SendResult> {
    try {
      const kind = this.kindOf(convId);
      if (kind === 'channel') await this.engine.call('send_channel_message', { name: convId.slice(5), text: rawText });
      else if (kind === 'group') await this.engine.call('send_group_message', { group: convId, text: rawText, reply_to: replyToId });
      else await this.engine.sendMessage(convId, rawText, replyToId);
      this.scheduleRefresh();
      return { ok: true };
    } catch (e) {
      return { ok: false, error: friendly(e) };
    }
  }

  async sendFile(convId: string, file: { name: string; mime: string; bytes: Uint8Array }, replyToId?: string): Promise<SendResult> {
    try {
      const tooBig = validateFileSize(file.bytes.length);
      if (tooBig) return { ok: false, error: tooBig };
      if (file.bytes.length > MAX_FILE_BYTES) return { ok: false, error: 'That file is too big.' };
      const mime = file.mime || 'application/octet-stream';
      const group = this.kindOf(convId) === 'group';
      if (this.engine.rawFiles) {
        // The bytes themselves, not a base64 text: a big file never becomes a giant string.
        await this.engine.sendFileBytes({ ...(group ? { group: convId } : { peer: convId }), name: file.name, mime, reply_to: replyToId }, file.bytes);
      } else {
        const args = { name: file.name, mime, data: toBase64(file.bytes), reply_to: replyToId };
        if (group) await this.engine.call('send_group_file', { group: convId, ...args });
        else await this.engine.call('send_file', { peer: convId, ...args });
      }
      this.scheduleRefresh();
      return { ok: true };
    } catch (e) {
      return { ok: false, error: friendly(e) };
    }
  }

  async sendBigFile(convId: string, file: File, replyToId?: string, progress?: BigFileProgress): Promise<SendResult> {
    if (!this.engine.bigFiles) return { ok: false, error: `Files can be at most ${formatBytes(MAX_FILE_BYTES)}.` };
    if (this.kindOf(convId) === 'group') return { ok: false, error: `Groups take files up to ${formatBytes(MAX_FILE_BYTES)}.` };
    if (file.size > MAX_DIRECT_FILE_BYTES) return { ok: false, error: `Files can be at most ${formatBytes(MAX_DIRECT_FILE_BYTES)}.` };
    let id: string | null = null;
    try {
      id = await this.engine.call<string>('begin_file_upload', { size: file.size });
      progress?.onProgress?.(0, file.size);
      for (let offset = 0; offset < file.size; offset += UPLOAD_SLICE_BYTES) {
        if (progress?.signal?.aborted) throw new Error('Cancelled.');
        const piece = new Uint8Array(await file.slice(offset, offset + UPLOAD_SLICE_BYTES).arrayBuffer());
        await this.engine.uploadChunk({ id, size: file.size, offset }, piece);
        progress?.onProgress?.(Math.min(offset + piece.length, file.size), file.size);
      }
      if (progress?.signal?.aborted) throw new Error('Cancelled.');
      const staged = id;
      id = null;
      await this.engine.call('finish_file_upload', { peer: convId, id: staged, name: file.name, mime: file.type || 'application/octet-stream', size: file.size, reply_to: replyToId });
      this.scheduleRefresh();
      return { ok: true };
    } catch (e) {
      if (id) await this.engine.call('cancel_file_upload', { id }).catch(() => undefined);
      return { ok: false, error: friendly(e) };
    }
  }

  saveFile(messageId: string, name: string): Promise<boolean> {
    return this.engine.saveFileAs(messageId, name);
  }

  async getFile(messageId: string): Promise<{ blob: Blob; meta: FileMeta } | null> {
    if (this.engine.rawFiles) {
      const raw = await this.engine.loadFileBytes(messageId);
      const known = this.snapshot?.conversations.flatMap((c) => c.messages).find((m) => m.id === messageId);
      if (raw && known) {
        return {
          blob: new Blob([raw as Uint8Array<ArrayBuffer>], { type: known.file_mime }),
          meta: { name: known.text, mime: known.file_mime, size: raw.length, sha256: '' },
        };
      }
      if (!raw) return null;
    }
    const file = await this.engine.call<{ name: string; mime: string; data: string } | null>('load_file', { message_id: messageId }).catch(() => null);
    if (!file) return null;
    const bytes = fromBase64(file.data);
    return {
      blob: new Blob([bytes as Uint8Array<ArrayBuffer>], { type: file.mime }),
      meta: { name: file.name, mime: file.mime, size: bytes.length, sha256: '' },
    };
  }

  async retry(messageId: string): Promise<void> {
    // Send it again from the start (a refused file, say), and dial now instead of waiting out the retry delay.
    await this.engine.call('retry_message', { message_id: messageId }).catch((e) => this.fail(e));
    await this.engine.call('reset_dial_backoff', {}).catch(() => undefined);
    this.scheduleRefresh();
  }

  deleteMessage(messageId: string, everyone: boolean): void {
    void this.engine.call('delete_message', { message_id: messageId, everyone }).then(() => this.scheduleRefresh()).catch((e) => this.fail(e));
  }

  react(messageId: string, emoji: string): void {
    void this.engine.call('react', { message_id: messageId, emoji }).then(() => this.scheduleRefresh()).catch((e) => this.fail(e));
  }

  /** The screens search as the person types and expect an answer at once, so this scans what is on screen. */
  search(query: string, limit = 50): SearchHit[] {
    const needle = query.trim().toLowerCase();
    if (needle.length < 2) return [];
    const hits: SearchHit[] = [];
    for (const [convId, list] of Object.entries(this.state.messages)) {
      const convName =
        (convId === this.state.uid ? 'Saved messages' : this.state.contacts.find((c) => c.uid === convId)?.name) ??
        this.state.groups.find((g) => g.groupId === convId)?.name ??
        (convId.startsWith('chan:') ? `#${convId.slice(5)}` : convId);
      for (const m of list) {
        if (m.deleted || !m.text.toLowerCase().includes(needle)) continue;
        hits.push({ messageId: m.messageId, convId, convName, senderName: m.senderName, text: m.text, at: m.clientCreatedAt });
      }
    }
    return hits.sort((a, b) => b.at - a.at).slice(0, limit);
  }

  /* ------------------------------------------------------------------ groups and channels */

  async createGroup(name: string, memberUids: string[]): Promise<string> {
    try {
      const id = await this.engine.call<string>('create_group', { name, members: memberUids });
      this.scheduleRefresh();
      return id;
    } catch (e) {
      throw new Error(friendly(e));
    }
  }

  private async group(command: string, args: Record<string, unknown>): Promise<void> {
    try {
      await this.engine.call(command, args);
      this.scheduleRefresh();
    } catch (e) {
      throw new Error(friendly(e));
    }
  }

  addGroupMember(groupId: string, uid: string): Promise<void> {
    return this.group('add_group_member', { group: groupId, uid });
  }

  removeGroupMember(groupId: string, uid: string): Promise<void> {
    return this.group('remove_group_member', { group: groupId, uid });
  }

  async recreateLegacyGroup(oldId: string): Promise<string> {
    try {
      const id = await this.engine.call<string>('recreate_legacy_group', { old_id: oldId });
      this.scheduleRefresh();
      return id;
    } catch (e) {
      throw new Error(friendly(e));
    }
  }

  dismissLegacyGroup(oldId: string): Promise<void> {
    return this.group('dismiss_legacy_group', { old_id: oldId });
  }

  leaveGroup(groupId: string): Promise<void> {
    return this.group('leave_group', { group: groupId });
  }

  renameGroup(groupId: string, name: string): Promise<void> {
    return this.group('rename_group', { group: groupId, name });
  }

  async joinChannel(raw: string): Promise<string> {
    try {
      const name = await this.engine.call<string>('join_channel', { name: raw });
      this.scheduleRefresh();
      // The engine answers with the bare name; the screens know a channel by its conversation id.
      return `chan:${name}`;
    } catch (e) {
      throw new Error(friendly(e));
    }
  }

  leaveChannel(convId: string): void {
    void this.engine.call('leave_channel', { name: convId.replace(/^chan:/, '') }).then(() => this.scheduleRefresh()).catch((e) => this.fail(e));
  }

  muteSender(uid: string): void {
    void this.engine.call('set_muted', { uid, muted: true }).then(() => this.scheduleRefresh()).catch((e) => this.fail(e));
  }

  /* ------------------------------------------------------------------ backup, network, settings */

  async exportBackup(passphrase: string): Promise<string> {
    try {
      return await this.engine.call<string>('export_backup', { passphrase });
    } catch (e) {
      throw new Error(friendly(e));
    }
  }

  async importBackup(text: string, passphrase: string): Promise<{ friends: number; groups: number; messages: number }> {
    try {
      const r = await this.engine.call<{ friends: number; groups: number; messages: number }>('import_backup', { text, passphrase });
      this.scheduleRefresh();
      return r;
    } catch (e) {
      throw new Error(friendly(e));
    }
  }

  reloadNetwork(): void {
    this.runtime?.reloadNetwork();
    const network = this.deps.network();
    void this.chatTool('battery_idle', '', String(network.transportMode === 'BATTERY_SAVER')).catch(() => undefined);
    void this.engine.call('set_store_forward', {
      value: allowsInternetTransport(network.transportMode) && (network.storeForward || network.torMode === true),
    }).catch(() => undefined);
  }

  enableStoreForward(): void {
    if (!allowsInternetTransport(this.deps.network().transportMode)) {
      this.say('Store-and-forward is unavailable in the current connection mode.');
      return;
    }
    this.deps.persistStoreForward();
    void this.engine.call('set_store_forward', { value: true }).catch(() => undefined);
    this.say('Store-and-forward is on. Messages now also travel (encrypted) through the relays, so they arrive even when a direct link is not possible.');
  }

  /* ------------------------------------------------------------------ Bluetooth and manual connection codes */

  async bluetoothAvailable(): Promise<boolean> {
    const network = this.deps.network();
    if (!allowsBluetoothTransport(network.transportMode)) return false;
    return (await this.runtime?.bluetoothAvailable()) ?? false;
  }

  async connectBluetooth(uid: string): Promise<void> {
    const network = this.deps.network();
    if (!allowsBluetoothTransport(network.transportMode)) {
      throw new Error('Bluetooth is disabled by the current connection settings.');
    }
    if (!this.runtime) throw new Error('The engine is not ready yet.');
    if (!this.state.contacts.some((c) => c.uid === uid)) throw new Error('Add your friend first.');
    await this.runtime.connectBluetooth(uid);
  }

  private encodeManual(kind: 'offer' | 'answer', sdp: string): string {
    const id = this.deps.identity;
    if (!id || !this.deps.context) throw new Error('Manual connection codes are not available right now.');
    return encodeManualSignal(
      createManualSignal({
        kind,
        conversationId: this.deps.context,
        fromUid: id.uid,
        fromDeviceId: id.deviceId,
        publicKeyJwk: id.publicJwk,
        dhJwk: id.dhPublicJwk,
        identityProof: id.identityProof,
        sdp,
        nonce: randomNonce(),
      }),
    );
  }

  /** A code from the other device: must be for us, a friend, and honest about whose keys it carries. */
  private async decodeManual(code: string, want: 'offer' | 'answer'): Promise<{ from: string; sdp: string }> {
    const context = this.deps.context;
    if (!context || !this.deps.identity) throw new Error('Manual connection codes are not available right now.');
    const decoded = decodeManualSignal(code, context);
    if (!decoded.ok) throw new Error(decoded.error);
    const signal = decoded.value;
    if (signal.kind !== want) {
      throw new Error(want === 'offer' ? 'That is a reply. Paste the offer from your friend instead.' : "That is an offer. Paste it on your friend's device and send back the reply.");
    }
    if (signal.fromUid === this.deps.identity.uid) throw new Error('That code was made on this device.');
    if (!(await uidMatchesKeys(signal.fromUid, signal.dhJwk, signal.publicKeyJwk, signal.identityProof))) {
      throw new Error('That code is damaged: its identity does not match its key.');
    }
    if (!this.state.contacts.some((c) => c.uid === signal.fromUid)) {
      throw new Error('That code is from someone who is not in your friends yet. Add them with their invite first.');
    }
    return { from: signal.fromUid, sdp: signal.sdp };
  }

  async createManualOffer(uid: string): Promise<string> {
    if (!this.runtime) throw new Error('The engine is not ready yet.');
    if (!this.state.contacts.some((c) => c.uid === uid)) throw new Error('Add this friend first.');
    this.manualGeneration++;
    return this.encodeManual('offer', await this.runtime.manualOffer(uid));
  }

  async applyManualAnswer(code: string): Promise<void> {
    const runtime = this.runtime;
    if (!runtime) throw new Error('The engine is not ready yet.');
    const generation = this.manualGeneration;
    const { from, sdp } = await this.decodeManual(code, 'answer');
    if (generation !== this.manualGeneration || runtime !== this.runtime) throw new Error('This connection attempt ended.');
    await runtime.manualApply(from, sdp);
  }

  async acceptManualOffer(code: string): Promise<string> {
    const runtime = this.runtime;
    if (!runtime) throw new Error('The engine is not ready yet.');
    const generation = ++this.manualGeneration;
    const { from, sdp } = await this.decodeManual(code, 'offer');
    if (generation !== this.manualGeneration || runtime !== this.runtime) throw new Error('This connection attempt ended.');
    return this.encodeManual('answer', await runtime.manualAccept(from, sdp));
  }

  cancelManual(): void {
    this.manualGeneration++;
    this.runtime?.cancelManual();
  }

  /* ------------------------------------------------------------------ emergency wipe */

  /**
   * The emergency wipe works on a `LocalStore`. With the engine, the data lives in the engine's own database, so this stands in
   * for it: clearing it wipes the engine (and its identity secret), and there is no separate schema to destroy.
   */
  get localStore(): WipeStore {
    // The wipe stops networking (and so the engine) before it erases data, so this cannot rely on the engine running: the
    // shell deletes the database and the identity itself, and a failure fails the step instead of reading "erased".
    const wipe = async () => {
      if (this.deps.bridge.erase) await this.deps.bridge.erase();
      else {
        // The engine reports what it erased and what failed; a partial report must not read as "erased" (it goes on from the
        // last finished step when run again).
        const report = (await this.engine.call('wipe_everything')) as { complete?: boolean; failed_step_ids?: string[] } | null;
        if (report && report.complete === false) {
          throw new Error(`Some data could not be erased (${(report.failed_step_ids ?? []).join(', ') || 'unfinished'}). Try again.`);
        }
      }
      await this.deps.deleteSecret(ENGINE_IDENTITY_KEY).catch(() => undefined);
    };
    return { clearAll: wipe, clearMessages: async () => undefined, destroySchema: async () => undefined };
  }

  async clearLocalData(): Promise<void> {
    this.clearing = true;
    this.refreshEpoch++;
    try {
      await this.localStore.clearAll();
      this.snapshot = null;
      this.revision = null;
      this.prefs = NO_PREFS;
      this.extra.clear();
      this.emit();
    } finally {
      this.clearing = false;
    }
  }

  async clearConversation(conversation: string): Promise<void> {
    const report = await this.engine.call<{ complete: boolean }>('wipe_conversation', {
      conversation, erase_session: false,
    });
    await this.refresh();
    if (!report?.complete) throw new Error('Chat history was only partially cleared.');
  }

  async clearLocalChat(): Promise<void> {
    // Every chat, loaded or not, and a failure is reported: the emergency erase said "erased" whatever happened here.
    const conversations = new Set([
      ...Object.keys(this.state.messages),
      ...this.state.contacts.map((c) => c.uid),
      ...this.state.groups.map((g) => g.groupId),
    ]);
    let failed = 0;
    for (const conversation of conversations) {
      const report = await this.engine
        .call<{ complete: boolean }>('wipe_conversation', { conversation, erase_session: false })
        .catch(() => null);
      if (report?.complete !== true) failed += 1;
    }
    this.scheduleRefresh();
    if (failed > 0) throw new Error(`${failed} chat(s) could not be fully cleared.`);
  }

  eraseLocalChatSession(): void {
    // The full wipe (`localStore.clearAll`) closes every session with the rest of the engine's data.
  }
}

/** The engine's preferences (JSON with snake_case names) in the shape the screens use. */
export function shapePrefs(raw: unknown): PrefsView | null {
  if (typeof raw !== 'object' || raw === null) return null;
  const r = raw as Record<string, unknown>;
  const strings = (v: unknown): string[] => (Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : []);
  const q = (r.quiet ?? {}) as Record<string, unknown>;
  const mute: Record<string, number> = {};
  for (const [k, v] of Object.entries((r.mute_until ?? {}) as Record<string, unknown>)) if (typeof v === 'number') mute[k] = v;
  return {
    pins: strings(r.pins),
    archived: strings(r.archived),
    muteUntil: mute,
    quiet: { enabled: q.enabled === true, from: Number(q.from ?? 1320) || 0, to: Number(q.to ?? 420) || 0 },
    secureScreen: r.secure_screen === true,
    silentChats: strings(r.silent_chats),
    syncMedia: r.sync_media !== false,
    ...(typeof r.invite_progress === 'string' ? { inviteProgress: r.invite_progress } : {}),
    ...(r.confirmed_checks ? { confirmedChecks: Object.fromEntries(
      Object.entries(r.confirmed_checks).filter(([, value]) => typeof value === 'string'),
    ) as Record<string, string> } : {}),
    ...(r.sync_checked_at ? { syncCheckedAt: shapeHops(r.sync_checked_at) } : {}),
  };
}

/** `message_receipts` rows (snake_case) as the screens use them; anything malformed is dropped. */
export function shapeReceipts(raw: unknown): DeviceReceipt[] {
  if (!Array.isArray(raw)) return [];
  const out: DeviceReceipt[] = [];
  for (const x of raw) {
    const r = (x ?? {}) as Record<string, unknown>;
    if (typeof r.device_id !== 'string' || (r.state !== 'delivered' && r.state !== 'read' && r.state !== 'waiting')) continue;
    out.push({ deviceId: r.device_id, deviceName: typeof r.device_name === 'string' ? r.device_name : null, state: r.state, at: Number(r.at) || 0 });
  }
  return out;
}

/** `mesh_hops`: conversation id to a hop count (whole, at least 0). */
export function shapeHops(raw: unknown): Record<string, number> {
  const out: Record<string, number> = {};
  if (typeof raw === 'object' && raw !== null) for (const [k, v] of Object.entries(raw)) if (typeof v === 'number' && v >= 0) out[k] = Math.floor(v);
  return out;
}
