import { pollWhileVisible } from '../lib/visiblePolling';
import { TransfersInbox } from './TransfersInbox';
import { mentionChoices } from '../lib/mentions';
import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { PANIC_PRESSES, PANIC_WINDOW_MS } from '../lib/limits';
import type { ChatState, UiMessage } from '../lib/chatTypes';
import type { ChatEngineApi } from '../lib/engineApi';
import type { AppSettings } from '../lib/settings';
import { withPinsFirst } from '../lib/pins';
import { MUTE_FOREVER, NO_PREFS } from '../lib/chatTypes';
import { deliveryRows } from '../lib/deliveryDetails';
import { config } from '../config';
import { Modal } from './Modal';
import { LOCAL_ID } from '../lib/identity';
import { formatTime } from '../lib/format';
import { MAX_DIRECT_FILE_BYTES, MAX_FILE_BYTES, formatBytes } from '@duochat/protocol';
import { Avatar, BrandMark } from './Avatar';
import { Composer } from './Composer';
import { MessageList } from './MessageList';
import { FilterPills, type ChatFilter } from './FilterPills';
import { takeRecentNotified } from '../lib/notifications';
import type { SettingsSection } from './SettingsDialog';
import { ManualConnectDialog } from './ManualConnectDialog';
import { ClearChatDialog, NukeDialog } from './KillSwitchDialogs';
import { RecoveryDialog } from './RecoveryDialogs';
import { AddFriendDialog } from './AddFriendDialog';
import { CommandPalette, type PaletteItem } from './CommandPalette';
import { FIRST_FRIEND_KEY } from './FirstRun';
import { GroupDetailsDialog, NewGroupDialog } from './GroupDialogs';
import { PersonDialog } from './PersonDialog';
import { DetailsPanel } from './DetailsPanel';
import { RequestDialog } from './RequestDialog';
import { ChannelsDialog } from './ChannelsDialog';
import { useSecureScreen, useUnreadTitle } from '../hooks/useWindowEffects';
import { totalUnread, whatsNewPending } from '../lib/insightInputs';
import { SealedBadge, WhatsNewBanner } from './Insights';
import { DropSendDialog } from './DropSendDialog';
import { nearbyText, receiptLine } from '../lib/receipts';
import type { DeviceReceipt } from '../lib/engineApi';
import { AlertIcon, ArrowLeftIcon, BellOffIcon, DownloadIcon, HashIcon, InfoIcon, LoaderIcon, PinIcon, PlusIcon, RefreshIcon, SearchIcon, SettingsIcon, ShieldIcon, UserIcon, UsersIcon, XIcon } from './Icons';

const CHAT_NETWORKS = ['PrivCord', 'BitChat', 'Matrix'] as const;
type ChatNetwork = (typeof CHAT_NETWORKS)[number];

const SettingsDialog = lazy(() => import('./SettingsDialog').then(({ SettingsDialog }) => ({ default: SettingsDialog })));

interface Row {
  id: string;
  isGroup: boolean;
  name: string;
  preview: string;
  at: number;
  unread: number;
  online: boolean;
}

function Splash({ title, text, danger }: { title: string; text: string; danger?: boolean }) {
  return (
    <main className="loading-page">
      <div className="splash">
        <BrandMark size={72} />
        {danger ? null : <LoaderIcon size={20} className="spin" />}
        <h1>{title}</h1>
        <p className="muted">{text}</p>
        {danger ? (
          <button type="button" className="button secondary" onClick={() => window.location.reload()}>
            <RefreshIcon size={16} />
            Reload
          </button>
        ) : null}
      </div>
    </main>
  );
}

export function ChatLayout({
  state,
  engine,
  settings,
  updateSettings,
  fatal,
  locked = false,
}: {
  state: ChatState | null;
  engine: ChatEngineApi | null;
  settings: AppSettings;
  updateSettings: (patch: Partial<AppSettings>) => void;
  fatal: string | null;
  locked?: boolean;
}) {
  const [selected, setSelected] = useState<string | null>(null);
  const selectedNow = useRef(selected);
  selectedNow.current = selected;
  const [filter, setFilter] = useState<ChatFilter>('all');
  const [network, setNetwork] = useState<ChatNetwork>('PrivCord');
  const [menuOpen, setMenuOpen] = useState(false);
  const [bluetoothAvailable, setBluetoothAvailable] = useState(false);
  const [bluetoothSearch, setBluetoothSearch] = useState<{ uid: string; error: string | null } | null>(null);
  useEffect(() => {
    if (!menuOpen || !engine) return;
    let current = true;
    void engine.bluetoothAvailable().then(
      (available) => { if (current) setBluetoothAvailable(available); },
      () => { if (current) setBluetoothAvailable(false); },
    );
    return () => { current = false; };
  }, [engine, menuOpen]);
  const [dialog, setDialog] = useState<
    null | 'settings' | 'add' | 'group' | 'channels' | 'details' | 'manual' | 'nuke' | 'clear' | 'recovery' | 'notifications' | 'palette'
  >(null);
  const [settingsSection, setSettingsSection] = useState<SettingsSection>('profile');
  // Right after first-run setup: open "Add a friend" once, because an empty app is not useful.
  useEffect(() => {
    try {
      if (sessionStorage.getItem(FIRST_FRIEND_KEY)) {
        sessionStorage.removeItem(FIRST_FRIEND_KEY);
        setDialog('add');
      }
    } catch { /* storage unavailable: skip the prompt */ }
  }, []);
  const [panic, setPanic] = useState(false);
  const [manualUid, setManualUid] = useState('');
  const [verifyUid, setVerifyUid] = useState<string | null>(null);
  const [replying, setReplying] = useState<UiMessage | null>(null);
  const scrollPositions = useRef(new Map<string, number>());
  const [clearTarget, setClearTarget] = useState<string | null>(null);
  const [clearState, setClearState] = useState<'idle' | 'busy' | 'failed'>('idle');
  const [actionsFor, setActionsFor] = useState<string | null>(null);
  const [mentionsOnly, setMentionsOnly] = useState(false);
  const notificationPending = useRef(false);
  const [notificationSaving, setNotificationSaving] = useState(false);
  async function changeChatNotification(target: string, mode: 'on' | 'silent' | 'mentions' | number, isGroup: boolean) {
    if (!engine || notificationPending.current) return;
    notificationPending.current = true;
    setNotificationSaving(true);
    try {
      if (typeof mode === 'number') await engine.setMuteUntil?.(target, mode);
      else {
        if (isGroup && engine.chatTool) {
          await engine.chatTool('set_mentions_only', target, mode === 'mentions' ? 'true' : 'false');
          if (selectedNow.current === target) setMentionsOnly(mode === 'mentions');
        }
        await engine.setSilent?.(target, mode === 'silent');
        await engine.setMuteUntil?.(target, 0);
      }
    } catch {
      setError('Could not change chat notifications. Check the current settings and try again.');
    } finally {
      notificationPending.current = false;
      setNotificationSaving(false);
    }
  }
  // The details column of a chat (wide windows only; on narrow ones the info button opens the dialog). Remembered per device.
  const [panelOpen, setPanelOpen] = useState(() => {
    try { return localStorage.getItem('privcord:details') === '1'; } catch { return false; }
  });
  const [wide, setWide] = useState(() => window.matchMedia?.('(min-width: 1100px)').matches ?? false);
  useEffect(() => {
    const mq = window.matchMedia?.('(min-width: 1100px)');
    if (!mq) return;
    const on = () => setWide(mq.matches);
    mq.addEventListener('change', on);
    return () => mq.removeEventListener('change', on);
  }, []);
  const togglePanel = () => setPanelOpen((v) => {
    try { localStorage.setItem('privcord:details', v ? '0' : '1'); } catch { /* not remembered */ }
    return !v;
  });
  const [transfersOpen, setTransfersOpen] = useState(false);
  useEffect(() => {
    if (dialog !== 'notifications' || !selected || !engine?.chatTool) return;
    let active = true;
    setMentionsOnly(false);
    void engine.chatTool<boolean>('mentions_only', selected).then((value) => { if (active) setMentionsOnly(value); }, () => undefined);
    return () => { active = false; };
  }, [dialog, selected, engine]);
  const [detailsId, setDetailsId] = useState<string | null>(null);
  const detailsFor = selected && detailsId
    ? state?.messages[selected]?.find((message) => message.messageId === detailsId) ?? null
    : null;
  const detailsStatus = detailsFor?.deliveryState;
  const prefs = state?.prefs ?? NO_PREFS;
  const [showArchived, setShowArchived] = useState(false);
  /** Per-device receipts of the message in the details dialog (empty when the engine has none). */
  const [receipts, setReceipts] = useState<DeviceReceipt[]>([]);
  useEffect(() => {
    setReceipts([]);
    if (!detailsId || !detailsStatus || !engine?.messageReceipts) return;
    let live = true;
    void engine.messageReceipts(detailsId).then((r) => live && setReceipts(r), () => undefined);
    return () => {
      live = false;
    };
  }, [engine, detailsId, detailsStatus]);
  /** Nearby hops per chat, asked of the engine while a Bluetooth banner is on screen. */
  const [hops, setHops] = useState<Record<string, number>>({});
  const nearbyNow = !!selected && !!state?.contacts.some((c) => c.uid === selected && c.conn === 'connected' && (c.path?.kind === 'bluetooth' || c.via === 'ble'));
  useEffect(() => {
    if (!nearbyNow || locked || !engine?.meshHops) return;
    return pollWhileVisible(document, () => engine.meshHops!(), setHops, 5000);
  }, [engine, locked, nearbyNow]);
  /** Files dropped on the window while no chat is open: who should get them. */
  const [dropped, setDropped] = useState<File[]>([]);
  useEffect(() => {
    // Always claim a file drop, chat open or not: one the page leaves alone makes the webview open the file in place of
    // the app (Tauri's own drop handling is off). With a chat open only the composer sends it.
    const hasFiles = (e: DragEvent) => Array.from(e.dataTransfer?.types ?? []).includes('Files');
    const over = (e: DragEvent) => {
      if (hasFiles(e)) e.preventDefault();
    };
    const drop = (e: DragEvent) => {
      if (!hasFiles(e)) return;
      e.preventDefault();
      // Locked: the "send to…" dialog would open unseen under the lock screen and still take keys.
      if (selected || locked) return;
      const files = Array.from(e.dataTransfer?.files ?? []);
      if (files.length > 0) setDropped((previous) => previous.length > 0 ? previous : files);
    };
    window.addEventListener('dragover', over);
    window.addEventListener('drop', drop);
    return () => {
      window.removeEventListener('dragover', over);
      window.removeEventListener('drop', drop);
    };
  }, [selected, locked]);
  const [query, setQuery] = useState('');
  const [focusId, setFocusId] = useState<string | null>(null);
  const [legacyError, setError] = useState<string | null>(null);
  const [cancelError, setCancelError] = useState<{ chat: string | null; message: string } | null>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const newRef = useRef<HTMLDivElement>(null);
  const [newOpen, setNewOpen] = useState(false);
  const saveFile = useCallback((id: string, name: string) => engine?.saveFile?.(id, name) ?? Promise.resolve(false), [engine]);
  const loadFile = useCallback((id: string) => engine?.getFile(id) ?? Promise.resolve(null), [engine]);

  // Ctrl+K (Cmd+K on a Mac): jump to a chat or a setting.
  useEffect(() => {
    if (locked) return;
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        setDialog((d) => (d === null ? 'palette' : d === 'palette' ? null : d));
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [locked]);
  const paletteItems = useMemo<PaletteItem[]>(() => {
    const go = (section: SettingsSection) => () => { setSettingsSection(section); setDialog('settings'); };
    return [
      ...(state?.uid && state.phase === 'ready' ? [{ id: 'saved-messages', label: 'Saved messages', kind: 'Chat', run: () => setSelected(state.uid) }] : []),
      ...(state?.channels ?? []).map((c) => ({ id: `channel-${c.id}`, label: `# ${c.name}`, kind: 'Chat', run: () => setSelected(c.id) })),
      // Only people with a direct chat (as in the chat list): a group-only person has none to open.
      ...(state?.contacts ?? []).filter((c) => c.direct).map((c) => ({ id: `c-${c.uid}`, label: c.name, kind: 'Chat', run: () => { setNetwork('PrivCord'); setSelected(c.uid); } })),
      ...(state?.groups ?? []).map((g) => ({ id: `g-${g.groupId}`, label: g.name, kind: 'Group', run: () => { setNetwork('PrivCord'); setSelected(g.groupId); } })),
      { id: 'add', label: 'Add a friend', kind: 'Action', run: () => setDialog('add') },
      { id: 'group', label: 'New group', kind: 'Action', run: () => setDialog('group') },
      { id: 's-profile', label: 'Your name and profile', kind: 'Settings', run: go('profile') },
      { id: 's-security', label: 'Privacy', kind: 'Settings', run: go('security') },
      { id: 's-appearance', label: 'Appearance', kind: 'Settings', run: go('appearance') },
      { id: 's-notifications', label: 'Notifications', kind: 'Settings', run: go('notifications') },
      { id: 's-backup', label: 'Backup', kind: 'Settings', run: go('backup') },
      { id: 's-devices', label: 'Devices', kind: 'Settings', run: go('devices') },
    ];
  }, [state?.contacts, state?.groups, state?.channels, state?.uid, state?.phase]);

  // Panic wipe: three quick Ctrl+Shift+Backspace presses, when the user turned it on.
  useEffect(() => {
    if (!settings.panicWipe) return;
    const times: number[] = [];
    function onKey(e: KeyboardEvent) {
      if (!(e.ctrlKey && e.shiftKey && e.key === 'Backspace')) return;
      const now = Date.now();
      times.push(now);
      while (times.length && now - times[0]! > PANIC_WINDOW_MS) times.shift();
      if (times.length >= PANIC_PRESSES) {
        times.length = 0;
        setPanic(true);
        setDialog('nuke');
      }
    }
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [settings.panicWipe]);

  useEffect(() => {
    if (!engine) return;
    const update = () => engine.setVisible(!locked && document.visibilityState === 'visible' && document.hasFocus());
    update();
    window.addEventListener('focus', update);
    window.addEventListener('blur', update);
    document.addEventListener('visibilitychange', update);
    return () => {
      engine.setVisible(false);
      window.removeEventListener('focus', update);
      window.removeEventListener('blur', update);
      document.removeEventListener('visibilitychange', update);
    };
  }, [engine, locked]);

  // Coming back to the window right after a notification (a click on it) opens the chat it was about.
  useEffect(() => {
    const onFocus = () => {
      const id = takeRecentNotified();
      if (!id || !state) return;
      const exists =
        state.contacts.some((c) => c.uid === id) ||
        state.groups.some((g) => g.groupId === id) ||
        state.channels.some((c) => c.id === id);
      if (exists) {
        setNetwork('PrivCord');
        setSelected(id);
      }
    };
    window.addEventListener('focus', onFocus);
    return () => window.removeEventListener('focus', onFocus);
  }, [state]);

  useEffect(() => {
    engine?.openConversation(selected);
    setReplying(null);
  }, [engine, selected]);
  /** A send finished: drop the quote it went out with, but not one picked since (a big file can take minutes, and the
   * person may be replying in another chat by then). */
  const replyDone = (used: UiMessage | null) => setReplying((now) => (now === used ? null : now));

  useEffect(() => {
    if (!newOpen) return;
    const close = (event: MouseEvent) => {
      if (!newRef.current?.contains(event.target as Node)) setNewOpen(false);
    };
    const esc = (event: KeyboardEvent) => {
      if (event.key === 'Escape') setNewOpen(false);
    };
    document.addEventListener('mousedown', close);
    document.addEventListener('keydown', esc);
    return () => {
      document.removeEventListener('mousedown', close);
      document.removeEventListener('keydown', esc);
    };
  }, [newOpen]);

  useEffect(() => {
    if (!menuOpen) return;
    const close = (event: MouseEvent) => {
      if (!menuRef.current?.contains(event.target as Node)) setMenuOpen(false);
    };
    document.addEventListener('mousedown', close);
    return () => document.removeEventListener('mousedown', close);
  }, [menuOpen]);

  const rows = useMemo<Row[]>(() => {
    if (!state) return [];
    const lastSaved = state.messages[state.uid]?.at(-1);
    const list: Row[] = [
      ...(state.uid && state.phase === 'ready' ? [{
        id: state.uid, name: 'Saved messages', isGroup: false, online: false, unread: 0,
        preview: lastSaved?.text ?? 'Send to yourself',
        at: lastSaved?.clientCreatedAt ?? 0,
      }] : []),
      ...state.contacts.filter((c) => c.direct).map((c) => ({
        id: c.uid,
        isGroup: false,
        name: c.name,
        preview: c.last ? `${c.last.own ? 'You: ' : ''}${c.last.text}` : c.status,
        at: c.last?.at ?? 0,
        unread: c.unread,
        online: c.conn === 'connected',
      })),
      ...state.channels.map((c) => ({
        id: c.id,
        isGroup: true,
        name: `# ${c.name}`,
        preview: c.last ? `${c.last.own ? 'You' : (c.last.senderName ?? 'Someone')}: ${c.last.text}` : 'Public channel',
        at: c.last?.at ?? 0,
        unread: c.unread,
        online: c.conn === 'connected',
      })),
      ...state.groups.map((g) => ({
        id: g.groupId,
        isGroup: true,
        name: g.name,
        preview: g.last
          ? `${g.last.own ? 'You' : (g.last.senderName ?? 'Someone')}: ${g.last.text}`
          : g.status === 'member'
            ? `${g.members.length} members`
            : g.status === 'removed' ? 'You were removed' : 'You left',
        at: g.last?.at ?? 0,
        unread: g.unread,
        online: g.connected > 0,
      })),
    ];
    return withPinsFirst(list.sort((a, b) => b.at - a.at || a.name.localeCompare(b.name)), state?.prefs?.pins ?? []);
  }, [state]);

  const hits = useMemo(() => (engine && query.trim().length >= 2 ? engine.search(query) : []), [engine, query, state?.messages]);

  const [updated] = useState(() => whatsNewPending(config.appVersion));
  useUnreadTitle(state && settings.showUnreadCount ? totalUnread(state) : 0);
  useSecureScreen(state?.prefs?.secureScreen === true);

  if (fatal) return <Splash danger title="PrivCord could not start" text={fatal} />;
  if (!state || state.phase === 'starting') return <Splash title="PrivCord" text="Opening your chats…" />;
  if (state.phase === 'error') return <Splash danger title="PrivCord could not start" text={state.error ?? 'Unknown error.'} />;

  const person = state.contacts.find((c) => c.uid === selected) ?? null;
  const group = state.groups.find((g) => g.groupId === selected) ?? null;
  const channel = state.channels.find((c) => c.id === selected) ?? null;
  const isSelf = selected !== null && selected === state.uid;
  const current = person ?? group ?? (channel ? { name: `# ${channel.name}` } : isSelf ? { name: 'Saved messages' } : null);
  const verifyPerson = state.contacts.find((c) => c.uid === verifyUid) ?? null;
  const messages = (selected && state.messages[selected]) || [];
  const hasChats = rows.length > 0;
  const archiveRows = rows.filter((row) => prefs.archived.includes(row.id) === showArchived);
  const filteredRows = archiveRows.filter((row) =>
    filter === 'unread' ? row.unread > 0 : filter === 'groups' ? row.isGroup : filter === 'people' ? !row.isGroup : true);
  const readOnly = group !== null && group.status !== 'member';

  const headerStatus = isSelf ? 'Only you · available on your linked devices' : channel
    ? 'Public channel · anyone who knows the name can read this'
    : person
    ? (person.conn !== 'connected' && person.stage ? person.stage.label : person.status)
    : group
      ? group.status === 'member'
        ? `${group.members.length} members · ${group.connected} connected`
        : group.status === 'removed' ? 'You were removed' : 'You left'
      : '';

  function open(id: string) {
    setNetwork('PrivCord');
    setSelected(id);
    setMenuOpen(false);
  }

  return (
    <div className={`app-shell ${current && network === 'PrivCord' ? 'has-chat' : ''} ${network === 'PrivCord' && current && (person || group) && panelOpen ? 'with-details' : ''}`}>
      {transfersOpen && engine?.chatTool ? <TransfersInbox engine={engine} state={state} close={() => setTransfersOpen(false)} openChat={(id) => { setTransfersOpen(false); open(id); }} /> : null}
      <aside className="sidebar">
        <header className="sidebar-head">
          <BrandMark size={30} />
          <h1>PrivCord</h1>
          <button type="button" className="icon-button" aria-label="Settings" title="Settings" onClick={() => setDialog('settings')}>
            <SettingsIcon size={18} />
          </button>
        </header>
        <div className="chat-network-filters" role="group" aria-label="Chat networks">
          {CHAT_NETWORKS.map((item) => (
            <button
              key={item}
              type="button"
              className={`filter-pill ${network === item ? 'active' : ''}`}
              aria-pressed={network === item}
              onClick={() => {
                if (network === item) return;
                setNetwork(item);
                setSelected(null);
                setQuery('');
                setFilter('all');
                setShowArchived(false);
                setNewOpen(false);
              }}
            >
              {item}
            </button>
          ))}
        </div>
        {network === 'PrivCord' ? <>
        <div className="sidebar-actions menu-wrap" ref={newRef}>
          <button
            type="button"
            className="button primary"
            aria-haspopup="menu"
            aria-expanded={newOpen}
            onClick={() => setNewOpen((v) => !v)}
          >
            <PlusIcon size={16} />
            New chat
          </button>
          {newOpen ? (
            <div className="menu new-chat-menu" role="menu" aria-label="Start something">
              <button type="button" role="menuitem" onClick={() => { setNewOpen(false); setDialog('add'); }}>
                <UserIcon size={18} />
                <span><strong>Add a friend</strong><small>Swap six-word invites or scan a QR code</small></span>
              </button>
              <button
                type="button"
                role="menuitem"
                disabled={state.contacts.length === 0}
                onClick={() => { setNewOpen(false); setDialog('group'); }}
              >
                <UsersIcon size={18} />
                <span><strong>New group</strong><small>{state.contacts.length === 0 ? 'Add a friend first' : 'Up to 10 people, all connected directly'}</small></span>
              </button>
              <button type="button" role="menuitem" onClick={() => { setNewOpen(false); setDialog('channels'); }}>
                <HashIcon size={18} />
                <span><strong>Public channels</strong><small>Open rooms anyone with the name can read</small></span>
              </button>
              {engine?.chatTool ? (
                <button type="button" role="menuitem" onClick={() => { setNewOpen(false); setTransfersOpen(true); }}>
                  <DownloadIcon size={18} />
                  <span><strong>Transfers</strong><small>Files in progress and finished</small></span>
                </button>
              ) : null}
            </div>
          ) : null}
        </div>

        {(state.legacyGroups ?? []).map((g) => (
          <div key={g.oldId} className="legacy-group" role="group" aria-label={`Old group ${g.name}`}>
            <strong>{g.name}</strong>
            <p className="muted small">
              This group is from an older version and needs to be made again.
              {g.members.length > 0 ? ` It will include ${g.members.join(', ')}.` : ''}
              {g.missing > 0 ? ` ${g.missing} former member${g.missing === 1 ? ' is' : 's are'} no longer a friend.` : ''}
            </p>
            {legacyError ? <p className="small" role="alert">{legacyError}</p> : null}
            <div className="legacy-group-actions">
              <button
                type="button"
                className="button ink"
                onClick={() => {
                  engine?.recreateLegacyGroup?.(g.oldId).then(open, (e: unknown) => setError(String((e as Error)?.message ?? e)));
                }}
              >
                Make it again
              </button>
              <button
                type="button"
                className="button secondary"
                onClick={() => {
                  engine?.dismissLegacyGroup?.(g.oldId).catch((e: unknown) => setError(String((e as Error)?.message ?? e)));
                }}
              >
                Dismiss
              </button>
            </div>
          </div>
        ))}
        {hasChats ? (
          <div className="search-box">
            <SearchIcon size={16} className="search-icon" />
            <input
              type="search"
              aria-label="Search messages"
              placeholder="Search loaded messages"
              value={query}
              onChange={(event) => setQuery(event.target.value)}
            />
          </div>
        ) : null}
        {query.trim().length >= 2 ? (
          <div className="search-results" aria-label="Search results">
            {hits.length === 0 ? <p className="muted small" style={{ padding: 12 }}>Nothing matches “{query.trim()}” in loaded messages. Load earlier messages for more results.</p> : null}
            {hits.map((h) => (
              <button
                key={h.messageId}
                type="button"
                className="search-hit"
                onClick={() => {
                  setSelected(h.convId);
                  setFocusId(h.messageId);
                  setQuery('');
                }}
              >
                <strong>
                  {h.convName} · {h.senderName}
                </strong>
                <span className="muted small">{h.text}</span>
              </button>
            ))}
          </div>
        ) : hasChats ? (
          <>
          {updated ? <WhatsNewBanner engine={engine} /> : null}
          <FilterPills value={filter} onChange={setFilter} unread={rows.reduce((n, r) => n + (r.unread > 0 ? 1 : 0), 0)} />
          <nav className="chat-list" aria-label="Chats">
            {filteredRows.map((row) => (
              <button
                key={row.id}
                type="button"
                className={`chat-row ${row.id === selected ? 'active' : ''} ${row.unread > 0 ? 'unread' : ''}`}
                aria-current={row.id === selected ? 'true' : undefined}
                onClick={() => open(row.id)}
                onContextMenu={(e) => {
                  e.preventDefault();
                  setActionsFor(row.id);
                }}
              >
                <Avatar name={row.name} size={46} online={row.online} group={row.isGroup} />
                <span className="chat-row-main">
                  <span className="chat-row-top">
                    <strong>{row.name}</strong>
                    {prefs.pins.includes(row.id) ? <PinIcon size={13} className="chat-row-pin" aria-label="Pinned" /> : null}
                    {prefs.silentChats.includes(row.id) ? <BellOffIcon size={13} className="chat-row-pin" aria-label="Silent notifications" /> : null}
                    {row.at ? <span className="muted small chat-row-time">{formatTime(row.at)}</span> : null}
                  </span>
                  <span className="chat-row-bottom">
                    {row.unread > 0 && state.messages[row.id]?.filter(m => !m.own).slice(-row.unread).some(m => m.mentionsMe) ? <strong className="chat-cue" aria-label="Mention">@</strong> : null}
                    <DraftCue id={row.id} engine={engine} revision={state.draftRevision} />
                    <span className="muted small chat-row-preview">{row.preview}</span>
                    {row.unread > 0 ? <span className="unread-dot" aria-label={`${row.unread} unread`}>{row.unread}</span> : null}
                  </span>
                </span>
              </button>
            ))}
            {prefs.archived.length > 0 || showArchived ? (
              <button type="button" className="button ghost small archived-toggle" onClick={() => setShowArchived(!showArchived)}>
                {showArchived ? 'Back to chats' : `Archived (${prefs.archived.length})`}
              </button>
            ) : null}
            {filter !== 'all' && filteredRows.length === 0 ? (
              <p className="muted small chat-list-none">{filter === 'unread' ? 'You are all caught up.' : filter === 'people' ? 'No people yet.' : 'No groups yet.'}</p>
            ) : null}
          </nav>
          </>
        ) : (
          <div className="sidebar-empty">
            <p className="muted small">No chats yet.</p>
          </div>
        )}
        </> : (
          <div className="sidebar-empty">
            <p className="muted">{network === 'Matrix' ? 'Coming soon' : 'BitChat is available in the Android app.'}</p>
          </div>
        )}
      </aside>

      <main className="chat-panel">
        {network !== 'PrivCord' ? null : current ? (
          <>
            <header className="chat-header">
              <button type="button" className="icon-button back-button" aria-label="Back to chats" onClick={() => setSelected(null)}>
                <ArrowLeftIcon size={18} />
              </button>
              <div className="chat-header-identity">
                <Avatar name={current.name} size={40} group={!person} />
                <div>
                  <h2>
                    {current.name}
                    {!isSelf ? <SealedBadge engine={engine} kind={person ? 'direct' : group ? 'group' : 'channel'} /> : null}
                  </h2>
                  <p className="muted small" title={person?.path?.detail}>
                    <span
                      className={`status-dot ${(person ? person.conn === 'connected' : (group?.connected ?? 0) > 0) ? 'live' : ''}`}
                      aria-hidden="true"
                    />
                    {headerStatus}
                  </p>
                </div>
              </div>
              {!isSelf && (person || group) ? (
                <button
                  type="button"
                  className="icon-button"
                  aria-label="Details"
                  aria-pressed={wide ? panelOpen : undefined}
                  onClick={() => (wide ? togglePanel() : person ? setVerifyUid(person.uid) : setDialog('details'))}
                >
                  <InfoIcon size={18} />
                </button>
              ) : null}
              <div className="menu-wrap" ref={menuRef}>
                <button
                  type="button"
                  className="icon-button"
                  aria-label="More"
                  aria-haspopup="menu"
                  aria-expanded={menuOpen}
                  onClick={() => setMenuOpen((v) => !v)}
                >
                  <span aria-hidden="true">⋯</span>
                </button>
                {menuOpen ? (
                  <div className="menu" role="menu">
                    <button
                      type="button"
                      role="menuitem"
                      onClick={() => {
                        setMenuOpen(false);
                        engine?.togglePin?.(selected!);
                      }}
                    >
                      {prefs.pins.includes(selected!) ? 'Unpin from top' : 'Pin to top'}
                    </button>
                    <button
                      type="button"
                      role="menuitem"
                      onClick={() => {
                        setMenuOpen(false);
                        const target = selected!;
                        const archive = !prefs.archived.includes(target);
                        if (!engine?.setArchived) return;
                        void Promise.resolve(engine.setArchived(target, archive)).then(
                          () => { if (archive) setSelected(current => current === target ? null : current); },
                          () => setError('Could not change archive status. Try again.'),
                        );
                      }}
                    >
                      {prefs.archived.includes(selected!) ? 'Bring back to chats' : 'Archive chat'}
                    </button>
                    {!isSelf ? (
                      <>
                        <button type="button" role="menuitem" onClick={() => { setMenuOpen(false); setDialog('notifications'); }}>
                          Notifications
                        </button>
                        <button type="button" role="menuitem" onClick={() => {
                          setMenuOpen(false);
                          if (person) setVerifyUid(person.uid);
                          else if (channel) { engine?.leaveChannel(channel.id); setSelected(null); }
                          else setDialog('details');
                        }}>
                          {person ? 'Friend details' : channel ? 'Leave channel' : 'Group details'}
                        </button>
                      </>
                    ) : null}
                    {person && person.conn !== 'connected' && engine && bluetoothAvailable ? (
                      <button
                        type="button"
                        role="menuitem"
                        disabled={bluetoothSearch?.uid === person.uid && !bluetoothSearch.error}
                        onClick={() => {
                          setMenuOpen(false);
                          const uid = person.uid;
                          setBluetoothSearch({ uid, error: null });
                          void engine.connectBluetooth(uid).then(
                            () => setBluetoothSearch((search) => search?.uid === uid ? null : search),
                            (error: unknown) => setBluetoothSearch((search) => search?.uid === uid
                              ? { uid, error: error instanceof Error ? error.message : String(error) } : search),
                          );
                        }}
                      >
                        Connect via Bluetooth
                      </button>
                    ) : null}
                    {person ? (
                      <button
                        type="button"
                        role="menuitem"
                        onClick={() => {
                          setMenuOpen(false);
                          setManualUid(person.uid);
                          setDialog('manual');
                        }}
                      >
                        Connect without internet
                      </button>
                    ) : null}
                  </div>
                ) : null}
              </div>
            </header>

            {person && bluetoothSearch?.uid === person.uid ? (
              <div className={`banner ${bluetoothSearch.error ? 'error' : 'info'}`} role={bluetoothSearch.error ? 'alert' : 'status'}>
                <span>{bluetoothSearch.error ?? 'Looking nearby. Ask your friend to open this chat and tap Connect via Bluetooth on their phone.'}</span>
                {bluetoothSearch.error ? (
                  <button type="button" className="icon-button subtle" aria-label="Dismiss Bluetooth message" onClick={() => setBluetoothSearch(null)}>
                    <XIcon size={15} />
                  </button>
                ) : null}
              </div>
            ) : null}

            {person && person.conn === 'connected' && (person.path?.kind === 'bluetooth' || person.via === 'ble') ? (
              <div className="banner nearby" role="status">
                {nearbyText(person.name, hops[person.uid])}
              </div>
            ) : null}

            {cancelError && cancelError.chat === selected ? (
              <div className="banner error" role="alert">
                <AlertIcon size={16} />
                <span>{cancelError.message}</span>
                <button type="button" className="icon-button subtle" aria-label="Dismiss" onClick={() => setCancelError(null)}>
                  <XIcon size={15} />
                </button>
              </div>
            ) : null}
            {state.error ? (
              <div className="banner error" role="alert">
                <AlertIcon size={16} />
                <span>{state.error}</span>
                <button type="button" className="icon-button subtle" aria-label="Dismiss" onClick={() => engine?.clearNotice()}>
                  <XIcon size={15} />
                </button>
              </div>
            ) : null}
            {state.notice ? (
              <div className="banner info" role="status">
                <span>{state.notice}</span>
                <button type="button" className="icon-button subtle" aria-label="Dismiss" onClick={() => engine?.clearNotice()}>
                  <XIcon size={15} />
                </button>
              </div>
            ) : null}
            {person?.diagnosis ? (
              <div className="banner info" role="status" data-testid="diagnosis">
                <span>{person.diagnosis.message}</span>
                {person.diagnosis.actions.includes('enable-store-forward') ? (
                  <button type="button" className="btn small" onClick={() => void engine?.enableStoreForward()}>
                    Deliver via relays
                  </button>
                ) : null}
                {person.diagnosis.actions.some((a) => a === 'add-turn' || a === 'open-connection-settings') ? (
                  <button type="button" className="btn small" onClick={() => { setSettingsSection('connection'); setDialog('settings'); }}>
                    Connection settings
                  </button>
                ) : null}
              </div>
            ) : null}
            {channel ? (
              <div className="banner subtle" role="note">
                <span>Public channel: anyone who knows the name can read it. Your messages show your name and a short ID.</span>
              </div>
            ) : null}
            {state.storageBackend === 'browser' ? (
              <div className="banner subtle" role="note">
                <span>Development mode: chats are not encrypted on disk. Use the desktop app for the real thing.</span>
              </div>
            ) : null}

            <MessageList
              key={selected}
              scrollPositions={scrollPositions.current}
              convId={selected ?? ''}
              messages={messages}
              earlier={(selected && state.earlier?.[selected]) || 0}
              onLoadEarlier={engine?.loadEarlier && selected ? () => engine.loadEarlier!(selected) : undefined}
              isGroup={group !== null || channel !== null}
              canReply={channel === null}
              onMute={channel ? (uid) => engine?.muteSender(uid) : undefined}
              empty={
                isSelf ? 'Save a note or file to find it on your linked devices.' : channel ? 'Start the conversation by posting a message.' : group
                  ? 'Say hello to the group.'
                  : person?.conn === 'connected'
                    ? 'Send a message to start the conversation.'
                    : 'Messages you write now are sent as soon as they are online.'
              }
              onRetry={(id) => void engine?.retry(id)}
              onReact={(id, emoji) => engine?.react(id, emoji)}
              onDelete={(id, everyone) => engine?.deleteMessage(id, everyone)}
              onCancelQueued={engine?.chatTool && !isSelf && channel === null ? (id, file) => {
                setCancelError(null);
                void engine.chatTool?.<boolean>(file ? 'stop_file_send' : 'cancel_queued_send', id).then((cancelled) => {
                  if (!cancelled) setCancelError({ chat: selected, message: 'That send can no longer be cancelled.' });
                }, () => setCancelError({ chat: selected, message: 'Could not cancel the send. Try again.' }));
              } : undefined}
              showDelivery={!isSelf}
              onDetails={isSelf ? undefined : (message) => setDetailsId(message.messageId)}
              focusId={focusId}
              onFocused={() => setFocusId(null)}
              onReply={setReplying}
              loadFile={loadFile}
              saveFile={engine?.saveFile ? saveFile : undefined}
            />

            <Modal open={dialog === 'notifications'} onClose={() => setDialog(null)} title="Chat notifications">
              <p className="muted small" role="status">
                {(prefs.muteUntil[selected!] ?? 0) > Date.now() ? 'Muted' : (group && mentionsOnly) ? 'Mentions only' : prefs.silentChats.includes(selected!) ? 'Silent' : 'On'}
              </p>
              <div className="button-row">
                <button type="button" className="button secondary" disabled={notificationSaving} onClick={() => void changeChatNotification(selected!, 'on', !!group)}>On</button>
                <button type="button" className="button secondary" disabled={notificationSaving} onClick={() => void changeChatNotification(selected!, 'silent', !!group)}>Silent</button>
                {group && engine?.chatTool ? <button type="button" className="button secondary" disabled={notificationSaving} onClick={() => void changeChatNotification(selected!, 'mentions', true)}>Mentions only</button> : null}
                {muteChoices().map(({ label, until }) => (
                  <button key={label} type="button" className="button secondary" disabled={notificationSaving} onClick={() => void changeChatNotification(selected!, until, !!group)}>
                    {label}
                  </button>
                ))}
              </div>
            </Modal>

            <Modal open={detailsFor !== null} onClose={() => setDetailsId(null)} title="Delivery details">
              {detailsFor ? (
                <div className="delivery-details">
                  <p className="muted small">Created {new Date(detailsFor.clientCreatedAt).toLocaleString()}</p>
                  {detailsStatus === 'QUEUED' && person && person.conn !== 'connected' && state.signaling !== 'online' ? (
                    <p className="muted small">This chat has no direct connection and the connection service isn’t ready. PrivCord will retry.</p>
                  ) : null}
                  {detailsStatus === 'SENT' ? (
                    <p className="muted small">Sent means this device handed the message to a link or relay. Delivery confirmation is separate and may still be waiting.</p>
                  ) : null}
                  <ul className="host-list">
                    {deliveryRows(
                      detailsFor.recipients,
                      detailsFor.deliveryState,
                      (uid) => state.contacts.find((c) => c.uid === uid)?.name ?? group?.members.find((m) => m.uid === uid)?.name ?? 'Someone',
                    ).map((r) => (
                      <li key={r.uid}>
                        <strong>{r.name}</strong>
                        <span className="muted small">{r.status}</span>
                      </li>
                    ))}
                  </ul>
                  {receipts.length > 0 ? (
                    <>
                      <h3 className="small receipts-title">Devices</h3>
                      <ul className="host-list receipts-list">
                        {receipts.map((r) => (
                          <li key={r.deviceId}>
                            <span className="muted small">{receiptLine(r, formatTime)}</span>
                          </li>
                        ))}
                      </ul>
                    </>
                  ) : person ? <p className="muted small">No per-device acknowledgment is available for this message yet.</p> : null}
                  <p className="muted small">
                    {person?.path ? `Right now this chat is ${person.path.label.toLowerCase()}. ` : ''}
                    {person
                      ? 'Delivered or read means at least one of their devices acknowledged this message. It does not tell us whether the device they are using right now has it. The Devices list shows which known devices have it; waiting means that device has not acknowledged it yet.'
                      : 'Messages are end-to-end encrypted on every route. A person with several devices gets the message on each; the first one to receive it counts.'}
                  </p>
                </div>
              ) : null}
            </Modal>

            {readOnly ? (
              <div className="composer-note">{group!.status === 'removed' ? 'You were removed from this group.' : 'You left this group.'}</div>
            ) : (
              <>
              <Composer
                key={selected}
                draftConversation={selected!}
                draftTool={engine?.chatTool}
                draftRevision={state.draftRevision}
                disabled={state.phase !== 'ready'}
                placeholder={isSelf ? 'Send to yourself' : `Message ${current.name}`}
                isChannel={channel !== null}
                mentions={group ? mentionChoices(group.members.filter((member) => !member.isMe)) : undefined}
                quickTimes={engine?.quickTimes ? () => engine.quickTimes!() : undefined}
                onSchedule={engine?.scheduleMessage ? (text, at) => engine.scheduleMessage!(selected!, text, at) : undefined}
                scheduled={(state.scheduled ?? []).filter((m) => m.target === selected)}
                onCancelScheduled={(id) => void engine?.cancelScheduled?.(id)}
                reply={replying ? { name: replying.own ? 'yourself' : replying.senderName, preview: replying.text } : null}
                onCancelReply={() => setReplying(null)}
                onSend={async (text) => {
                  const used = replying;
                  const r = (await engine?.send(selected!, text, used?.messageId)) ?? { ok: false as const, error: 'Not ready.' };
                  if (r.ok) replyDone(used);
                  return r;
                }}
                onSendFile={async (file, progress) => {
                  const used = replying;
                  if (file.size > MAX_DIRECT_FILE_BYTES) return { ok: false as const, error: `Files can be at most ${formatBytes(MAX_DIRECT_FILE_BYTES)}.` };
                  if (file.size > MAX_FILE_BYTES && engine?.sendBigFile) {
                    const r = await engine.sendBigFile(selected!, file, used?.messageId, progress);
                    if (r.ok) replyDone(used);
                    return r;
                  }
                  if (file.size > MAX_FILE_BYTES) return { ok: false as const, error: `Files can be at most ${formatBytes(MAX_FILE_BYTES)}.` };
                  const bytes = new Uint8Array(await file.arrayBuffer());
                  if (progress?.signal?.aborted) return { ok: false as const, error: 'File sending cancelled.' };
                  const r = (await engine?.sendFile(selected!, { name: file.name, mime: file.type, bytes }, used?.messageId)) ?? { ok: false as const, error: 'Not ready.' };
                  if (r.ok) replyDone(used);
                  return r;
                }}
              />
              </>
            )}
          </>
        ) : (
          <div className="welcome">
            <div className="empty-emblem duo-link" aria-hidden="true">
              <svg viewBox="0 0 160 64" width="160" height="64" fill="none">
                <path className="duo-line" d="M44 32 H116" strokeWidth="2" strokeLinecap="round" />
                <circle className="duo-dot duo-dot-a" cx="36" cy="32" r="16" />
                <circle className="duo-dot duo-dot-b" cx="124" cy="32" r="16" />
                <circle className="duo-pulse" cx="44" cy="32" r="3.5" />
              </svg>
            </div>
            <h2>{hasChats ? 'Pick a chat' : 'Your first conversation'}</h2>
            {hasChats ? (
              <p className="muted">Choose someone from the list, or add a friend.</p>
            ) : (
              <>
                <p className="muted">Swap invite codes with a friend in person or by message. Your chats go device to device; no server keeps them.</p>
                <ol className="welcome-steps">
                  <li>Click <strong>Add a friend</strong> and swap invites.</li>
                  <li>Start chatting. Messages go straight to their device.</li>
                  <li>Make a <strong>group</strong>. Friends you add can add theirs, and everyone connects automatically.</li>
                </ol>
                <button type="button" className="button primary" onClick={() => setDialog('add')}>
                  Add a friend
                </button>
              </>
            )}
          </div>
        )}
      </main>
      {current && (person || group) && !isSelf && panelOpen ? (
        <DetailsPanel
          engine={engine}
          person={person ?? null}
          group={group ?? null}
          contacts={state.contacts}
          onClose={togglePanel}
          onManual={(uid) => { setManualUid(uid); setDialog('manual'); }}
          onRemoved={() => setSelected(null)}
          onGroupDetails={() => setDialog('details')}
        />
      ) : null}

      {dropped.length > 0 ? (
        <DropSendDialog files={dropped} state={state} engine={engine} onClose={() => setDropped([])} onSent={(id) => { setDropped([]); open(id); }} />
      ) : null}
      <RequestDialog requests={state.requests} engine={engine} onAdded={open} />
      <ChannelsDialog
        open={dialog === 'channels'}
        onClose={() => setDialog(null)}
        engine={engine}
        channels={state.channels}
        onJoined={open}
      />
      <AddFriendDialog open={dialog === 'add'} onClose={() => setDialog(null)} engine={engine} answer={state.answer} progress={state.prefs?.inviteProgress} onAdded={open} />
      <NewGroupDialog open={dialog === 'group'} onClose={() => setDialog(null)} engine={engine} state={state} onCreated={open} />
      <GroupDetailsDialog
        open={dialog === 'details' && group !== null}
        onClose={() => setDialog(null)}
        engine={engine}
        state={state}
        group={group}
        onVerify={(uid) => {
          setDialog(null);
          setVerifyUid(uid);
        }}
        onMessage={(uid) => {
          setDialog(null);
          open(uid);
        }}
      />
      <PersonDialog
        open={verifyPerson !== null}
        onClose={() => setVerifyUid(null)}
        engine={engine}
        person={verifyPerson}
        onManual={(uid) => {
          setManualUid(uid);
          setDialog('manual');
        }}
        onRemoved={() => setSelected(null)}
      />
      {clearTarget && engine?.clearConversation && (
        <Modal open title="Clear chat history?" onClose={() => { if (clearState !== 'busy') setClearTarget(null); }}>
          <p>This removes messages from {rows.find(row => row.id === clearTarget)?.name ?? 'this chat'} on this device. You stay connected. This cannot be undone.</p>
          {clearState === 'failed' && <p role="alert">Some messages may remain. Try again.</p>}
          <div className="chat-actions">
            <button className="button secondary" disabled={clearState === 'busy'} onClick={() => setClearTarget(null)}>Cancel</button>
            <button className="button danger" disabled={clearState === 'busy'} onClick={async () => {
              if (!engine.clearConversation) return;
              setClearState('busy');
              try {
                await engine.clearConversation(clearTarget);
                setClearTarget(null);
                setClearState('idle');
              } catch { setClearState('failed'); }
            }}>{clearState === 'busy' ? 'Clearing…' : 'Clear history'}</button>
          </div>
        </Modal>
      )}
      {actionsFor && (
        <Modal open onClose={() => setActionsFor(null)} title={rows.find(row => row.id === actionsFor)?.name ?? 'Chat actions'}>
          <div className="chat-actions">
            <button className="button secondary" onClick={() => { engine?.togglePin?.(actionsFor); setActionsFor(null); }}>{prefs.pins.includes(actionsFor) ? 'Unpin' : 'Pin'}</button>
            {actionsFor !== state.uid && <button className="button secondary" onClick={() => {
              void changeChatNotification(actionsFor, (prefs.muteUntil[actionsFor] ?? 0) > Date.now() ? 0 : MUTE_FOREVER, false);
              setActionsFor(null);
            }}>{(prefs.muteUntil[actionsFor] ?? 0) > Date.now() ? 'Unmute' : 'Mute'}</button>}
            <button className="button secondary" disabled={!engine?.markOpenConversation || !rows.find(row => row.id === actionsFor)?.unread}
              onClick={() => { engine?.markOpenConversation?.(actionsFor); setActionsFor(null); }}>Mark as read</button>
            <button className="button secondary" onClick={() => {
              if (!engine?.setArchived) return;
              const target = actionsFor;
              void Promise.resolve(engine.setArchived(target, !showArchived)).then(
                () => setActionsFor(current => current === target ? null : current),
                () => setError('Could not change archive status. Try again.'),
              );
            }}>{showArchived ? 'Unarchive' : 'Archive'}</button>
            {engine?.clearConversation && <button className="button secondary" onClick={() => {
              setClearState('idle');
              setClearTarget(actionsFor);
              setActionsFor(null);
            }}>Clear chat history</button>}
          </div>
        </Modal>
      )}
      <CommandPalette open={dialog === 'palette'} onClose={() => setDialog(null)} items={paletteItems} />
      <ManualConnectDialog open={dialog === 'manual'} onClose={() => setDialog(null)} engine={engine} state={state} uid={manualUid} />
      {dialog === 'settings' ? (
        <Suspense fallback={
          <Modal open onClose={() => setDialog(null)} title="Settings" wide className="tall">
            <p className="muted" role="status">Loading settings…</p>
          </Modal>
        }>
          <SettingsDialog
            open
            onClose={() => setDialog(null)}
            initialSection={settingsSection}
            engine={engine}
            state={state}
            settings={settings}
            updateSettings={updateSettings}
            onOpenNuke={() => setDialog('nuke')}
            onOpenClearChats={() => setDialog('clear')}
            onOpenRecovery={() => setDialog('recovery')}
          />
        </Suspense>
      ) : null}
      <NukeDialog
        autoRun={panic}
        open={dialog === 'nuke'}
        // A panic wipe that stopped part way must not make the next, manual open of this dialog erase at once.
        onClose={() => { setDialog(null); setPanic(false); }}
        engine={engine}
        uid={LOCAL_ID}
        peerUid=""
        onFinished={async () => {
          window.location.reload();
        }}
      />
      <ClearChatDialog open={dialog === 'clear'} onClose={() => setDialog(null)} engine={engine} uid={LOCAL_ID} peerUid="" />
      <RecoveryDialog open={dialog === 'recovery'} onClose={() => setDialog(null)} mode="restore" engineUid={state?.uid} onIdentityReady={() => window.location.reload()} />
    </div>
  );
}

/** "Mute for": an hour, eight hours, until tomorrow morning, or until switched back on. */
function muteChoices(now = Date.now()): { label: string; until: number }[] {
  const tomorrow = new Date(now);
  tomorrow.setDate(tomorrow.getDate() + 1);
  tomorrow.setHours(8, 0, 0, 0);
  return [
    { label: 'Mute for 1 hour', until: now + 3_600_000 },
    { label: 'Mute for 8 hours', until: now + 8 * 3_600_000 },
    { label: 'Mute until tomorrow', until: tomorrow.getTime() },
    { label: 'Mute until I turn it on', until: MUTE_FOREVER },
  ];
}

function DraftCue({ id, engine, revision }: { id: string; engine: ChatEngineApi | null; revision?: number }) {
  const [present, setPresent] = useState(false);
  useEffect(() => {
    let active = true;
    void engine?.chatTool?.<string>('draft', id).then(text => {
      if (active) setPresent(typeof text === 'string' && !!text.trim());
    }, () => { if (active) setPresent(false); });
    return () => { active = false; };
  }, [id, engine, revision]);
  return present ? <strong className="chat-cue">Draft</strong> : null;
}
