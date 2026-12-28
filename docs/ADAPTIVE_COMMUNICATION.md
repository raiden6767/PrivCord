# Adaptive communication

## Architecture audit

The baseline is PrivCord2 commit `eeeeed7`, compared with PrivCord main at `213cfa1`. PRD 001 provides protocol-scoped identities and an adapter boundary. Native communication still uses the Rust engine. BitChat and Nostr messaging adapters remain separate work. Nostr signaling transports sealed native envelopes.

| Route | Current hosts and constraints |
| --- | --- |
| BLE | Android and builds with the desktop BLE bridge. Hardware and permissions decide availability. A paired-contact link authenticates inside the Rust engine. |
| LAN | Android and native desktop discover other linked devices on the same account. Their direct links authenticate inside the engine. LAN does not advertise arbitrary nearby contacts. |
| WebRTC | Android and native desktop renderer. Uses signaling and can use direct ICE or TURN according to transport and privacy policy. |
| Relay outbox | Existing encrypted relay delivery when opted in. Native ACKs determine delivery. |
| BLE channel mesh | Existing opt-in native public channel transport. It does not make arbitrary private conversations routed BLE sessions. |
| Wi-Fi Direct, Wi-Fi Aware, LoRa, USB and SMS | No verified adapters in this checkout. iOS has no native host in the tree. |

`privcord-ports::Transport` is the existing engine boundary. The engine owns persistent outboxes, ACKs, deduplication, reconnect scheduling and the native authentication handshake. Platform hosts own discovery, permission handling and channel lifetimes. Keep this division so a route change uses a new authenticated link and leaves queued message identity intact.

Physical baseline testing needs Bluetooth-capable phones, a local Wi-Fi network and mobile data. Android background policy depends on runtime permissions, foreground service state and device power management. Compare battery usage, delivery rate and switch recovery against the same build and workload on each device. Cloud tests can validate native behavior and policy without establishing hardware performance.

## Route policy

Offline only permits paired Bluetooth links and same-account LAN discovery. It suspends WebRTC, relay signaling and relay outbox delivery. The existing Bluetooth-only preference remains radio-only. Internet only disables BLE, the Android Bluetooth mesh and dedicated LAN discovery. Tor continues to exclude the direct LAN and WebRTC paths. Automatic keeps existing authenticated routes and retries when a route goes down.

Rolling back this change requires selecting Automatic or Bluetooth only before using a build that predates Offline only. Stored messages and identities use the existing schema. Hardware validation, additional network adapters, measured transport scoring and emergency functionality remain outside the verified scope of this implementation.

Desktop and Android close the competing transport when dedicated LAN takes over. A failed desktop LAN write is reported to the engine while that session is still registered, so the same authenticated frame cannot be forwarded over a different socket. The next session starts its own handshake and drains the existing outbox.

The desktop integration test uses two real Rust engines with in-memory transports. It pauses an active WebRTC session, queues a message, then asserts one delivery and an acknowledgment after a Bluetooth session is established. A loopback WebSocket test covers native relay shutdown and restart. Run the Android unit suite and the physical-device matrix before release.

## Battery saver

Battery saver uses the existing idle policy to slow the engine when there is no pending delivery or file transfer. When relays are available, it saves direct connection attempts for focused conversations and queued work. It pauses automatic Bluetooth discovery and Android mesh participation while keeping manual Bluetooth, same-account LAN, and internet messaging available. Leaving the mode restores automatic discovery and the saved mesh preference. Existing direct Bluetooth sessions remain usable.

Desktop sends a cancellation request for an automatic scan already in progress. A driver can take until its scan timeout to release the radio. The runtime rejects any late result from the canceled attempt. Battery use still needs to be measured on physical devices before setting a device-specific budget. Set Automatic before reverting to a build that predates this mode.
