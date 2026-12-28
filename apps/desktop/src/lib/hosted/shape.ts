import { connectionStage } from '../connectionStage';
import { displayMentions } from '../mentions';
/**
 * Turns the Rust engine's snapshot (as JSON) into the `ChatState` the screens already read. This is the desktop's version
 * of what `RustChatEngine.publish` does on Android. It is a pure function so it is tested without Tauri.
 */
import {
  BLUETOOTH_PATH,
  MAX_GROUP_MEMBERS,
  classifyPath,
  diagnoseConnection,
  summarizeReactions,
  type ConnectionPath,
  type DeliveryState,
  type Diagnosis,
} from '@duochat/protocol';
import type {
  ChannelView,
  ChatState,
  ConnState,
  ContactView,
  GroupView,
  InviteRequest,
  LastMessage,
  MemberView,
  UiMessage,
} from '../chatTypes';
import type { StoredMessage } from '../chatTypes';
import type { SignalingStatus } from '../signalingStatus';

/* ---- the engine's JSON (serde output of the FFI types) ---- */

export type LinkStateJson =
  | 'Offline'
  | 'Connecting'
  | { Connected: { path: PathKindJson } }
  | { Reconnecting: { attempt: number } }
  | { Failed: { authentication: boolean } };
export type PathKindJson = 'DirectLan' | 'DirectNat' | 'Relayed' | 'Bluetooth' | 'Unknown';
export type DeliveryJson = 'Queued' | 'Sent' | 'Delivered' | 'Read' | 'Failed' | 'Expired' | 'Cancelled';

export interface ContactJson {
  uid: string;
  name: string | null;
  display_name: string;
  introduced_by: string | null;
  verified: boolean;
  checked: boolean;
  safety_number: string;
  link: LinkStateJson;
  can_message: boolean;
  /** We added them from their card and they have not added us back yet. */
  awaiting_acceptance?: boolean;
  /** We asked this group member to chat and wait for their answer. */
  chat_requested?: boolean;
}

export interface MessageJson {
  id: string;
  sender: string;
  text: string;
  created_at: number;
  delivery: DeliveryJson;
  reply_to: string | null;
  is_file: boolean;
  file_mime: string;
  file_size: number;
  deleted: boolean;
  reactions: { emoji: string; count: number; mine: boolean }[];
  pending: number;
  total: number;
}

export interface ConversationJson {
  id: string;
  messages: MessageJson[];
  last: { text: string; at: number; own: boolean; sender: string } | null;
  unread: number;
}

export interface GroupJson {
  id: string;
  name: string;
  created_by: string;
  members: { uid: string; admin: boolean }[];
  am_admin: boolean;
  full: boolean;
  max_members: number;
  connected: number;
}

export interface SnapshotJson {
  seq: number;
  own_uid: string | null;
  contacts: ContactJson[];
  conversations: ConversationJson[];
  groups: GroupJson[];
  channels: string[];
  muted: string[];
  invite: { words: string; expires_at: number } | null;
  requests: { uid: string; name: string; safety_number: string; in_group?: boolean }[];
  answer: { uid: string; status: 'Sent' | 'Failed' } | null;
  lookup_pending: boolean;
  queued: number;
  channel_people: { uid: string; name: string }[];
  legacy_groups?: { old_id: string; name: string; members: string[]; missing: number }[];
  devices?: {
    id: string;
    name: string;
    added_at: number;
    this_device: boolean;
    last_seen?: number | null;
    sync_confirmed?: boolean | null;
    media_sync_enabled?: boolean | null;
    media_pending_files?: number | null;
    media_pending_bytes?: number | null;
    media_reported_at?: number | null;
    stale?: boolean;
    removal_at?: number | null;
  }[];
  holds_account_key?: boolean;
  sync_lost?: number;
  usage?: { messages: number; files: number; file_bytes: number; contacts: number; sync_entries: number };
  scheduled?: { id: string; target: string; group: boolean; text: string; at: number }[];
  /** Chats whose older messages a windowed snapshot left out, and how many. */
  older?: { conversation: string; count: number }[];
}

export type DesktopSnapshot = SnapshotJson & { prefs: unknown };

export type ChatRefresh =
  | { revision: string; snapshot: DesktopSnapshot }
  | {
    revision: string;
    base: string;
    fields: Partial<Omit<DesktopSnapshot, 'conversations'>>;
    order?: string[];
    chats: Array<{
      id: string;
      unread?: number;
      last?: ConversationJson['last'];
      removed?: string[];
      messages?: Array<{ index: number; message: MessageJson }>;
    }>;
  };

/** Apply a Rust update to the exact baseline used to create it. Keep unchanged chats and messages by reference. */
export function applyChatRefresh(
  current: DesktopSnapshot | null,
  revision: string | null,
  update: ChatRefresh,
): DesktopSnapshot | null {
  if ('snapshot' in update) return update.snapshot;
  if (!current || revision !== update.base) return null;
  if (!update.order && update.chats.length === 0) return { ...current, ...update.fields };

  const chats = new Map(current.conversations.map((chat) => [chat.id, chat]));
  for (const change of update.chats) {
    const old = chats.get(change.id) ?? { id: change.id, messages: [], unread: 0, last: null };
    let messages = old.messages;
    if (change.messages || change.removed) {
      const positions = new Map(change.messages?.map(({ index, message }) => [index, message]));
      const replaced = new Set(change.messages?.map(({ message }) => message.id));
      const removed = new Set(change.removed);
      const unchanged = messages.filter(({ id }) => !replaced.has(id) && !removed.has(id));
      const survivors = unchanged.values();
      messages = [];
      const length = unchanged.length + positions.size;
      for (let index = 0; index < length; index++) {
        const message = positions.get(index) ?? survivors.next().value;
        if (!message) return null;
        messages.push(message);
      }
    }
    chats.set(change.id, {
      id: change.id,
      messages,
      last: change.last === undefined ? old.last : change.last,
      unread: change.unread ?? old.unread,
    });
  }
  const conversations: ConversationJson[] = [];
  for (const id of update.order ?? chats.keys()) {
    const chat = chats.get(id);
    if (!chat) return null;
    conversations.push(chat);
  }
  return { ...current, ...update.fields, conversations };
}

/* ---- what the page knows that the engine does not ---- */

export interface LinkFacts {
  attempts: number;
  sawPeerReply: boolean;
  localCandidates: { host: number; srflx: number; relay: number } | null;
  iceState: string | null;
}

export interface ShapeContext {
  ownName: string;
  signaling: SignalingStatus;
  signalingConfigured: boolean;
  hasTurn: boolean;
  storeForward: boolean;
  /** Which kind of link is carrying a connected friend (default: WebRTC). */
  via: (uid: string) => 'webrtc' | 'ble' | null;
  facts: (uid: string) => LinkFacts | undefined;
  /** 0..1 for files being sent or received, by message id. */
  progress: ReadonlyMap<string, number>;
  /** Files that have started to arrive but are not whole yet (shown with a progress bar). */
  incoming: ReadonlyMap<string, { conversation: string; sender: string; name: string; size: number; since: number }>;
  phase: ChatState['phase'];
  error: string | null;
  notice: string | null;
}

const DELIVERY: Record<DeliveryJson, DeliveryState> = {
  Queued: 'QUEUED',
  Sent: 'SENT',
  Delivered: 'DELIVERED',
  Read: 'READ',
  Failed: 'FAILED',
  Expired: 'EXPIRED',
  Cancelled: 'CANCELLED',
};

const short = (uid: string) => uid.slice(0, 6);

export function pathOf(kind: PathKindJson): ConnectionPath {
  switch (kind) {
    case 'DirectLan':
      return classifyPath('host', 'host');
    case 'DirectNat':
      return classifyPath('srflx', 'srflx');
    case 'Relayed':
      return classifyPath('relay', 'host');
    case 'Bluetooth':
      return BLUETOOTH_PATH;
    default:
      return classifyPath('unknown', 'unknown');
  }
}

export function connOf(link: LinkStateJson): ConnState {
  if (link === 'Offline') return 'offline';
  if (link === 'Connecting') return 'connecting';
  if (typeof link === 'object' && 'Connected' in link) return 'connected';
  if (typeof link === 'object' && 'Reconnecting' in link) return 'connecting';
  return 'offline';
}

export function shapeState(s: SnapshotJson, ctx: ShapeContext): ChatState {
  const me = s.own_uid ?? '';
  const people = new Map(s.channel_people.map((p) => [p.uid, p.name]));
  const contactBy = new Map(s.contacts.map((c) => [c.uid, c]));
  const muted = new Set(s.muted);

  const nameOf = (uid: string): string => {
    if (uid === me) return 'You';
    const c = contactBy.get(uid);
    if (c) return c.display_name;
    for (const g of s.groups) if (g.members.some((m) => m.uid === uid)) return people.get(uid) ?? `Friend ${short(uid)}`;
    return people.get(uid) ?? `Friend ${short(uid)}`;
  };
  // A person we only know from a channel: the name they chose plus a short id, so two "Alex" can be told apart.
  const channelLabel = (uid: string): string =>
    `${uid === me ? ctx.ownName || 'Anonymous' : (people.get(uid) ?? 'Anonymous')} #${uid.slice(0, 4)}`;

  const convBy = new Map(s.conversations.map((c) => [c.id, c]));
  const lastOf = (id: string): LastMessage | undefined => {
    const l = convBy.get(id)?.last;
    if (!l) return undefined;
    const isChannel = id.startsWith('chan:');
    if (isChannel && muted.has(l.sender)) return undefined;
    return {
      text: s.groups.some((group) => group.id === id) ? displayMentions(l.text).text : l.text,
      at: l.at,
      own: l.own,
      ...(isChannel ? { senderName: channelLabel(l.sender) } : id !== l.sender ? { senderName: nameOf(l.sender) } : {}),
    };
  };
  const unreadOf = (id: string) => convBy.get(id)?.unread ?? 0;

  const online = ctx.signaling === 'online';
  const statusFor = (c: ContactJson): string => {
    const conn = connOf(c.link);
    if (conn === 'connected') {
      const path = typeof c.link === 'object' && 'Connected' in c.link ? pathOf(c.link.Connected.path) : null;
      return path ? `Connected · ${path.label}` : 'Connected';
    }
    if (conn === 'connecting') return 'Connecting…';
    if (online) return `Waiting for ${c.display_name} to come online`;
    return ctx.signalingConfigured ? 'Not connected' : 'Not connected · no connection service is set up';
  };

  const contacts: ContactView[] = s.contacts.map((c) => {
    const conn = connOf(c.link);
    const facts = ctx.facts(c.uid);
    // Added from their card and not added back yet: nothing can connect until they accept, so say that.
    const waiting: Diagnosis | null =
      conn !== 'connected' && c.awaiting_acceptance === true
        ? {
            code: 'awaiting-acceptance',
            message: `Waiting for ${c.display_name} to add you back. They will see a request in PrivCord and need to tap Accept; once they do, you connect. If they have not seen it, ask them to open the app.`,
            actions: [],
          }
        : null;
    const diagnosis =
      waiting ??
      (conn !== 'connected' && facts
        ? diagnoseConnection(
            {
              signaling: ctx.signaling,
              attempts: facts.attempts,
              sawPeerReply: facts.sawPeerReply,
              localCandidates: facts.localCandidates,
              iceState: facts.iceState,
              hasTurn: ctx.hasTurn,
              storeForward: ctx.storeForward,
            },
            c.display_name,
          )
        : null);
    return {
      uid: c.uid,
      name: c.display_name,
      trust: c.verified ? 'verified' : 'introduced',
      checked: c.checked,
      introducedBy: c.introduced_by ?? undefined,
      introducedByName: c.introduced_by ? nameOf(c.introduced_by) : undefined,
      conn,
      path: typeof c.link === 'object' && 'Connected' in c.link ? pathOf(c.link.Connected.path) : null,
      via: conn === 'connected' ? (ctx.via(c.uid) ?? 'webrtc') : null,
      unread: unreadOf(c.uid),
      last: lastOf(c.uid),
      status: statusFor(c),
      ...(diagnosis ? { diagnosis } : {}),
      stage: connectionStage(
        {
          connected: conn === 'connected',
          connecting: conn === 'connecting',
          awaitingAcceptance: c.awaiting_acceptance === true,
          signaling: ctx.signaling,
          attempts: facts?.attempts ?? 0,
          sawPeerReply: facts?.sawPeerReply ?? false,
        },
        c.display_name,
      ),
      direct: c.can_message,
      chatRequested: c.chat_requested === true,
    };
  });

  const groups: GroupView[] = s.groups.map((g) => {
    const isMember = g.members.some((m) => m.uid === me);
    const members: MemberView[] = g.members.map((m) => {
      const c = contactBy.get(m.uid);
      return {
        uid: m.uid,
        name: nameOf(m.uid),
        role: m.admin ? 'admin' : 'member',
        isMe: m.uid === me,
        addedBy: '',
        addedByName: '',
        conn: m.uid === me ? 'connected' : c ? connOf(c.link) : 'offline',
        introducedHere: !!c?.introduced_by,
        canMessage: !!c?.can_message,
      };
    });
    return {
      groupId: g.id,
      name: g.name,
      status: isMember ? 'member' : 'removed',
      members,
      amAdmin: g.am_admin,
      full: g.full || g.members.length >= (g.max_members || MAX_GROUP_MEMBERS),
      maxMembers: g.max_members || MAX_GROUP_MEMBERS,
      connected: g.connected,
      unread: unreadOf(g.id),
      last: lastOf(g.id),
    };
  });

  const messages: Record<string, UiMessage[]> = {};
  for (const conv of s.conversations) {
    const isChannel = conv.id.startsWith('chan:');
    const isGroup = s.groups.some((group) => group.id === conv.id);
    const visible = isChannel ? conv.messages.filter((m) => !muted.has(m.sender)) : conv.messages;
    const unreadFrom = visible.length - conv.unread;
    messages[conv.id] = visible.map((m, index) => {
      const own = m.sender === me;
      const reactions: Record<string, string> = {};
      // The engine reports chips (emoji, count, mine); the screens only need them back as chips.
      for (const chip of m.reactions) {
        if (chip.mine) reactions[me] = chip.emoji;
        for (let i = 0; i < chip.count - (chip.mine ? 1 : 0); i += 1) reactions[`r:${chip.emoji}:${i}`] = chip.emoji;
      }
      const replied = m.reply_to ? conv.messages.find((r) => r.id === m.reply_to) : undefined;
      const mention = isGroup && !m.is_file ? displayMentions(m.text, me) : { text: m.text, mentionsMe: false };
      const stored: StoredMessage = {
        messageId: m.id,
        clientMessageId: m.id,
        senderId: m.sender,
        text: mention.text,
        clientCreatedAt: m.created_at,
        type: m.is_file ? 'file' : 'text',
        transport: 'p2p',
        deliveryState: DELIVERY[m.delivery],
        readAt: own || index < unreadFrom ? 1 : null,
        conversationId: conv.id,
        ...(m.reply_to ? { replyTo: { id: m.reply_to, author: replied?.sender ?? '', preview: isGroup ? displayMentions(replied?.text ?? '').text : replied?.text ?? '' } } : {}),
        ...(m.is_file ? { file: { name: m.text, mime: m.file_mime, size: m.file_size, sha256: '' } } : {}),
        ...(isChannel ? { senderName: channelLabel(m.sender) } : {}),
        ...(m.deleted ? { deleted: true } : {}),
        reactions,
      };
      const progress = ctx.progress.get(m.id);
      return {
        ...stored,
        own,
        senderName: stored.senderName ?? nameOf(m.sender),
        ...(mention.mentionsMe ? { mentionsMe: true } : {}),
        tick: DELIVERY[m.delivery],
        delivered: Math.max(0, m.total - m.pending),
        total: m.total,
        reactionChips: m.reactions.length ? m.reactions.map((c) => ({ ...c })) : summarizeReactions(reactions, me),
        ...(progress !== undefined ? { progress } : {}),
      };
    });
  }

  // Files still arriving: a bubble per file with its progress bar, replaced by the real message when it is whole.
  for (const [id, f] of ctx.incoming) {
    const have = messages[f.conversation] ?? [];
    if (have.some((m) => m.messageId === id)) continue;
    const sender = f.sender;
    (messages[f.conversation] ??= []).push({
      messageId: id,
      clientMessageId: id,
      senderId: sender,
      text: f.name,
      clientCreatedAt: f.since,
      type: 'file',
      transport: 'p2p',
      deliveryState: 'DELIVERED',
      readAt: null,
      conversationId: f.conversation,
      file: { name: f.name, mime: 'application/octet-stream', size: f.size, sha256: '' },
      own: false,
      senderName: sender ? nameOf(sender) : 'Incoming file',
      tick: 'DELIVERED',
      delivered: 0,
      total: 0,
      reactionChips: [],
      progress: ctx.progress.get(id) ?? 0,
    });
  }

  const requests: InviteRequest[] = s.requests.map((r) => ({
    uid: r.uid,
    name: r.name || `Friend ${short(r.uid)}`,
    safetyNumber: r.safety_number,
    inGroup: r.in_group === true,
  }));
  const channels: ChannelView[] = s.channels.map((name) => ({
    id: `chan:${name}`,
    name,
    unread: unreadOf(`chan:${name}`),
    last: lastOf(`chan:${name}`),
    conn: online ? 'connected' : 'connecting',
  }));

  return {
    channels,
    answer: s.answer
      ? {
          uid: s.answer.uid,
          name: nameOf(s.answer.uid),
          status: s.answer.status === 'Sent' ? 'sent' : 'failed',
          ...(s.answer.status === 'Failed' ? { error: 'Could not reach them.' } : {}),
        }
      : null,
    invite: s.invite ? { words: s.invite.words, expiresAt: s.invite.expires_at } : null,
    requests,
    devices: (s.devices ?? []).map((d) => ({
      id: d.id,
      name: d.name,
      addedAt: d.added_at,
      thisDevice: d.this_device,
      lastSeen: d.last_seen ?? undefined,
      syncConfirmed: d.sync_confirmed ?? undefined,
      mediaSyncEnabled: d.media_sync_enabled ?? undefined,
      mediaPendingFiles: d.media_pending_files ?? undefined,
      mediaPendingBytes: d.media_pending_bytes ?? undefined,
      mediaReportedAt: d.media_reported_at ?? undefined,
      stale: d.stale === true,
      removalAt: d.removal_at ?? undefined,
    })),
    holdsAccountKey: s.holds_account_key === true,
    syncLost: s.sync_lost ?? 0,
    usage: s.usage
      ? { messages: s.usage.messages, files: s.usage.files, fileBytes: s.usage.file_bytes, contacts: s.usage.contacts, syncEntries: s.usage.sync_entries }
      : undefined,
    scheduled: (s.scheduled ?? []).map((m) => ({ id: m.id, target: m.target, group: m.group, text: m.text, at: m.at })),
    legacyGroups: (s.legacy_groups ?? []).map((g) => ({
      oldId: g.old_id,
      name: g.name,
      members: g.members.map(nameOf),
      missing: g.missing,
    })),
    phase: ctx.phase,
    uid: me,
    contacts,
    groups,
    messages,
    earlier: Object.fromEntries((s.older ?? []).filter((o) => o.count > 0).map((o) => [o.conversation, o.count])),
    signaling: ctx.signaling,
    storageBackend: 'sqlite',
    queued: s.queued,
    error: ctx.error,
    notice: ctx.notice,
  };
}
