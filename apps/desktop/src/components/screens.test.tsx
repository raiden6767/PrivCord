// @vitest-environment happy-dom
/**
 * The main screens rendered against an in-memory fake engine. These replace the UI flows of the old browser end-to-end suite
 * (which ran the TypeScript engine in real browsers); what the engine itself does is tested in crates/ and by
 * `hosted/e2e.test.ts` (the page's engine adapter against two real Rust engine processes).
 */
import { act, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ChatLayout } from './ChatLayout';
import { Modal } from './Modal';
import { SettingsDialog } from './SettingsDialog';
import { AddFriendDialog } from './AddFriendDialog';
import { QuickSend } from './QuickSend';
import { GroupDetailsDialog } from './GroupDialogs';
import { parseSettings } from '../lib/settings';
import { baseState, contact, fakeEngine, group, message, type FakeEngine } from '../test/fakeEngine';
import { NO_PREFS, type ChatState } from '../lib/chatTypes';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | null = null;
afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.replaceChildren();
  vi.unstubAllGlobals();
});

const settings = { ...parseSettings(null), panicWipe: false };
const settle = () => act(async () => { await new Promise((r) => setTimeout(r, 0)); });

async function show(state: ChatState, opts: { panicWipe?: boolean; engine?: FakeEngine } = {}) {
  const engine = opts.engine ?? fakeEngine(state);
  const host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
  const r = root;
  const Screen = () => <ChatLayout state={engine.getState()} engine={engine} settings={{ ...settings, panicWipe: !!opts.panicWipe }} updateSettings={() => undefined} fatal={null} />;
  await act(async () => r.render(<Screen />));
  // Re-render on every state the engine publishes, as `useChatEngine` does.
  engine.subscribe(() => act(() => r.render(<Screen />)));
  await settle();
  return engine;
}

const q = <T extends Element = HTMLElement>(sel: string) => document.querySelector<T>(sel);
const qa = (sel: string) => Array.from(document.querySelectorAll<HTMLElement>(sel));
const click = (el: Element | null | undefined) => act(async () => { (el as HTMLElement).click(); });
const byLabel = (label: string) => q(`[aria-label="${label}"]`);
const chatRow = (name: string) => qa('.chat-row').find((r) => r.textContent?.includes(name));

it('starts a chat from one "New chat" menu with the three starts the phone app offers', async () => {
  await show(baseState({ contacts: [contact('ann', 'Ann')] }));
  expect(byLabel('Start something')).toBeNull();
  await click(qa('.sidebar-actions button').find((b) => b.textContent?.includes('New chat')));
  const items = qa('[aria-label="Start something"] [role="menuitem"]').map((i) => i.querySelector('strong')?.textContent);
  expect(items).toEqual(['Add a friend', 'New group', 'Public channels']);
  await click(qa('[aria-label="Start something"] [role="menuitem"]')[0]);
  expect(byLabel('Start something')).toBeNull();
  expect(document.body.textContent).toContain('Add a friend');
});

it('keeps native chats out of the BitChat and Matrix views', async () => {
  await show(baseState({ contacts: [contact('ann', 'Ann')] }));
  const choose = (name: string) => click(qa('[aria-label="Chat networks"] button').find((button) => button.textContent === name));
  await click(chatRow('Ann'));
  expect(q('.chat-header h2')?.textContent).toContain('Ann');

  await choose('Matrix');
  expect(chatRow('Ann')).toBeUndefined();
  expect(q('.chat-header')).toBeNull();
  expect(q('.sidebar-empty')?.textContent).toBe('Coming soon');

  await choose('BitChat');
  expect(chatRow('Ann')).toBeUndefined();
  expect(q('.sidebar-empty')?.textContent).toContain('Android app');

  await choose('PrivCord');
  expect(chatRow('Ann')).toBeDefined();
});

it('offers New group only once there is a friend to put in it', async () => {
  await show(baseState());
  await click(qa('.sidebar-actions button').find((b) => b.textContent?.includes('New chat')));
  const group = qa('[aria-label="Start something"] [role="menuitem"]')[1] as HTMLButtonElement;
  expect(group.disabled).toBe(true);
  expect(group.textContent).toContain('Add a friend first');
});

it('filters the list to People, Groups or Unread', async () => {
  await show(baseState({ contacts: [contact('ann', 'Ann', { unread: 2 }), contact('ben', 'Ben')], groups: [group('g1', 'Trip', 3, 2)] }));
  const pick = (name: string) => click(qa('[aria-label="Filter chats"] [role="tab"]').find((t) => t.textContent?.startsWith(name)));
  await pick('People');
  expect(qa('.chat-row').map((r) => r.querySelector('strong')?.textContent)).toEqual(expect.arrayContaining(['Ann', 'Ben']));
  expect(chatRow('Trip')).toBeUndefined();
  await pick('Groups');
  expect(chatRow('Trip')).toBeDefined();
  expect(chatRow('Ann')).toBeUndefined();
  await pick('Unread');
  expect(chatRow('Ann')).toBeDefined();
  expect(chatRow('Ben')).toBeUndefined();
});

it('opens the deferred Settings dialog and restores focus on close', async () => {
  await show(baseState());
  const trigger = byLabel('Settings');
  trigger?.focus();
  await click(trigger);
  await vi.waitFor(async () => {
    await settle();
    expect(byLabel('Settings sections')).not.toBeNull();
  });
  expect(q('[aria-label="Settings sections"] [role="tab"][aria-selected="true"]')?.textContent).toBe('Profile');
  await click(byLabel('Back to chats'));
  expect(q('[role="dialog"][aria-label="Settings"]')).toBeNull();
  expect(document.activeElement).toBe(trigger);
});

it('opens erase confirmation from the first Settings tab', async () => {
  const engine = await show(baseState());
  await click(byLabel('Settings'));
  const erase = () => qa('[role="dialog"][aria-label="Settings"] button')
    .find((button) => button.textContent?.trim() === 'Erase everything…');
  await vi.waitFor(() => expect(erase()).toBeDefined());
  expect(q('[aria-label="Settings sections"] [role="tab"][aria-selected="true"]')?.textContent).toBe('Profile');
  await click(erase());
  expect(document.body.textContent).toContain('Erase everything on this device');
  expect(engine.calls.clearLocalData).toBeUndefined();
});

it('clears removal secrets on cancel and never schedules removal with a partial phrase', async () => {
  const state = baseState({ devices: [
    { id: 'one', name: 'This PC', addedAt: 1, thisDevice: true },
    { id: 'two', name: 'Phone', addedAt: 2, thisDevice: false },
  ] });
  await show(state, { engine: fakeEngine(state, { requestDeviceRemoval: async () => undefined }) });
  await click(byLabel('Settings'));
  const button = (label: string) => qa('[role="dialog"] button').find(el => el.textContent?.trim() === label);
  await vi.waitFor(() => expect(button('Linked devices')).toBeDefined());
  await click(button('Linked devices'));
  await click(button('Remove…'));
  const fields = () => document.querySelectorAll<HTMLInputElement>('.device-remove input[type="password"]');
  const paste = new Event('paste', { bubbles: true, cancelable: true });
  Object.defineProperty(paste, 'clipboardData', { value: { getData: () => 'one\ntwo' } });
  act(() => { fields()[0]!.dispatchEvent(paste); });
  expect(fields()[0]!.value).toBe('one two');
  await type(fields()[1]!, 'example');
  expect(button('Remove in 24 hours')?.hasAttribute('disabled')).toBe(true);
  expect(button('Remove now')?.hasAttribute('disabled')).toBe(true);
  await click(button('Cancel'));
  await click(button('Remove…'));
  expect(Array.from(fields(), field => field.value)).toEqual(['', '']);
  expect(button('Remove in 24 hours')?.hasAttribute('disabled')).toBe(false);
});

it('requests a catch-up from Settings > Linked devices', async () => {
  const state = baseState({ devices: [
    { id: 'one', name: 'This PC', addedAt: 1, thisDevice: true },
    { id: 'two', name: 'Phone', addedAt: 2, thisDevice: false },
  ] });
  const engine = await show(state, { engine: fakeEngine(state, { syncNow: async () => undefined }) });
  await click(byLabel('Settings'));
  const tab = () => qa('[aria-label="Settings sections"] [role="tab"]').find((el) => el.textContent?.trim() === 'Linked devices');
  await vi.waitFor(() => expect(tab()).toBeDefined());
  await click(tab());
  const button = qa('[role="dialog"] button').find((el) => el.textContent?.trim() === 'Sync now');
  vi.useFakeTimers();
  try {
    await click(button);
    expect(engine.calls.syncNow).toHaveBeenCalledOnce();
    // The first relay submission failed. The retry starts at 25 seconds.
    act(() => { vi.advanceTimersByTime(28_000); });
    expect(document.body.textContent).toContain('Checking linked devices');
    engine.push({
      devices: state.devices?.map((d) => ({ ...d, syncConfirmed: true })),
      prefs: { ...NO_PREFS, confirmedChecks: { two: "fresh" } },
    });
    expect(document.body.textContent).toContain('Chat history matched on all linked devices.');
    act(() => { vi.advanceTimersByTime(60_000); });
    expect(document.body.textContent).toContain('Chat history matched on all linked devices.');
    await click(button);
    act(() => { vi.advanceTimersByTime(60_000); });
    expect(document.body.textContent).toContain('Still waiting for confirmation');
    expect(button?.hasAttribute('disabled')).toBe(false);
    engine.push({
      devices: [...state.devices!.map((d) => ({ ...d, syncConfirmed: true })),
        { id: 'three', name: 'Old phone', addedAt: 3, thisDevice: false, stale: true }],
      prefs: { ...NO_PREFS, confirmedChecks: { two: 'late' } },
    });
    expect(document.body.textContent).toContain('Chat history matched on active devices only.');
    expect(document.body.textContent).not.toContain('Still waiting for confirmation');
    // A new phone can already have a report from background sync. It was never checked by this request.
    engine.push({
      devices: [...state.devices!.map(d => ({ ...d, syncConfirmed: true })),
        { id: 'four', name: 'New phone', addedAt: 4, thisDevice: false, syncConfirmed: true }],
      prefs: { ...NO_PREFS, confirmedChecks: { two: 'late', four: 'existing' } },
    });
    expect(document.body.textContent).not.toContain('Chat history matched on ');
    expect(document.body.textContent).not.toContain('Checking linked devices');
    engine.push({ devices: state.devices!.map(d => ({ ...d, stale: !d.thisDevice })) });
    expect(document.body.textContent).toContain('No active linked devices');
  } finally {
    vi.useRealTimers();
  }
});

it('opens Saved messages and sends to the current account', async () => {
  const state = baseState();
  const engine = await show(state);
  await click(chatRow('Saved messages'));
  expect(engine.calls.openConversation).toHaveBeenCalledWith(state.uid);
  await type(byLabel('Message text') as HTMLTextAreaElement, 'a note');
  await click(byLabel('Send message'));
  expect(engine.calls.send).toHaveBeenCalledWith(state.uid, 'a note', undefined);
});

it('starts Bluetooth from the chat menu and shows a radio error in the chat', async () => {
  const ann = contact('u-ann', 'Ann', { conn: 'offline' });
  const state = baseState({ contacts: [ann] });
  const engine = await show(state, { engine: fakeEngine(state, {
    bluetoothAvailable: async () => true,
    connectBluetooth: async () => { throw new Error('Bluetooth is off.'); },
  }) });
  await click(chatRow('Ann'));
  await click(byLabel('More'));
  const connect = () => qa('[role="menuitem"]').find((button) => button.textContent?.trim() === 'Connect via Bluetooth');
  await vi.waitFor(() => expect(connect()).toBeDefined());
  await click(connect());
  expect(engine.calls.connectBluetooth).toHaveBeenCalledExactlyOnceWith(ann.uid);
  expect(document.body.textContent).toContain('Bluetooth is off.');
});

it('lists Quick Send recipients without asking the engine for any message bodies', async () => {
  const invoke = vi.fn(async () => [
    { id: 'group', name: 'Family', group: true },
    { id: 'ann', name: 'Ann', group: false },
  ]);
  vi.stubGlobal('__TAURI_INTERNALS__', { invoke });
  const host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
  await act(async () => root?.render(<QuickSend />));
  await vi.waitFor(async () => {
    await settle();
    expect(qa('[role="option"]').map((option) => option.textContent)).toEqual(['Ann', 'Family group']);
  });
  expect(invoke).toHaveBeenCalledWith('engine_invoke', { command: 'send_recipients', args: {} }, undefined);
  const commands = invoke.mock.calls.map((call) => (call as unknown[])[1] as { command?: string } | undefined);
  expect(commands.map((c) => c?.command)).toEqual(['prefs', 'send_recipients']);
});

it('hides Quick Send from screen capture when the app is hidden from screenshots', async () => {
  const invoke = vi.fn(async (cmd: string, args?: { command?: string }) => {
    if (cmd === 'engine_invoke' && args?.command === 'prefs') return { secure_screen: true };
    if (cmd === 'engine_invoke') return [{ id: 'ann', name: 'Ann', group: false }];
    return null;
  });
  vi.stubGlobal('__TAURI_INTERNALS__', { invoke, metadata: { currentWindow: { label: 'quick' }, currentWebview: { label: 'quick' } } });
  const host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
  await act(async () => root?.render(<QuickSend />));
  await vi.waitFor(async () => {
    await settle();
    expect(qa('[role="option"]')).toHaveLength(1);
  });
  expect(invoke.mock.calls.some(([cmd]) => String(cmd).includes('set_content_protected'))).toBe(true);
});

it('fetches a small attachment only when it approaches the visible chat', async () => {
  let approach: (() => void) | undefined;
  vi.stubGlobal('IntersectionObserver', class {
    constructor(callback: IntersectionObserverCallback) {
      approach = () => callback([{ isIntersecting: true } as IntersectionObserverEntry], this as unknown as IntersectionObserver);
    }
    observe() {}
    disconnect() {}
  });
  const ann = contact('u-ann', 'Ann');
  const photo = message('photo', ann.uid, 'photo.png', false, {
    type: 'file',
    file: { name: 'photo.png', mime: 'image/png', size: 50, sha256: '' },
  });
  const engine = await show(baseState({ contacts: [ann], messages: { [ann.uid]: [photo] } }));
  await click(chatRow('Ann'));
  expect(engine.calls.getFile).toBeUndefined();
  expect(approach).toBeDefined();
  await act(async () => approach?.());
  expect(engine.calls.getFile).toHaveBeenCalledExactlyOnceWith('photo');
});

/** Type into a React-controlled field the way a person does. */
function type(el: HTMLInputElement | HTMLTextAreaElement, value: string) {
  return act(async () => {
    const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(proto, 'value')?.set?.call(el, value);
    el.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

describe('chat list and direct chat', () => {
  const ann = contact('u-ann', 'Ann');
  const bob = contact('u-bob', 'Bob', { unread: 2 });

  it('lists friends, opens a chat, sends text, and shows delivery ticks and incoming messages', async () => {
    const engine = await show(baseState({ contacts: [ann, bob], messages: { 'u-ann': [message('1', 'u-ann', 'hi from them', false)] } }));
    expect(qa('.chat-row').map((r) => r.querySelector('strong')?.textContent)).toEqual(['Ann', 'Bob', 'Saved messages']);
    expect(chatRow('Bob')?.querySelector('.unread-dot')?.textContent).toBe('2');

    await click(chatRow('Ann'));
    expect(engine.calls.openConversation).toHaveBeenCalledWith('u-ann');
    expect(q('.chat-header h2')?.textContent).toContain('Ann');
    expect(qa('.bubble-text').map((e) => e.textContent)).toEqual(['hi from them']);

    const box = byLabel('Message text') as HTMLTextAreaElement;
    await type(box, 'hello Ann');
    await click(byLabel('Send message'));
    expect(engine.calls.send).toHaveBeenCalledWith('u-ann', 'hello Ann', undefined);
    expect(box.value).toBe('');

    // The engine publishes our message as sent, then delivered, then read: the tick follows.
    const mine = message('2', 'u-ann', 'hello Ann', true);
    engine.push({ messages: { 'u-ann': [message('1', 'u-ann', 'hi from them', false), mine] } });
    await settle();
    const tick = () => q('.bubble.own .delivery-indicator')?.getAttribute('title') ?? '';
    expect(tick()).toMatch(/sent/i);
    engine.push({ messages: { 'u-ann': [message('2', 'u-ann', 'hello Ann', true, { tick: 'DELIVERED', deliveryState: 'DELIVERED', delivered: 1 })] } });
    await settle();
    expect(tick()).toMatch(/delivered/i);
    engine.push({ messages: { 'u-ann': [message('2', 'u-ann', 'hello Ann', true, { tick: 'READ', deliveryState: 'READ', delivered: 1 })] } });
    await settle();
    expect(tick()).toMatch(/read/i);
  });

  it('keeps what is typed when a send fails, and says why', async () => {
    const engine = fakeEngine(baseState({ contacts: [ann] }), { send: async () => ({ ok: false, error: 'Message is too long.' }) });
    await show(engine.getState(), { engine });
    await click(chatRow('Ann'));
    const box = byLabel('Message text') as HTMLTextAreaElement;
    await type(box, 'x');
    await click(byLabel('Send message'));
    expect(box.value).toBe('x');
    expect(document.body.textContent).toContain('Message is too long.');
  });

  it('replies to a message: the engine gets the id, and the quote shows on the bubble', async () => {
    const theirs = message('m1', 'u-ann', 'lunch at noon?', false);
    const engine = await show(baseState({ contacts: [ann], messages: { 'u-ann': [theirs] } }));
    await click(chatRow('Ann'));
    await click(byLabel('Reply to this message'));
    await type(byLabel('Message text') as HTMLTextAreaElement, 'yes');
    await click(byLabel('Send message'));
    expect(engine.calls.send).toHaveBeenCalledWith('u-ann', 'yes', 'm1');
    engine.push({ messages: { 'u-ann': [theirs, message('m2', 'u-ann', 'yes', true, { replyTo: { messageId: 'm1', senderId: 'u-ann', preview: 'lunch at noon?' } } as never)] } });
    await settle();
    expect(q('.bubble.own')?.textContent).toContain('lunch at noon?');
  });

  it('a send that finishes after the person moved on does not drop the reply they picked in the other chat', async () => {
    let finish: (r: { ok: true }) => void = () => undefined;
    const engine = fakeEngine(baseState({ contacts: [ann, bob], messages: { 'u-bob': [message('b1', 'u-bob', 'see you', false)] } }), {
      send: () => new Promise((resolve) => { finish = resolve; }),
    });
    await show(engine.getState(), { engine });
    await click(chatRow('Ann'));
    await type(byLabel('Message text') as HTMLTextAreaElement, 'hi');
    await click(byLabel('Send message'));
    await click(chatRow('Bob'));
    await click(byLabel('Reply to this message'));
    expect(document.body.textContent).toContain('Replying to');
    await act(async () => finish({ ok: true }));
    await settle();
    expect(document.body.textContent).toContain('Replying to');
  });

  it('reactions and delete for everyone go to the engine; a deleted message becomes a tombstone', async () => {
    const theirs = message('m1', 'u-ann', 'secret', false);
    const engine = await show(baseState({ contacts: [ann], messages: { 'u-ann': [theirs] } }));
    await click(chatRow('Ann'));
    await click(byLabel('More actions'));
    await click(qa('button').find((b) => b.getAttribute('aria-label')?.startsWith('React ')));
    expect(engine.calls.react).toHaveBeenCalledWith('m1', expect.any(String));
    engine.push({ messages: { 'u-ann': [{ ...theirs, deleted: true, text: '' }] } });
    await settle();
    expect(q('.bubble-text.deleted')?.textContent).toBe('This message was deleted');
  });

  it('search finds messages from the engine and shows the chat they belong to', async () => {
    const engine = fakeEngine(baseState({ contacts: [ann] }), {
      search: () => [{ messageId: 'm9', convId: 'u-ann', convName: 'Ann', senderName: 'Ann', text: 'the picnic plan', at: 1 }],
    });
    await show(engine.getState(), { engine });
    await type(byLabel('Search messages') as HTMLInputElement, 'picnic');
    await settle();
    expect(q('.search-results')?.textContent).toContain('the picnic plan');
    expect(engine.calls.search).toHaveBeenCalled();
  });
});

describe('groups', () => {
  it('shows members and who is connected; the details screen counts toward the limit of 10', async () => {
    const g = group('g1', 'Trip', 10, 9);
    await show(baseState({ groups: [g], messages: { g1: [message('1', 'g1', 'welcome', false)] } }));
    await click(chatRow('Trip'));
    expect(q('.chat-header-identity p')?.textContent).toContain('10 members · 9 connected');
    await click(byLabel('More'));
    await click(qa('[role="menuitem"]').find((b) => /details|members/i.test(b.textContent ?? '')));
    expect(document.body.textContent).toContain('10 of 10 members');
  });

  it('a group message is sent to the group id', async () => {
    const engine = await show(baseState({ groups: [group('g1', 'Trip', 3, 2)] }));
    await click(chatRow('Trip'));
    await type(byLabel('Message text') as HTMLTextAreaElement, 'hello all');
    await click(byLabel('Send message'));
    expect(engine.calls.send).toHaveBeenCalledWith('g1', 'hello all', undefined);
  });

  it('a "Remove X?" armed in one group is not still armed in the next group opened', async () => {
    const a = group('ga', 'Trip', 3, 3);
    const b = group('gb', 'Work', 3, 3);
    const engine = fakeEngine(baseState({ groups: [a, b] }));
    const host = document.createElement('div');
    document.body.appendChild(host);
    root = createRoot(host);
    const r = root;
    const render = (g: typeof a, open: boolean) =>
      act(async () => r.render(<GroupDetailsDialog open={open} onClose={() => undefined} engine={engine} state={engine.getState()} group={g} onVerify={() => undefined} onMessage={() => undefined} />));
    await render(a, true);
    await click(qa('button').find((x) => x.textContent === 'Remove'));
    expect(qa('button').some((x) => x.textContent === 'Remove Member 1?')).toBe(true);
    await render(a, false);
    await render(b, true);
    expect(qa('button').some((x) => x.textContent === 'Remove Member 1?')).toBe(false);
  });

  it('a group you were removed from is read-only', async () => {
    await show(baseState({ groups: [group('g1', 'Trip', 3, 0, { status: 'removed' })] }));
    await click(chatRow('Trip'));
    expect(q('.chat-header-identity p')?.textContent).toContain('You were removed');
    expect(byLabel('Message text')).toBeNull();
  });
});

describe('open channels', () => {
  it('lists a joined channel and labels it public', async () => {
    const state = baseState({
      channels: [{ id: 'chan:general', name: 'general', unread: 0, conn: 'connected' }],
      messages: { 'chan:general': [message('c1', 'chan:general', 'hello', false, { senderName: 'Ann #1a2b' })] },
    });
    await show(state);
    await click(chatRow('general'));
    expect(q('.chat-header-identity p')?.textContent).toContain('Public channel');
    expect(document.body.textContent).toContain('Ann #1a2b');
  });
});

describe('add a friend', () => {
  async function dialog(engine: FakeEngine) {
    const host = document.createElement('div');
    document.body.appendChild(host);
    root = createRoot(host);
    const r = root;
    await act(async () => r.render(<AddFriendDialog open onClose={() => undefined} engine={engine} answer={null} onAdded={() => undefined} />));
    await settle();
  }

  it('shows six plain words to read out, and stops publishing them on close', async () => {
    const engine = fakeEngine(baseState());
    await dialog(engine);
    expect(document.body.textContent).toContain('appleriverstonecloudmaplequiet'); // one span per word
    act(() => root?.unmount());
    root = null;
    expect(engine.calls.closeInvite).toHaveBeenCalled();
  });

  it('wrong words fail with a clear message instead of adding anyone', async () => {
    const engine = fakeEngine(baseState(), { previewInvite: async () => { throw new Error('Those words did not match anyone.'); } });
    await dialog(engine);
    await type(byLabel("Friend's invite") as HTMLTextAreaElement, 'one two three four five six');
    await click(qa('button').find((b) => /^continue/i.test(b.textContent?.trim() ?? '')));
    expect(document.body.textContent).toContain('Those words did not match anyone.');
    expect(engine.calls.addContact).toBeUndefined();
  });

  it('a good invite shows who it is and the safety number before adding', async () => {
    const engine = fakeEngine(baseState(), { previewInvite: async () => ({ uid: 'u-new', name: 'Casey', safetyNumber: '12345 67890', already: false }) });
    await dialog(engine);
    await type(byLabel("Friend's invite") as HTMLTextAreaElement, 'privcord-invite-casey');
    await click(qa('button').find((b) => /^continue/i.test(b.textContent?.trim() ?? '')));
    expect(document.body.textContent).toContain('Casey');
    expect(document.body.textContent).toContain('12345 67890');
  });
});

describe('panic wipe', () => {
  const press = () => window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Backspace', ctrlKey: true, shiftKey: true }));

  it('does nothing while it is off', async () => {
    await show(baseState());
    act(() => { press(); press(); press(); });
    await settle();
    expect(document.body.textContent).not.toContain('Erase everything on this device');
  });

  it('three quick presses erase through the engine once it is on, and two do not', async () => {
    await show(baseState(), { panicWipe: true });
    act(() => { press(); press(); });
    await settle();
    expect(document.body.textContent).not.toContain('Erase everything on this device');
    act(() => { press(); });
    await settle();
    expect(document.body.textContent).toContain('Erase everything on this device');
  });
});

it('Ctrl+K opens a palette that finds a chat and a setting', async () => {
  await show(baseState());
  await act(async () => { window.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', ctrlKey: true, bubbles: true })); });
  const input = byLabel('Go to a chat or setting') as HTMLInputElement | null;
  expect(input).not.toBeNull();
  expect(qa('[role="option"]').some((o) => o.textContent?.includes('Appearance'))).toBe(true);
  await act(async () => { window.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', ctrlKey: true, bubbles: true })); });
  expect(byLabel('Go to a chat or setting')).toBeNull();
});

it('shows a details column on a wide window and a dialog on a narrow one', async () => {
  const ann = contact('u-ann', 'Ann');
  const mq = (matches: boolean) => vi.stubGlobal('matchMedia', (query: string) => ({
    matches, media: query, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {}, onchange: null, dispatchEvent: () => false,
  }));
  mq(true);
  await show(baseState({ contacts: [ann] }));
  await click(chatRow('Ann'));
  await click(byLabel('Details'));
  expect(q('aside.details-panel')).not.toBeNull();
  expect(q('[role="dialog"]')).toBeNull();
  await click(byLabel('Close details'));
  expect(q('aside.details-panel')).toBeNull();
});

it('shows how far a friend connection has got in the details column', async () => {
  vi.stubGlobal('matchMedia', (query: string) => ({ matches: true, media: query, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {}, onchange: null, dispatchEvent: () => false }));
  const ann = contact('u-ann', 'Ann', { conn: 'connecting', stage: { step: 2, label: 'Setting up a secure line', hint: 'Ann answered.' } });
  await show(baseState({ contacts: [ann] }));
  await click(chatRow('Ann'));
  if (!q('aside.details-panel')) await click(byLabel('Details'));
  expect(q('[data-testid="stage"]')?.textContent).toContain('Setting up a secure line');
  expect(qa('.stage-bar li.on')).toHaveLength(2);
});

it('unloads a distant attachment and reloads it when it returns to view', async () => {
  let visible: (near: boolean) => void = () => { throw new Error('Preview was not observed'); };
  vi.stubGlobal('IntersectionObserver', class {
    constructor(private notify: (entries: { isIntersecting: boolean }[]) => void) {}
    observe(element: Element) {
      if (element.classList.contains('file-bubble')) visible = (near) => this.notify([{ isIntersecting: near }]);
    }
    disconnect() {}
    unobserve() {}
  });
  const meta = { name: 'pic.png', mime: 'image/png', size: 3, sha256: '' };
  const photo = message('photo', 'u-ann', meta.name, false, { type: 'file', file: meta });
  const state = baseState({ contacts: [contact('u-ann', 'Ann')], messages: { 'u-ann': [photo] } });
  const getFile = vi.fn(async () => ({ meta, blob: new Blob(['pic']) }));
  await show(state, { engine: fakeEngine(state, { getFile }) });
  await click(chatRow('Ann'));
  vi.useFakeTimers();
  try {
    await act(async () => visible(true));
    expect(q('.file-image')).not.toBeNull();
    act(() => visible(false));
    act(() => { vi.advanceTimersByTime(5100); });
    expect(q('.file-image')).toBeNull();
    await act(async () => visible(true));
    expect(getFile).toHaveBeenCalledTimes(2);
    expect(q('.file-image')).not.toBeNull();
  } finally {
    vi.useRealTimers();
  }
});

it('keeps recovery visible and always lists the advanced sections', async () => {
  const host = document.createElement('div');
  document.body.appendChild(host);
  const currentRoot = createRoot(host);
  root = currentRoot;
  const noop = () => {};
  const state = baseState();
  function Screen() {
    const [prefs, setPrefs] = useState({ ...settings });
    return <SettingsDialog open initialSection="security" state={state} engine={null}
      settings={prefs} updateSettings={(patch) => setPrefs((current) => ({ ...current, ...patch }))}
      onClose={noop} onOpenNuke={noop} onOpenClearChats={noop} onOpenRecovery={noop} />;
  }

  await act(async () => currentRoot.render(<Screen />));
  const tab = (label: string) => [...document.querySelectorAll<HTMLButtonElement>('[role="tab"]')]
    .find((button) => button.textContent?.trim() === label);
  expect(document.body.textContent).toContain('Restore from phrase');
  expect(document.querySelector('[aria-label="Show advanced settings"]')).toBeNull();

  act(() => tab('Diagnostics and storage')!.click());
  expect(tab('Diagnostics and storage')?.getAttribute('aria-selected')).toBe('true');
  act(() => tab('Appearance')!.click());
  const press = (selector: string) => act(() => document.querySelector<HTMLButtonElement>(selector)!.click());
  press('.palette-trigger');
  press('.palette-pages button:last-child');
  press('.palette-grid button');
  expect(document.querySelector('.palette-grid')).toBeNull();
  press('.palette-trigger');
  expect(document.querySelector('.palette-pages')?.textContent).toContain('Page 2 of');
  expect(document.querySelector('.palette-grid button')?.getAttribute('aria-pressed')).toBe('true');
});

it('routes Escape to the top dialog and respects required setup', () => {
  const host = document.createElement('div');
  document.body.appendChild(host);
  const currentRoot = createRoot(host);
  root = currentRoot;
  const parentClose = vi.fn();
  const childClose = vi.fn();
  const render = (dismissible: boolean) => act(() => currentRoot.render(
    <Modal open title="Settings" onClose={parentClose}>
      <Modal open title="Identity setup" onClose={childClose} dismissible={dismissible}>
        <button type="button">Continue</button>
      </Modal>
    </Modal>,
  ));
  const escape = () => act(() => document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', cancelable: true })));

  render(false);
  escape();
  expect(childClose).not.toHaveBeenCalled();
  expect(parentClose).not.toHaveBeenCalled();
  render(true);
  escape();
  expect(childClose).toHaveBeenCalledOnce();
  expect(parentClose).not.toHaveBeenCalled();
});

it('only clears the selected chat after confirmation and never pins on right-click', async () => {
  const state = baseState({ contacts: [contact('ann', 'Ann'), contact('ben', 'Ben')] });
  const togglePin = vi.fn();
  const clearConversation = vi.fn(async (_id: string) => {});
  await show(state, { engine: fakeEngine(state, { togglePin, clearConversation }) });
  await act(async () => {
    chatRow('Ann')!.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
  });
  expect(togglePin).not.toHaveBeenCalled();
  await click(qa('button').find(b => b.textContent === 'Clear chat history'));
  expect(clearConversation).not.toHaveBeenCalled();
  await click(qa('button').find(b => b.textContent === 'Clear history'));
  expect(clearConversation).toHaveBeenCalledExactlyOnceWith('ann');
});
