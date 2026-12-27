# Messaging interoperability

## Phase 0 audit

Source baseline is PrivCord commit `213cfa1c1359e34c81ae9e33d65fbb156f8dfb1f`. PrivCord2 carries the same source tree and its project skills.

| Area | Existing implementation and constraints |
| --- | --- |
| Clients | Kotlin and Compose on Android via UniFFI. React and TypeScript in the Tauri desktop shell. The Rust engine owns current messaging state. TypeScript protocol vectors also exercise compatibility. |
| Native messaging | `privcord-engine` manages pairing, links, outboxes and per-recipient acknowledgments. `privcord-domain` defines identifiers, wire structures, size limits and BLE framing. JSON control frames and binary file frames serve separate paths. |
| Discovery and offline operation | PrivCord uses pairing cards, discovery on local networks, sealed signaling, and native BLE. WebRTC handles internet data links. Optional sealed relay delivery and per-peer outboxes support intermittent reachability. Open channels have a separate mesh path. See [BLE transport](BLE_TRANSPORT.md) and [channels](CHANNELS_AND_MESH.md). |
| Trust | Contacts pin the native identity. Secure channels handle peer authentication and key exchange. Native recovery and external identities need distinct storage and key lifecycles. Existing Nostr signaling carries native sealed data and does not make a BitChat Nostr conversation compatible. See [cryptography baseline](CRYPTO_BASELINE.md). |
| Media | The engine transfers files on supported direct links. Android records voice notes with the OS audio recorder and sends them using file transfer. Desktop uses browser media APIs and the existing composer file flow. Media and file support must be negotiated separately from text. |
| Storage | The Rust storage crate uses SQLCipher. The hosts supply platform key storage and file access. Android also retains legacy data import paths. External records should use protocol-scoped keys and a separate schema boundary so existing history can be opened unchanged. |
| Background and permissions | Android declares modern BLE scan, advertise and connect permissions, legacy Bluetooth/location permissions, foreground service types, notifications and microphone access. BLE use depends on permission, hardware support and the OS background state. Desktop web tests exercise the renderer. Native desktop BLE and platform credential paths require host validation. There is no PrivCord iOS host in this tree. |
| Existing evidence | Rust workspace tests cover engine, protocols and hosts. Native vectors exercise codecs. JavaScript unit tests cover the protocol and desktop renderer. CI defines Android unit tests, emulator startup and release builds. Existing [limitations](KNOWN_LIMITATIONS.md) and the [audit map](../AUDIT.md) record known constraints. This review maps security boundaries and leaves existing findings in their source documents. |
| Licensing and dependencies | Preserve distribution terms in [LICENSE](../LICENSE), third-party attribution and dependency policy in `deny.toml`. Review each upstream file and bundled dependency before importing code. Phase 1 adds no dependency. |

## Official BitChat implementations reviewed

| Platform | Source inspected | Licensing |
| --- | --- | --- |
| Apple | [v2.2.3, 465d963](https://github.com/permissionlesstech/bitchat/tree/465d963812bfa5b2ca6048054c06b1453ec6e45c) | Repository root Unlicense |
| Android | [v2.2.0, 20501fd](https://github.com/permissionlesstech/bitchat-android/tree/20501fdfe0d56c7705c377d4a263b01d8f38eeeb) | GPLv3 at the release commit |

- Android `AppConstants` defines the mesh GATT service `F47B5E2D-4A9E-4C5A-9B3F-8E1D2C3A4B5C` and characteristic `A1B2C3D4-E5F6-4A5B-8C9D-0E1F2A3B4C5D`. A BitChat discovery path needs its own service and lifecycle.
- Both `BinaryProtocol` implementations recognize 14-byte v1 and 16-byte v2 headers with big-endian lengths, an eight-byte sender ID, and optional fields. Transport decoding must account for padding, recipient and route fields, compression, signatures and fragments. Match behavior to versioned upstream fixtures.
- Message type `0x02` represents public text. Apple's public message handler checks freshness and validates an Ed25519 signature bound to the peer before presenting text. Signed public chat is visible to nearby listeners. Discovery and signed announcements are dependencies of bidirectional public chat.
- Android's `NoiseSession` uses `Noise_XX_25519_ChaChaPoly_SHA256`. Its Nostr protocol implements kind 1059 gift wrapping. Treat those as separate session and identity integrations, each with compatibility fixtures and an independent rollout decision.

## Implementation sequence

1. Define protocol-scoped addresses, a normalized envelope and the adapter boundary. Compute conversation capabilities from runtime and peer support. Require explicit opt-in and a route that satisfies the requested protection. Leave the native engine's send and storage paths in place while external support develops.
2. Bring up the BitChat service on Android with an isolated identity. Use released upstream builds to verify announcements, signatures, public text and framing on two Android phones and then against iOS. Scope initial capabilities to verified behavior and enforce bounded parsing before allocating data.
3. Validate authenticated private sessions through established Noise implementations and official client fixtures. Extend to routing, deduplication and relay recovery only after the direct two-device exchange works.
4. Verify internet compatibility independently. Use the PRD's release gates for battery, offline reliability, abuse controls, accessibility and platform coverage. Keep automatic bridging out of the initial release.

## Validation

Cloud baseline from Node 24.22.3 includes 171 protocol tests and 316 desktop tests passed, with 11 skipped across both suites. The desktop type check and renderer build passed. Vite served the entry document and loads the renderer modules on port 1420. This measurement covers the Linux cloud renderer and unit test workload.

For the hardware matrix, record official app versions, phone models, OS versions, permission state and test direction. Test Android-to-Android and Android-to-iOS with Internet disabled and Bluetooth enabled, then repeat after disconnect, re-enable and background transitions. Verify discovery and signed public text in both directions. Record unsupported capabilities separately. Collect latency and battery observations from the same scenarios before setting a production baseline. This cloud machine has no attached mobile devices.

Android v2.2.0 and the reviewed main commit differ in packet validation, payload limits, compression, Noise sessions and Nostr relay behavior. Record fixture provenance by release and run the public-message exchange against both supported client platforms before advertising compatibility.

## Phase 1 foundation

`privcord_domain::interoperability` defines protocol-scoped identities and a normalized message envelope. The envelope represents unavailable delivery, security, transport and timestamps explicitly. `privcord_engine::interoperability::ProtocolManager` owns external adapter lifecycle and routes an operation to the selected protocol. Registration starts disabled. Sending plaintext to a public room requires the caller to select public protection. Sending to a peer requires end-to-end encryption and current private-text support. Accepted sends carry no implicit receipt.

The BitChat public adapter registers with this manager and receives an external signing identity and a BLE transport from its host. It publishes signed announcements and public text and delivers verified packets as BitChat messages in the nearby room. The platform owns GATT discovery, framing and key persistence. Open the separate foreground BitChat room through Chats → BitChat → Open Nearby BitChat. The external Nostr adapter and hardware exchange remain implementation work.

BitChat connections in PrivCord currently support text and receipts. Files sent from the official app are not imported. The BLE reader can drain oversized media frames up to the official size limit without allocating a media buffer or closing the text stream. Android also buffers notifications that arrive before the GATT subscription callback and slows retries after a failed outgoing link. Verify those changes with official clients on physical phones.

## Official BitChat compatibility

The reference is the official BitChat source at [18cfe41](https://github.com/permissionlesstech/bitchat/tree/18cfe41e06418dd5aec1818c29a17c765a8dd5de). Android **Chats** opens on **PrivCord**. Saved BitChat contacts and Nearby BitChat are in the **BitChat** tab. **Matrix** has its own tab. Search keeps results within the selected network. Desktop has separate views and points to Android for BitChat. Matrix shows **Coming soon**.

| Official BitChat feature | PrivCord status and acceptance |
| --- | --- |
| Nearby public chat, private text, and receipts | Android adapter and simulated exchange. Verify discovery, both message directions, delivery receipts, and reconnect with official Android and iOS clients. |
| Private groups | The Rust codec matches the official encrypted group-text payload. For modern signed invites and roster updates it checks the sender against the authenticated peer and the current admin roster, then uses the verified roster for message signatures. Invite transport, persistent group and removal state, routing, and chat UI remain open. Verify membership changes and delivery with at least three clients. [Group protocol](https://github.com/permissionlesstech/bitchat/blob/18cfe41e06418dd5aec1818c29a17c765a8dd5de/bitchat/Services/Groups/GroupProtocol.swift) |
| Photos, files and voice notes | Implement authenticated private media over Bluetooth and compatible encrypted remote media. Check file integrity, sizes, cancellation, and capability changes across reconnects. [Media migration](https://github.com/permissionlesstech/bitchat/blob/18cfe41e06418dd5aec1818c29a17c765a8dd5de/docs/PRIVATE-MEDIA-MIGRATION.md) |
| Bluetooth mesh, Nostr, Tor and courier delivery | The current adapter handles a direct route and recognizes bounded directed packets. Complete mesh forwarding, routed Nostr fallback and courier recovery, and verify Tor egress on compatible deployments. |
| Location channels and Crew | PrivCord has its own coarse location channels. Verify BitChat’s geohash rooms as a separate Nostr route and test Crew’s opt-in sharing and expiry. |
| Other official features | Track push-to-talk, device linking and recovery, background delivery, emergency erase, commands, wireless extensions and optional wallet interoperability separately by platform. [Official feature list](https://github.com/permissionlesstech/bitchat/blob/18cfe41e06418dd5aec1818c29a17c765a8dd5de/README.md#features) |

### BitChat group-text payload

The Rust codec reads and writes the payload for packet type `0x25`. It binds the group ID and epoch to the encrypted payload, requires the official v1 and v2 Ed25519 signatures, and checks the message signer against the caller’s authenticated roster. It accepts text within the current 4 KiB BitChat payload limit. Tests compare both directions with an independent Python Ed25519 and ChaCha20-Poly1305 fixture based on the pinned Swift wire format. They reject another group or epoch, a missing roster entry, malformed data, and an altered nickname.

Group state verification accepts the modern BitChat signature that binds the creator and routing map, in addition to the compatibility signature. It checks the local identity on invites and pins the original creator and previous admin roster for updates. It rejects older epochs, jumps beyond the official bound, and replayed keys. Concurrent updates at the same epoch use the official key ordering. A verified removal returns a tombstone epoch without exposing the replacement key. Tests use independent v1- and v2-compatibility signatures paired with the v3 signature. Older group state without v3 verification remains outside the supported profile.

The group service still needs to connect this verifier to authenticated invite delivery, store accepted rosters and removal tombstones, and expire and deduplicate messages before exposing group chat in PrivCord.

## Signed BitChat public wire profile

The Rust implementation reads signed BitChat v1 and v2 public announcement and text packets. It accepts raw DEFLATE and zlib-wrapped receive payloads with a 4,096-byte decoded limit and checks the original wire bytes when verifying signatures. It independently implements the wire behavior documented by Android v2.2.0 and uses the existing `ring` library for Ed25519. It emits v1 public packets with a caller-supplied external signing key. Outgoing text is capped at 99 UTF-8 bytes for this profile. The tests use synthetic signed packets and check the v2 layout against the format described by the release. The compression fixtures cover both formats, incomplete streams, incorrect lengths, trailing bytes and changed signatures. No upstream source or app assets are bundled.

An announcement binds the wire peer ID and advertised signing key to the message signature. A verified announcement authenticates the packet and leaves personal identity verification to the user. Text must verify against the selected peer's signing key. The codec checks packet length, padding, UTF-8, and a ten-minute timestamp window. Recipient-specific and source-routed packets use the separate directed receive path.

The receive session pins up to 256 announced peer keys and tracks up to 4,096 recent verified text signatures. Duplicate copies with different relay TTLs are discarded, and a new signing key cannot silently replace a pinned one within the session. Receive state is local to the session. The Android host uses a dedicated Keystore slot. Exchange with unmodified BitChat on physical devices remains a release gate.

The integration test runs two opt-in BitChat adapters over an in-memory packet link. It covers bidirectional public text with the real signatures, duplicate suppression, two distinct sends within one millisecond, protocol scope and rejection of an unsupported protection mode. Physical BLE and official-client exchange still require device tests.

Android can open a separate BitChat session through UniFFI. Its key store encrypts the X25519 private key and Ed25519 seed with a dedicated Android Keystore alias. Rust derives the public key using the established X25519 library. A saved identity that cannot be read prevents the session from opening. Emergency erase removes its key, its ciphertext, and the saved-peer list. Nearby BitChat announces your PrivCord display name, or Anonymous when you have no display name. Android saves the peer IDs and nicknames of private conversations in a separate sealed local list. Saved BitChat peers appear in the BitChat tab with a Bluetooth icon. Tapping a peer opens the private conversation and starts foreground discovery when Bluetooth is available. Saved peers stay visible offline, and sending waits for their live Bluetooth route. A new session starts disabled. When enabled, the host feeds complete packets to a bounded receive queue, polls verified public messages and drains outbound packets. Disabling clears the Rust queues and receive state. Test exchanges with official clients remain release gates.

The BitChat session also accepts ordered BLE characteristic values through a per-link stream. It assembles split frames, separates coalesced frames, and removes wire padding before verification. It caps the session at eight streams and 64 queued frames. Disconnect discards partial bytes, and malformed framing or queue pressure closes admission on that stream. Android registers BitChat’s write-and-notify service in a separate radio instance. Native mesh keeps its separate service and framing. BitChat traffic reaches only the opt-in Nearby BitChat room, requires compatible Bluetooth settings, and ends when the room closes or the app goes into the background. Private Network, Tor, Internet Only and Battery Saver disable this public room. The Android host strips optional padding and uses complete type 0x20 BitChat fragments when a packet exceeds the negotiated GATT value size. It queues each packet or its full fragment set on the selected link. The wire format requires room for the fragment headers. Public reassembly keeps each connection separate so a fragmented signed announcement can establish a return route. Directed packets retain their original recipient and Noise payload. Each receive session allows 16 live assemblies, up to 32 fragments per assembly, and a 30-second assembly window. Completed packets still require a verified signature and matching sender, timestamp, and message type. A simulated 72-byte GATT link passes peer discovery, bidirectional private text, encrypted receipts and reconnect. Official-client results still require physical radios.

To exercise the experimental room on current Android builds, choose **Chats → BitChat → Open Nearby BitChat**, then **Join nearby room**. The room explains when connection settings block joining. On v0.1.3, the entry is under **Public channels → Nearby BitChat** and is hidden when current settings block public Bluetooth. Grant Nearby Devices permission when prompted, then join. With Internet disabled and Bluetooth re-enabled, open the public room in unmodified BitChat on a second phone, record both app and OS versions, and exchange short public messages in both directions. Repeat with the release builds for Android and iOS. Confirm that closing or backgrounding PrivCord disconnects its BitChat radio and that restrictive modes prevent a new join. Report the negotiated MTU and radio state for any failed transfer. No official-client radio exchange has been verified yet.


## Private BitChat transport

The Rust codec uses the `snow` implementation of Noise XX with the BitChat X25519, ChaChaPoly, and SHA-256 profile. It checks the remote static key against the verified public announcement before exposing either endpoint’s private transport. It rejects replayed or expired packets, permits bounded reordering, and reads and writes the private text fields inside the authenticated ciphertext. Local tests cover both directions, key mismatches, changed ciphertext, and duplicate nonces. A separate JVM reference test exchanged encrypted TLV text with the Noise Java sources used by official Android v2.2.0, with PrivCord acting as both initiator and responder. The engine routes private handshakes and ciphertext to one verified peer, with a separate public broadcast path. A host can opt into private messaging through the Rust FFI, which associates verified announcements with active BLE connections. Directed packets carry the selected link ID, and disconnecting that link discards its queued packets. A replacement link starts a fresh session. Directed type 0x20 fragments use a separate, bounded buffer tied to the current peer route. Reassembled Noise packets must match the sender, recipient, route, type and timestamp before authentication. The receiver accepts v2 source routes of up to seven distinct intermediate IDs for packets addressed to the local peer. The original route bytes stay in the outer signature preimage. Forwarding remains under development. Newer peers can exchange the BitChat peer-state payload inside Noise to bind the Ed25519 signing key to the authenticated session. A conflicting key ends that session. The Android reference sends optional outer Ed25519 signatures on its Noise packets. PrivCord verifies them against the pinned announcement key when present and authenticates private content inside Noise. Current Android source uses the opt-in session. Open **Chats → BitChat → Open Nearby BitChat**, join with Bluetooth enabled, then choose a peer under **Private messages**. The inbox shows the nickname from the signed announcement and the full BitChat ID. Use the ID to distinguish peers with the same nickname. Drafts and incoming messages are scoped to the selected conversation. Outgoing private bubbles show Queued until an authenticated delivery acknowledgment for the same message and peer arrives. PrivCord sends BitChat’s encrypted delivered acknowledgment after it accepts an incoming private text. The session tracks up to 100 pending acknowledgments per peer. The interface also shows unread private messages and whether each peer is nearby. The signed Android v0.1.10 test build includes this private inbox. Physical-device compatibility is still pending. [Test prerelease](https://github.com/raiden6767/PrivCord2/releases/tag/test-e8a43ab)

For hardware acceptance, record the source commit, APK signature and OS and client versions. Use an official BitChat Android client for one run and an official iOS client for another. Disable Internet access while keeping Bluetooth on.

1. Verify both clients discover each other and record the displayed peer IDs.
2. Send distinct short private texts in each direction. Open the peer's private conversation on the recipient and check that the texts appear there and the sender shows delivery. Check the public room and a third nearby peer for those texts.
3. Disconnect Bluetooth while the screens are open. Reconnect and exchange new private messages. Confirm that the selected peer ID stays the same across the reconnect.
4. Background PrivCord and enable a restrictive network profile. Confirm the BitChat session stops and the app prevents joining under that profile.

## External BitChat private messages over Nostr

The optional `external-nostr` Rust feature implements private text envelopes for the official
Android v2.2.0 wire format. It uses the Nostr SDK for NIP-44 and NIP-59 and carries the BitChat
private text packet inside a NIP-17 rumor. The adapter binds each configured BitChat peer ID to a
Nostr public key, checks the signed envelopes and recipient, and deduplicates incoming rumors by ID.
In-memory transport tests cover delivery between configured contacts and rejection of replays and
unknown senders. A host relay connection, separate credential storage and tests against official
clients are required before users can enable the route. BitChat geohash channels are a separate
interop feature. See [PrivCord location channels](CHANNELS_AND_MESH.md#location-channels) for the
native room and WebRTC path.
