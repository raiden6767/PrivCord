import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { Head, Next, PageBackdrop } from './Pages.jsx';

const LAYERS = [
  { id: 'ui', label: 'Apps you see', hue: 48 },
  { id: 'bridge', label: 'Bridges', hue: 198 },
  { id: 'engine', label: 'The shared Rust engine', hue: 150 },
  { id: 'ports', label: 'Ports', hue: 280 },
  { id: 'adapters', label: 'Platform adapters', hue: 24 },
  { id: 'world', label: 'The outside world', hue: 0 },
];

const NODES = [
  { id: 'win', layer: 'ui', label: 'Windows app', sub: 'Tauri + React', what: 'The Windows app is a small Tauri shell around a React screen layer. It draws what the engine reports and sends what you press. It keeps no business state of its own.', where: 'apps/desktop (screens, plain CSS) and apps/desktop/src-tauri (tray, hotkey, notifications)', facts: ['Screens only: chat list, chat, settings, onboarding', 'App lock with a Windows Hello passkey', 'Closing the window keeps the engine running in the tray'], limit: 'The hotkey, taskbar badge and toasts have been built and tested in CI, not yet on real Windows hardware.' },
  { id: 'linux', layer: 'ui', label: 'Linux app', sub: 'Tauri + WebKitGTK', what: 'The Linux app shares its React screens and Rust host with the Windows app. Tauri renders the screens through WebKitGTK, and Linux uses the desktop Secret Service for local credentials.', where: 'apps/desktop, apps/desktop/src-tauri and apps/desktop/arch', facts: ['64-bit packages for Debian, Ubuntu, Fedora and Arch Linux', 'Uses the same engine for chat and linked-device sync', 'The Linux build checks package dependencies and launches the app in a virtual desktop'], limit: 'Published desktop packages target x86-64.' },
  { id: 'and', layer: 'ui', label: 'Android app', sub: 'Jetpack Compose', what: 'The Android app is Jetpack Compose screens on top of one adapter (RustChatEngine) that talks to the same engine. Notifications, biometrics and the background service are Android code.', where: 'apps/android', facts: ['Biometric app lock', 'Foreground service keeps delivery alive on strict phones', 'Voice notes, camera QR scanning, Bluetooth mesh'], limit: 'Kotlin compiles only in CI, and the app has not been run on many real phones yet.' },
  { id: 'host', layer: 'bridge', label: 'Desktop host', sub: 'JSON commands and events', what: 'The engine runs inside the Tauri shell. The page sends JSON commands (send a message, take a snapshot, set a preference) and receives numbered events back. Native signaling, LAN discovery and automatic backups live here.', where: 'crates/privcord-desktop-host', facts: ['About 1,650 lines of Rust', 'A two-host test boots two engines and talks between them', 'Commands are checked by name; an unknown one is an error'], limit: 'The desktop host ships in the Windows and Linux apps.' },
  { id: 'ffi', layer: 'bridge', label: 'UniFFI facade', sub: 'Kotlin bindings', what: 'A narrow facade of plain data, stable error codes and callback traits. The Kotlin bindings are generated from it and committed. CI regenerates them and fails if they differ, so the two sides cannot drift apart.', where: 'crates/privcord-ffi', facts: ['About 2,270 lines of Rust', 'The only crate allowed to use unsafe code, and only for the FFI boundary', 'Callbacks carry notifications and platform requests'], limit: 'A binding mismatch shows up only when Android builds, which is why CI builds it every time.' },
  { id: 'core', layer: 'engine', label: 'Engine core', sub: 'identity, delivery, sync', what: 'One implementation of PrivCord’s rules for Android, Windows and Linux: identity and contacts, authenticated links, messaging with an outbox and retries, groups, files, channels, linked devices, and preferences that sync between your devices. It owns its runtime thread and talks in numbered events through bounded queues. A reader that falls behind gets "Lagged" and asks for a snapshot.', where: 'crates/privcord-engine', facts: ['About 13,900 lines of source and 8,200 lines of tests', 'Mock-adapter integration tests, crash and restart tests, three-engine tests', 'Settings are last-writer-wins entries in a sync log'], limit: 'A snapshot returns every message, so its cost grows with history (about 4 ms at 4,000 messages). Paging is the next step.' },
  { id: 'crypto', layer: 'engine', label: 'Crypto', sub: 'ML-KEM-768 + P-256', what: 'Identity from a 12-word phrase, signatures, key agreement, sealed blobs, contact cards, safety numbers, invites, backups, and the secure channel: a hybrid ML-KEM-768 plus P-256 handshake, a per-frame key ratchet and padding. Wire-compatible with the older TypeScript through shared test vectors.', where: 'crates/privcord-crypto', facts: ['About 10,400 lines of source and 2,400 lines of tests', 'Backups use Argon2id with a 12-character minimum', 'Fuzz targets cover everything that reads untrusted input'], limit: 'Not independently audited yet. This is the biggest open gap.' },
  { id: 'domain', layer: 'engine', label: 'Domain rules', sub: 'pure, no platform', what: 'Pure types and rules with no platform code: message ordering, delivery states, the connection state machine, privacy rules, file chunking, mesh relay logic, channels and network settings. Cargo enforces that it depends on nothing platform-specific.', where: 'crates/privcord-domain', facts: ['About 3,700 lines of source and 1,400 lines of tests', 'No unwrap, expect or panic in library code (lint rule)', 'Shared by crypto, ports and the engine'], limit: 'None known beyond the project-wide ones.' },
  { id: 'ports', layer: 'ports', label: 'Ports', sub: 'five small traits', what: 'Everything the engine needs from outside is a trait: Storage, SecureStore, Transport, Clock and Notifier. The engine never imports a database or a radio. Tests plug in in-memory fakes, so the real identity, crypto and delivery logic run with only the disk and the network faked.', where: 'crates/privcord-ports', facts: ['About 700 lines', 'Fakes live behind a "testing" feature', 'This is the seam that makes the engine testable and portable'], limit: 'The test storage fake copies its data on every write, so it is not a performance guide.' },
  { id: 'sqlite', layer: 'adapters', label: 'SQLite store', sub: 'encrypted, versioned', what: 'The Storage port on SQLite with SQLCipher: every page is encrypted, the schema is versioned, writes are atomic batches, the file is integrity-checked on open and copied before a migration. Deleted rows are overwritten (secure_delete).', where: 'crates/privcord-storage', facts: ['Measured: 20,000 messages inserted in 0.33 s', 'Writing one message takes about 0.18 ms', 'Loading 20,000 messages at startup takes about 30 ms'], limit: 'Durability is set to FULL (an fsync per commit): safe, slightly slower on some phones.' },
  { id: 'keystore', layer: 'adapters', label: 'Secure store', sub: 'System credential vaults', what: 'The SecureStore port on the operating system’s own vault: Android Keystore, Windows Credential Manager and Linux Secret Service hold the database key and other secrets, so they are never written next to the data they protect.', where: 'platform code in apps/android and apps/desktop/src-tauri', facts: ['The database key never leaves the vault in plain form on disk', 'Windows Hello and Android biometrics gate the app, not the key'], limit: 'App lock keeps other people out of an unlocked device. It is not protection against someone who copies the files and the vault.' },
  { id: 'webrtc', layer: 'adapters', label: 'WebRTC + signaling', sub: 'direct links', what: 'The Transport port for the internet: WebRTC data channels between devices, set up by sealed offers and answers that travel through signaling relays. STUN finds your address, TURN relays encrypted traffic when a direct path fails.', where: 'apps/desktop/src (browser WebRTC) and apps/android (libwebrtc)', facts: ['Messages go device to device once a link is up', 'Every link is checked against the keys pinned when you added the friend', 'Files up to 50 MB go over the same link'], limit: 'Relays, STUN and TURN servers can see connection details such as addresses, never message content.' },
  { id: 'ble', layer: 'adapters', label: 'Bluetooth LE', sub: 'Android, experimental', what: 'A Bluetooth Low Energy transport with its own forward-secret channel, and an optional mesh that passes sealed messages through nearby phones, up to 7 hops, so chats can continue with no internet.', where: 'apps/android and crates/privcord-domain (mesh rules)', facts: ['Mesh relay logic is pure and simulated at scale in tests', 'Channel messages carry a hop count shown in the chat'], limit: 'Tested in simulation only. It has never run on real radios.' },
  { id: 'relay', layer: 'world', label: 'Signaling relays', sub: 'Nostr or your own', what: 'Public Nostr relays or a relay you run carry sealed, signed blobs to hashed mailboxes so two devices can find each other. An optional store-and-forward mode lets a sealed copy of a message wait for an offline friend.', where: 'relay/ (a small self-hostable relay) and the Nostr adapter', facts: ['A relay sees sizes, timing and the addresses that talk to it', 'It never sees names, keys or message text'], limit: 'Without any relay, two devices on different networks cannot find each other (same Wi-Fi and Bluetooth still work).' },
  { id: 'stun', layer: 'world', label: 'STUN / TURN', sub: 'optional helpers', what: 'STUN tells a device its public address. TURN relays already-encrypted traffic when two networks cannot connect directly, which is common on mobile carriers.', where: 'docs/turn-server has a ready kit', facts: ['TURN sees who talks to whom, never content', '"Hide my IP" and Tor mode send links through a relay only'], limit: 'Strict networks need a TURN server you configure.' },
  { id: 'peer', layer: 'world', label: 'Another device', sub: 'a friend, or your own', what: 'The other end of every link: a friend’s device or your own second device. Each side proves its keys match the ones pinned when you added each other. Nobody else holds your messages.', where: 'the same engine, on their device', facts: ['Messages wait on your device while they are offline', 'Linking your own second device uses a QR code and six digits'], limit: 'A removed device keeps what it already received.' },
];

const PAIRS = [['win', 'host'], ['linux', 'host'], ['and', 'ffi'], ['host', 'core'], ['ffi', 'core'], ['core', 'crypto'], ['core', 'domain'], ['core', 'ports'], ['ports', 'sqlite'], ['ports', 'keystore'], ['ports', 'webrtc'], ['ports', 'ble'], ['webrtc', 'relay'], ['webrtc', 'stun'], ['webrtc', 'peer'], ['relay', 'peer'], ['ble', 'peer']];

const PLATFORMS = [
  { id: 'win', name: 'Windows', bridge: 'host', handoff: 'The desktop app calls the engine through its Tauri host.' },
  { id: 'linux', name: 'Linux', bridge: 'host', handoff: 'The desktop app calls the engine through its Tauri host.' },
  { id: 'and', name: 'Android', bridge: 'ffi', handoff: 'The Android app calls the engine through its Kotlin bindings.' },
];

const CONNECTIONS = Object.fromEntries(PLATFORMS.map(({ id, name, bridge, handoff }) => {
  const connect = [
    [id, `You open a chat on ${name}. This example uses a direct internet connection.`],
    [bridge, handoff],
    ['core', 'The engine looks up the friend you added and asks to open a link.'],
    ['ports', 'The engine requests a connection through the Transport port.'],
    ['webrtc', 'WebRTC starts gathering the addresses it can use to reach your friend.'],
    ['stun', 'STUN helps your device find its public address. If a direct connection fails, TURN can carry the encrypted traffic.'],
    ['webrtc', 'WebRTC prepares a connection offer with the routes it found.'],
    ['relay', 'The signaling relay carries the sealed offer and answer between the devices.'],
    ['webrtc', 'WebRTC checks the available routes and opens a direct data channel.'],
    ['ports', 'The transport tells the engine the channel is open.'],
    ['core', 'The engine starts PrivCord’s secure handshake over the open channel.'],
    ['crypto', 'Both devices check each other’s saved identity keys and establish fresh encryption keys.'],
    ['core', 'The authenticated connection is ready for messages.'],
  ];
  const send = [
    [bridge, 'The app receives the connection update.'],
    [id, 'You type a message and press Send.'],
    [bridge, 'The app passes your message to the engine.'],
    ['core', 'The engine saves the message locally and queues it for delivery.'],
    ['crypto', 'The message is encrypted and padded before it leaves your device.'],
    ['core', 'The engine hands off the encrypted message.'],
    ['ports', 'The Transport port passes it to WebRTC.'],
    ['webrtc', 'The message travels over the open data channel.'],
    ['peer', 'Your friend’s device decrypts and stores the message, then sends a delivery receipt.'],
  ];
  return [id, { id, sendStart: connect.length, steps: [...connect, ...send] }];
}));

const SCENARIOS = [
  { id: 'friend', title: 'Add a friend', steps: [
    ['and', 'You show a QR code or read out six words.'],
    ['ffi', 'The app calls the engine through the UniFFI facade.'],
    ['core', 'The engine makes your contact card and a short-lived mailbox from the words.'],
    ['crypto', 'The card is sealed so only the friend’s device can read it.'],
    ['core', 'The engine asks the transport to publish it.'],
    ['ports', 'Through the Transport port.'],
    ['webrtc', 'The adapter posts the sealed blob.'],
    ['relay', 'A relay holds it for the hashed mailbox. It cannot read it.'],
    ['peer', 'Your friend fetches it, answers, and you confirm who answered with safety numbers.'],
  ] },
  { id: 'link', title: 'Link a second device', steps: [
    ['linux', 'The new device shows a QR code. It has no account yet.'],
    ['host', 'The host passes the request to the engine.'],
    ['core', 'The engine on your phone holds the account key and shows six digits after scanning.'],
    ['crypto', 'The grant is sealed to the new device and held until the digits match.'],
    ['core', 'You type the six digits on the new device. Three tries.'],
    ['ports', 'The sealed grant travels through the Transport port.'],
    ['webrtc', 'The adapter delivers it.'],
    ['relay', 'Via the relay, which sees only a sealed blob.'],
    ['peer', 'Your phone confirms. The account key never left your first device.'],
  ] },
  { id: 'save', title: 'Keep it safe on disk', steps: [
    ['core', 'The engine writes every change in one atomic batch.'],
    ['ports', 'Through the Storage port.'],
    ['keystore', 'The operating system’s vault gives the database key.'],
    ['ports', 'Back to the port with the key.'],
    ['sqlite', 'Every page is encrypted. The file is checked on open and copied before a migration.'],
  ] },
  { id: 'ble', title: 'No internet', steps: [
    ['and', 'You send a message with no connection.'],
    ['ffi', 'The same facade, the same engine.'],
    ['core', 'The engine queues it and notices a nearby device.'],
    ['ports', 'The Transport port offers the Bluetooth link.'],
    ['ble', 'Sealed frames hop through nearby phones, up to 7 hops (experimental).'],
    ['peer', 'It arrives with no server involved.'],
  ] },
];

const CRATES = [
  { name: 'privcord-engine', src: 13909, tests: 8173, what: 'The engine: identity, delivery, groups, files, channels, devices, sync.' },
  { name: 'privcord-crypto', src: 10411, tests: 2430, what: 'Keys, signatures, sealed blobs, the secure channel, backups.' },
  { name: 'privcord-domain', src: 3725, tests: 1383, what: 'Pure rules and types with no platform code.' },
  { name: 'privcord-ffi', src: 2273, tests: 501, what: 'The narrow facade the Android app calls.' },
  { name: 'privcord-desktop-host', src: 1649, tests: 426, what: 'The engine inside the Windows and Linux shells.' },
  { name: 'privcord-import', src: 1151, tests: 738, what: 'Imports the older desktop and Android databases.' },
  { name: 'privcord-storage', src: 824, tests: 559, what: 'The encrypted SQLite store.' },
  { name: 'privcord-ports', src: 705, tests: 0, what: 'The five traits and their test fakes.' },
];

const STEPS_TAKEN = [
  { t: 'Cut the cloud', d: 'Removed Firebase and every account concept. Identity became a 12-word phrase made on the device, so there is nothing to sign up for and nobody holds your account.', why: 'The point of the product: no company in the middle.' },
  { t: 'Find each other without a server that reads', d: 'Sealed, signed offers and answers through signaling relays (Nostr or your own), STUN and TURN for hard networks, and an honest "how is this connected" report in the chat.', why: 'Direct links need a way to meet. The meeting point must not see content.' },
  { t: 'Groups and introductions', d: 'A group is a signed event log every member holds. Add Ben, Ben adds Cat, and you and Cat connect automatically. Capped at 10 so every member can link to every other.', why: 'No coordinator, so it has to be a mesh of direct links.' },
  { t: 'Everyday messaging', d: 'Replies, reactions, search, delete for everyone, files up to 50 MB, image and video previews, voice notes, six-word invites, app lock.', why: 'A private app still has to be pleasant.' },
  { t: 'Offline', d: 'Open channels and a Bluetooth mesh that hops through nearby phones, up to 7 hops.', why: 'Chats should survive having no internet. It is experimental and simulated only.' },
  { t: 'Post-quantum channel', d: 'A hybrid ML-KEM-768 plus P-256 handshake, a per-frame key ratchet, padding, and signed one-time prekeys so offline messages are safe.', why: 'Messages recorded today should not be readable by tomorrow’s computers.' },
  { t: 'Audit, fix, fuzz', d: 'A five-reviewer audit, fixes for each finding, fuzz targets in CI for every parser, "hide my IP" and Tor modes, Argon2id backups.', why: 'Find the problems ourselves before anyone else does, and keep finding them.' },
  { t: 'One engine in Rust', d: 'Moved the rules out of duplicated TypeScript and Kotlin into one Rust engine: domain, crypto, ports, engine, storage. The desktop apps host it through JSON, Android calls it through UniFFI, shared vectors keep the wire format identical, importers carried existing data over.', why: 'Two copies of the rules drift apart. One copy cannot.' },
  { t: 'Many devices', d: 'Per-device addresses and keys, device lists, removal with a 24-hour delay (or at once with the phrase), key rotation, and linking by scan: QR on the new device, six digits typed on it.', why: 'People own more than one device, and losing one must not lose the account.' },
  { t: 'Polish in the shared engine', d: 'Pins, archive, mute-for-a-while, quiet hours, silent chats, undo send, privacy checkup, delivery details per device: all computed once in the engine and drawn by the apps.', why: 'Build a feature once and it works the same way across platforms.' },
  { t: 'Tell the truth', d: 'A known-limitations file, a website that says what is not done, a pipeline that fails loudly, and an independent audit as the next big step.', why: 'Trust comes from admitting what is unfinished.' },
];

const DECISIONS = [
  ['One engine, many screens', 'All rules live in one Rust engine. The screens are thin. A fix or feature can reach all three platforms.'],
  ['Ports and adapters', 'The engine asks for storage, transport, a clock, a vault and notifications through five traits, so tests run the real logic with fakes and a new platform needs only adapters.'],
  ['Seal everything that leaves', 'Relays, STUN and TURN are optional helpers that see addresses and timing but never content or names.'],
  ['Wire compatibility is tested', 'Shared test vectors prove the Rust and the older TypeScript and Kotlin agree byte for byte.'],
  ['Rules enforced by tooling', 'No unsafe except at the FFI edge, no unwrap or panic in library code, dependency direction checked by cargo, bindings and the migration map checked in CI.'],
  ['Slow readers never block', 'Events are numbered and queues are bounded. A reader that falls behind asks for a snapshot instead of stalling the engine.'],
  ['Be honest', 'Known limitations are written down, the Bluetooth mesh is labelled experimental, and "not audited" is on the front page.'],
];

const CHECKS = [
  ['Rust engine', 'format, strict lint, all tests, shared vectors, dependency audit, on Linux and Windows'],
  ['Fuzzing', 'every parser of untrusted input, a minute each'],
  ['End-to-end', 'real browsers, relay, Nostr and TURN, 21 scenarios'],
  ['Android', 'unit tests, release APK, and a launch on an emulator'],
  ['Windows', 'the installer builds, including the Bluetooth code'],
  ['Linux desktop', 'Debian, RPM and Arch packages for x86-64, with a startup check under Xvfb'],
  ['Bindings and map', 'generated Kotlin bindings and the migration map must match what is committed'],
];

const reduced = () => typeof matchMedia === 'function' && matchMedia('(prefers-reduced-motion: reduce)').matches;
const NODE = Object.fromEntries(NODES.map((n) => [n.id, n]));
const edgeKey = (a, b) => a < b ? a + ':' + b : b + ':' + a;
const POINTS = {
  win: [10, 22, 'Windows'],
  linux: [29, 12, 'Linux'],
  and: [59, 12, 'Android'],
  host: [25, 36, 'Desktop host'],
  ffi: [53, 30, 'UniFFI'],
  core: [40, 51, 'Engine core'],
  crypto: [25, 68, 'Crypto'],
  domain: [12, 52, 'Domain'],
  ports: [63, 50, 'Ports'],
  sqlite: [80, 23, 'SQLite'],
  keystore: [87, 42, 'Secure store'],
  webrtc: [65, 69, 'WebRTC'],
  ble: [88, 63, 'Bluetooth'],
  relay: [50, 84, 'Relay'],
  stun: [72, 89, 'STUN / TURN'],
  peer: [89, 81, 'Peer'],
};

function Graph() {
  const viewport = useRef(null);
  const dialog = useRef(null);
  const drag = useRef(null);
  const zoomCenter = useRef(null);
  const [zoom, setZoom] = useState(1);
  const [hovered, setHovered] = useState(null);
  const [inspected, setInspected] = useState(null);
  const [modal, setModal] = useState(null);
  const [platform, setPlatform] = useState('win');
  const [scenarioIndex, setScenarioIndex] = useState(0);
  const [step, setStep] = useState(0);
  const [playing, setPlaying] = useState(false);
  const showingConnection = scenarioIndex === 0;
  const scenario = showingConnection ? CONNECTIONS[platform] : SCENARIOS[scenarioIndex - 1];
  const [current, caption] = scenario.steps[step];
  const previous = scenario.steps[step - 1]?.[0];
  const focus = playing ? current : hovered ?? inspected ?? current;
  const connected = (id) => PAIRS.flatMap(([a, b]) => a === id ? [b] : b === id ? [a] : []);
  const neighbors = connected(focus);
  const hasPacket = previous && connected(previous).includes(current);
  const traversed = new Set();
  if (showingConnection) {
    for (let i = 1; i <= step; i++) {
      traversed.add(edgeKey(scenario.steps[i - 1][0], scenario.steps[i][0]));
    }
  }
  const detail = NODE[modal];

  useLayoutEffect(() => {
    if (!zoomCenter.current) return;
    viewport.current.scrollTo(...zoomCenter.current);
    zoomCenter.current = null;
  }, [zoom]);

  useEffect(() => {
    if (!playing) return undefined;
    const timer = setTimeout(() => {
      if (step === scenario.steps.length - 1) setPlaying(false);
      else setStep(step + 1);
    }, 2400);
    return () => clearTimeout(timer);
  }, [playing, scenario, step]);

  function changeStep(index) {
    setInspected(null);
    setPlaying(false);
    setStep(index);
  }

  function inspect(id) {
    setPlaying(false);
    setInspected(id);
    setModal(id);
    if (!dialog.current.open) dialog.current.showModal();
    else dialog.current.querySelector('.close').focus();
  }

  function changeZoom(next) {
    const el = viewport.current;
    const ratio = next / zoom;
    zoomCenter.current = [
      (el.scrollLeft + el.clientWidth / 2) * ratio - el.clientWidth / 2,
      (el.scrollTop + el.clientHeight / 2) * ratio - el.clientHeight / 2,
    ];
    setZoom(next);
  }

  function fitGraph() {
    setZoom(1);
    viewport.current.scrollTo(0, 0);
  }

  function choosePlatform(id) {
    fitGraph();
    setPlatform(id);
    setScenarioIndex(0);
    setHovered(null);
    setInspected(null);
    setStep(0);
    setPlaying(true);
  }

  function startDrag(event) {
    if (zoom === 1 || event.pointerType !== 'mouse' || event.button !== 0 || event.target.closest('button')) return;
    const el = event.currentTarget;
    drag.current = { x: event.clientX + el.scrollLeft, y: event.clientY + el.scrollTop };
    el.setPointerCapture(event.pointerId);
  }

  function moveDrag(event) {
    if (!drag.current) return;
    event.currentTarget.scrollTo(drag.current.x - event.clientX, drag.current.y - event.clientY);
  }

  return (
    <div className="arch">
      <div className="arch-toolbar">
        <div className="arch-platforms" role="group" aria-label="Choose a platform for the connection walkthrough">
          {PLATFORMS.map(({ id, name }) => (
            <button key={id} className="chip" type="button" aria-pressed={showingConnection && platform === id}
              onClick={() => choosePlatform(id)}>{name}</button>
          ))}
        </div>
        <div className="arch-zoom" role="group" aria-label="Graph zoom">
          <button className="round" type="button" aria-label="Zoom out" disabled={zoom === 1} onClick={() => changeZoom(zoom - .5)}>−</button>
          <button className="round" type="button" aria-label="Zoom in" disabled={zoom === 2.5} onClick={() => changeZoom(zoom + .5)}>+</button>
          <button className="chip" type="button" onClick={fitGraph}>Fit graph</button>
        </div>
      </div>
      <div className="arch-graph" ref={viewport} tabIndex={0} role="region" aria-label="Architecture graph"
        data-zoomed={zoom > 1}
        onPointerDown={startDrag} onPointerMove={moveDrag} onLostPointerCapture={() => { drag.current = null; }}>
        <div className="arch-network" style={{ width: (zoom * 100) + '%', height: (zoom * 100) + '%' }}>
          <svg className="arch-edges" viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
            {PAIRS.map(([a, b]) => {
              const [x1, y1] = POINTS[a];
              const [x2, y2] = POINTS[b];
              const live = (a === previous && b === current) || (b === previous && a === current);
              const key = edgeKey(a, b);
              const highlight = live ? ' live' : traversed.has(key) ? ' traversed' : a === focus || b === focus ? ' linked' : '';
              return <line key={key} x1={x1} y1={y1} x2={x2} y2={y2}
                vectorEffect="non-scaling-stroke" className={'arch-edge' + highlight} />;
            })}
          </svg>
          {hasPacket && !reduced() && (
            <i key={scenario.id + step} className="arch-packet" aria-hidden="true" style={{
              '--from-x': POINTS[previous][0] + '%', '--from-y': POINTS[previous][1] + '%',
              '--x': POINTS[current][0] + '%', '--y': POINTS[current][1] + '%',
            }} />
          )}
          {NODES.map((node) => {
            const [x, y, label] = POINTS[node.id];
            return (
              <button key={node.id} type="button" className="arch-node"
                style={{ left: x + '%', top: y + '%', '--h': LAYERS.find(layer => layer.id === node.layer).hue }}
                data-focus={node.id === focus} data-linked={neighbors.includes(node.id)}
                aria-label={node.label} aria-haspopup="dialog"
                onPointerEnter={(event) => { if (event.pointerType === 'mouse' && !drag.current) setHovered(node.id); }}
                onPointerLeave={() => setHovered(null)} onClick={() => inspect(node.id)}>
                <span aria-hidden="true">{label}</span>
              </button>
            );
          })}
        </div>
      </div>

      <div className="arch-player">
        <div className="arch-stepbar">
          <select aria-label="Choose a walkthrough" value={scenarioIndex}
            onChange={(event) => { setScenarioIndex(Number(event.target.value)); changeStep(0); }}>
            <option value={0}>Connect and send a message</option>
            {SCENARIOS.map((item, index) => <option key={item.id} value={index + 1}>{item.title}</option>)}
          </select>
          <button type="button" className="round" aria-label="Previous step"
            disabled={step === 0} onClick={() => changeStep(step - 1)}>←</button>
          <button type="button" className="round" aria-label="Next step"
            disabled={step === scenario.steps.length - 1} onClick={() => changeStep(step + 1)}>→</button>
          <button type="button" className="chip" onClick={() => {
            setInspected(null);
            if (!playing && step === scenario.steps.length - 1) setStep(0);
            setPlaying(!playing);
          }}>{playing ? 'Pause' : step === scenario.steps.length - 1 ? 'Replay' : 'Play'}</button>
          <span className="arch-count">{step + 1} / {scenario.steps.length}</span>
        </div>
        <div aria-live={playing ? 'off' : 'polite'}>
          {showingConnection && <p className="arch-phase">{step < scenario.sendStart ? 'Establishing the connection' : 'Sending the message'}</p>}
          <p className="arch-caption"><strong>{NODE[current].label}</strong> {caption}</p>
        </div>
      </div>

      <dialog className="arch-card" ref={dialog} aria-label={detail?.label} onClose={() => setModal(null)}
        onClick={(event) => {
          if (event.target !== event.currentTarget) return;
          const rect = event.currentTarget.getBoundingClientRect();
          if (event.clientX < rect.left || event.clientX > rect.right || event.clientY < rect.top || event.clientY > rect.bottom) dialog.current.close();
        }}>
        <button type="button" className="close round" aria-label="Close details" autoFocus onClick={() => dialog.current.close()}>×</button>
        {detail && <div>
          <p className="eyebrow">{LAYERS.find((layer) => layer.id === detail.layer).label}</p>
          <h3>{detail.label}</h3>
          <p>{detail.sub}</p>
          <p>{detail.what}</p>
          <ul>{detail.facts.map((fact) => <li key={fact}>{fact}</li>)}</ul>
          <p className="where"><b>Where:</b> {detail.where}</p>
          <p className="limit"><b>Honest limit:</b> {detail.limit}</p>
          <div className="hop">
            <span>Connected to</span>
            {connected(detail.id).map((id) => <button key={id} type="button" className="chip" onClick={() => inspect(id)}>{NODE[id].label}</button>)}
          </div>
          <button type="button" className="btn-close" onClick={() => dialog.current.close()}>Close</button>
        </div>}
      </dialog>
    </div>
  );
}

function Crates() {
  const ref = useRef(null);
  const [on, setOn] = useState(() => reduced() || typeof IntersectionObserver !== 'function');
  useEffect(() => {
    const el = ref.current;
    if (!el || on) return undefined;
    const io = new IntersectionObserver(([e]) => { if (e.isIntersecting) { setOn(true); io.disconnect(); } }, { threshold: 0.2 });
    io.observe(el);
    return () => io.disconnect();
  }, [on]);
  const max = Math.max(...CRATES.map((c) => c.src));
  const total = CRATES.reduce((s, c) => s + c.src, 0);
  const tests = CRATES.reduce((s, c) => s + c.tests, 0);
  return (
    <div className={`crates${on ? ' in' : ''}`} ref={ref}>
      <p className="sub">{total.toLocaleString('en-US')} lines of Rust, with {tests.toLocaleString('en-US')} lines of tests beside them. Bars show source (solid) and tests (outline).</p>
      <ul>
        {CRATES.map((c, i) => (
          <li key={c.name} style={{ '--i': i }}>
            <div className="crate-top"><code>{c.name}</code><span>{c.src.toLocaleString('en-US')} + {c.tests.toLocaleString('en-US')}</span></div>
            <div className="crate-bar" role="img" aria-label={`${c.name}: ${c.src} lines of source, ${c.tests} lines of tests`}>
              <i className="src" style={{ '--w': `${(c.src / max) * 100}%` }} />
              <i className="tst" style={{ '--w': `${(c.tests / max) * 100}%` }} />
            </div>
            <p>{c.what}</p>
          </li>
        ))}
      </ul>
    </div>
  );
}

function Timeline() {
  const [open, setOpen] = useState(0);
  const refs = useRef([]);
  const [shown, setShown] = useState(() => (reduced() || typeof IntersectionObserver !== 'function' ? new Set(STEPS_TAKEN.map((_, i) => i)) : new Set()));
  useEffect(() => {
    if (typeof IntersectionObserver !== 'function' || reduced()) return undefined;
    const io = new IntersectionObserver((entries) => {
      setShown((s) => { const n = new Set(s); for (const e of entries) if (e.isIntersecting) n.add(Number(e.target.dataset.i)); return n; });
    }, { threshold: 0.2 });
    refs.current.forEach((el) => el && io.observe(el));
    return () => io.disconnect();
  }, []);
  return (
    <ol className="timeline">
      {STEPS_TAKEN.map((s, i) => (
        <li key={s.t} data-i={i} ref={(e) => { refs.current[i] = e; }} className={`${shown.has(i) ? 'in' : ''}${open === i ? ' open' : ''}`}>
          <button type="button" aria-expanded={open === i} aria-controls={`step-${i}`} onClick={() => setOpen(open === i ? -1 : i)}>
            <b>{i + 1}</b><span>{s.t}</span><i aria-hidden="true">{open === i ? '−' : '+'}</i>
          </button>
          <div id={`step-${i}`} className="tl-wrap" inert={open !== i ? "" : undefined} aria-hidden={open !== i}><div className="tl-body"><p>{s.d}</p><p className="why"><b>Why:</b> {s.why}</p></div></div>
        </li>
      ))}
    </ol>
  );
}

export function ArchitecturePage({ Go, repo }) {
  return (
    <div className="arch-page page-with-backdrop">
      <PageBackdrop />
      <Head eyebrow="Architecture" title="How PrivCord is built" lead="One Rust engine, thin screens on top, five small ports underneath, and a handful of optional helpers in the world. Explore the connections or follow a message through the graph." />
      <section className="page-sec">
        <div className="wrap">
          <h2 className="group-h">The map</h2>
          <Graph />
        </div>
      </section>
      <section className="page-sec">
        <div className="wrap">
          <h2 className="group-h">The crates</h2>
          <Crates />
        </div>
      </section>
      <section className="page-sec">
        <div className="wrap">
          <h2 className="group-h">The steps we took</h2>
          <Timeline />
        </div>
      </section>
      <section className="page-sec">
        <div className="wrap">
          <h2 className="group-h">Design decisions</h2>
          <div className="fgrid">
            {DECISIONS.map(([t, p]) => <article className="fcard plain" key={t}><h3>{t}</h3><p>{p}</p></article>)}
          </div>
        </div>
      </section>
      <section className="page-sec">
        <div className="wrap">
          <h2 className="group-h">What checks it</h2>
          <div className="fgrid">
            {CHECKS.map(([t, p]) => <article className="fcard plain" key={t}><h3>{t}</h3><p>{p}</p></article>)}
          </div>
          <p className="fine">More detail lives in the repository: <a href={`${repo}/blob/main/docs/ARCHITECTURE.md`}>docs/ARCHITECTURE.md</a>, <a href={`${repo}/tree/main/docs/rust`}>docs/rust</a> (including the decision records) and <a href={`${repo}/blob/main/docs/KNOWN_LIMITATIONS.md`}>the known limitations</a>.</p>
        </div>
      </section>
      <Next Go={Go} items={[['how', 'How it works'], ['features', 'Features'], ['faq', 'Questions']]} />
    </div>
  );
}
