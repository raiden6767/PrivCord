# Distributed network infrastructure

## Phase 0 audit

The baseline is PrivCord2 main at `eeeeed7`, with the original PrivCord source at `213cfa1`. PRD 001 added a protocol adapter boundary. The native engine still carries production messaging. Live BitChat and external Nostr messaging adapters remain pending. The offline transport, delivery recovery, outbox capacity and Battery Saver work landed on `main` in the [Master PRD integration](https://github.com/raiden6767/PrivCord2/commit/7318341d230cc8298850c6dcc48f4949ada5a221).

| Dependency | Classification | What works today |
| --- | --- | --- |
| Local native engine and keys | Essential | Rust owns pinned identities, authenticated sessions, delivery receipts and retries. Android and desktop hold identity secrets through platform storage. |
| WebRTC | Replaceable | Direct data channels use ICE. Manual codes can establish a connection without signaling relays. Native LAN and BLE offer local paths on supported devices. |
| Discovery and signaling | Replaceable | Default Nostr relays and configurable PrivCord relays carry sealed signaling. Multiple endpoints can be configured. Contact cards and authenticated LAN discovery support local setup. |
| Legacy Node relay | Redundant | The Rust `privcord-server` serves the native relay protocol. The original implementation survives in history. |
| STUN and TURN | Replaceable | STUN helps discover public addresses. TURN is useful on restrictive networks. Operators can supply PrivCord TURN or a compatible server. |
| Relay mailboxes | Optional | The native server can retain opaque envelopes in bounded persistent storage. The sender's retransmit queue remains local. Existing relays have separate limits and lifetimes. |
| Push wakeups | Platform-imposed for background push, optional for messaging | Android can use UnifiedPush with a compatible distributor. Direct messaging does not require a push provider. Background delivery depends on the platform. |
| Storage | Essential for persistence | Clients use SQLCipher. Server storage uses local files or redb depending on the role and configuration. Managed storage is not required. |
| Public hosting, DNS and TLS | Replaceable | An operator with a reachable host can run the binary or container from the deployment guide. Public endpoints generally need DNS and TLS. Infrastructure cost depends on hosting, disk and egress. No actual operator billing was supplied. |

The server already has a persistent key separate from messaging identities, proof of possession, operator trust roots, vouches, revocation records, authenticated admin access and traffic, disk and connection limits. Access tokens authorize use where configured. A valid server signature identifies the signer. It says nothing about operator trust, network reachability or privacy guarantees. Relays can see traffic metadata and may withhold messages. See [metadata audit](../METADATA_AUDIT.md), [deployment](DEPLOYMENT.md) and [server benchmarks](SERVER_BENCHMARKS.md).

Existing tests cover native routing, relay reconnects, real loopback transport, mailbox storage, quotas, operator trust and TURN. The published benchmarks measure a shared test container. They do not establish hosted cost, independent multi-operator reliability or phone battery consumption.

## Phase 1 signed node capabilities

Use `GET /identity/capabilities?nonce=<hex>` at a configured server. Generate a fresh challenge and verify the response against the server key pinned through an independent trust decision. The version 1 record reports native relay, mailbox, Nostr and TURN support plus whether the native server requires a token. The signature covers every reported flag and the challenge. The endpoint returns no credentials, client identifiers or operator identity. The existing discovery and identity endpoints stay available.

For interoperability, the context passed to the existing scoped server proof is `node-capabilities-v1:R:M:N:T:A`. Each letter is replaced with `0` or `1` for the corresponding field in order: relay, mailbox, nostr, turn and requires_token. The proof uses the existing `privcord-prove-for-v1` signing format with the server public key, context and nonce. Unknown versions, mismatched challenges, unknown fields and mismatched pinned keys fail verification. A mailbox claim requires a native relay.

The native server exposes this endpoint for operator inspection and configured clients. Client bootstrap discovery, node selection, independent operator failover drills and network isolation still need implementation or verification. Key storage, data files and existing endpoints use the same formats.

Operators can check a configured node from the CLI with its separately obtained public key.

```sh
privcord-server inspect-node https://relay.example.org --key "$PINNED_SERVER_KEY"
```

The command reads a response of up to 4 KiB from the supplied endpoint and declines redirects. It exits unsuccessfully for an unreachable node, an invalid response or a mismatch. A successful result is an authenticated inventory, with service health and actual delivery verified separately.

Capability probes use the existing blocked-address policy and a separate bounded request budget. The server tracks at most 1,024 address groups each minute and admits up to 30 probes per group during that window. Over-budget requests receive HTTP 429.

## Verified discovery in the apps

The saved-server flow reads the capability version advertised by the node, proves the server key using the existing pin, then verifies a fresh capability response before sending a token or accepting its native relay and TURN roles. A verified TURN role uses the existing same-origin `/turn` endpoint. Servers that predate capability proofs retain the existing identity-only discovery path. The apps save a requirement for signed capabilities once a proof is verified, so a later refresh or restart cannot fall back to unsigned roles for that server. A first connection still relies on the existing first-use identity and HTTPS policy.

If proof validation fails, the server is removed from effective routing while other configured sources remain eligible. Protocol compatibility with an older server is independent of the operator's trust in that server. Automatic public bootstrap discovery and independent-provider outage drills remain pending.

Keep capability support enabled when rolling back a deployment used by clients that already require signed proofs. An older server binary can still read the same data files, but those clients will remove that server from effective routing until it can prove its capabilities again.

The desktop native signaling integration test exercises a controlled relay shutdown. It runs two real PrivCord server instances on loopback with separate storage, confirms delivery through both, shuts down one, and verifies that a new sealed message reaches a recipient using the remaining relay. Both app hosts have both routes configured before the shutdown. The test models a single infrastructure failure on one machine.

The apps check up to four configured server origins independently. Each completed check updates routing immediately, including when a different origin is still waiting on DNS or a timeout. Desktop refreshes its configured sources when the browser comes back online. Android retries failed discovery when the default network changes or regains internet validation.

## Provisioning pinned bootstrap servers

Operators can use the server's public identity key to create a bootstrap link after verifying the HTTPS endpoint.

```sh
privcord-server inspect-node https://relay.example.org --key "$PINNED_SERVER_KEY" --bootstrap-link
```

Share the resulting HTTPS link through a channel that recipients already trust for provisioning. Recipients paste it into **Settings → Network → Use my server**. The fragment carries the public key and stays on the device. Send any required access token separately. The client checks the supplied pin and requires signed capabilities on its first connection. It rejects a link that conflicts with a saved pin. For multiple sources, provide one link per independently operated server. The apps check saved sources independently on startup and periodically afterward.

A loopback HTTPS smoke test used a temporary test CA, verified the live server's certificate and pinned key, and produced the expected bootstrap link. Desktop discovery tests also verify that a bootstrap link supplies the pin before contact and that the fragment stays out of request URLs.

## Architecture and trust boundaries

The native engine keeps its existing direct WebRTC, LAN and Bluetooth paths. Direct connections use authenticated peers. Independently managed PrivCord nodes can provide native signaling, sealed mailbox storage and TURN; the app overlays verified roles onto its configured network. Existing HTTP, WebSocket and WebRTC interfaces already span Android, desktop and the server. A separate QUIC or libp2p network would still need cross-platform integration, operator provisioning and relay privacy controls. The first discovery slice uses configured HTTPS origins and pins with the existing signed identity protocol. Trusted-peer exchange, multicast discovery and DHT membership need a design that avoids publishing private peer identifiers and admitting unknown infrastructure.

Pins authenticate the node holding the signing key. TLS still protects the HTTPS and secure WebSocket connections. Operator trust, actual service availability and authorization to store or forward traffic are separate decisions. A first-use connection without a provisioned pin relies on the address and its HTTPS transport. An operator can observe traffic metadata and can drop, delay or refuse delivery. Selecting several independently provisioned nodes reduces dependence on any single one. Configured nodes and existing defaults may still contact public infrastructure. Private network isolation and adversarial discovery resistance need further validation before treating the feature as a private network.

## Operator cost inputs

Relay egress scales with the bytes served and the number of copies sent. Mailbox storage scales with accepted bytes per day and retention, up to configured quotas, plus storage and backup overhead. For example, 1 Mbit/s of continuous billed egress transfers about 324 GB over 30 days before provider rounding. Hosting, domain registration, backups, monitoring, electricity and administration vary by deployment. TLS certificates and the optional Android push distributor can be self-hosted or sourced separately. Existing single-host throughput benchmarks can inform machine sizing. Actual bills and cross-provider measurements remain outstanding.

## Private relay admission

Set `server.private_network_id` to a stable, lowercase network identifier and provision a different high-entropy membership token for each member. Keep tokens secure and independent across networks. Start each private relay with a new data directory and make backups from that scope. The server records the scope in the directory under the startup lock. It refuses to open the directory as a public relay or under a different network ID, including after a restore.

The private relay accepts the native WebSocket at a configured origin. Members present one `X-PrivCord-Network` header and one `Authorization: Bearer` header. The ID identifies the scope. The token authorizes the member. The plaintext listener must bind to loopback. Use the server's HTTPS listener or a trusted TLS-terminating proxy for remote members. Remove a member's token from the config and restart the relay to revoke it. The service requires static membership, disables incompatible roles by rejecting their configuration, and leaves only its lookup and proof endpoints available for unauthenticated discovery. Node identification and membership admission are separate checks.

This server configuration is the operator-side admission boundary. Public relays reject requests carrying a private network scope header. Switching the desktop to Private Network shuts down a public relay socket even during a pending WebSocket upgrade. An operating system DNS lookup or TCP dial already underway can finish, but the canceled attempt cannot proceed to a WebSocket upgrade. Standard app discovery rejects a relay marked with a private network ID before sending a token and removes a previously learned route if the relay changes to private. The app Private Network profile, pinned provisioning for private relay membership, and cross-network client routing checks remain under development.

A private relay signs its network ID and native roles in a version 2 capability proof. The proof uses the context `node-capabilities-v2:R:M:N:T:A:NETWORK_ID` with the same flag order as version 1. Public nodes continue to issue version 1 proofs. To verify a private relay, obtain the expected network ID and server pin through a trusted channel, then run:

```sh
privcord-server inspect-node https://relay.example.org --key "$PINNED_SERVER_KEY" --private-network orchard
```

The check sends no membership token. It rejects a mismatched scope, a public proof, or a private proof advertising incompatible roles. Use HTTPS for remote checks. Plain HTTP is accepted for literal loopback addresses in local tests.

The Android and desktop provisioning checks accept a pinned HTTPS address and a separately supplied network ID. They generate a fresh challenge, stop reading proof bodies above 4 KiB, refuse redirects and malformed UTF-8, and send no membership token. A successful check provides the verified origin, pin, network ID and a versioned local profile namespace. The namespace derives from the signed network ID and the independently pinned bootstrap key, so unrelated operators can use the same network name without sharing a namespace. Fresh capability challenges for the same network and key produce the same namespace. Keep the original bootstrap key as the profile anchor when adding other eligible relays. A new anchor needs an explicit migration. The namespace is a local storage identifier. Relay membership still requires its own credential and a verified route. The shared native engine can open a provisioned profile offline. Its database lives under `private-profiles` in the app data directory and SQLCipher uses a separate key requested through the namespace-specific secure-store callback. The identity and queued messages stay in their own scope across restarts. If an existing database key is missing or incorrect, startup fails with the database file in place. The Android and desktop diagnostics create two temporary profiles through their OS credential stores. Each diagnostic reopens both profiles and checks that the queued message stays with its original profile. Desktop private credentials use a separate Keyring service.

The shared engine also exposes a relay-only start. It verifies the signed anchor proof before opening the profile, uses the same database and outbox as offline mode, and sends subscription and publication callbacks with the verified namespace. It accepts relay input only for that namespace and rejects ordinary signaling, direct links, mesh packets, and public-channel joins and sends. An engine integration test reopened an offline queue, sent it through an in-memory relay adapter, and accepted the encrypted delivery receipt only on the scoped entry point. Stored relay sending still depends on the profile’s store-and-forward setting. The Android relay adapter revalidates the HTTPS origin, signed network and anchor pin before each WebSocket upgrade. The proof request carries no membership credential. The adapter disables redirects and automatic retries, then adds the network ID and bearer token only to the matching origin. It requires a fresh proof when the native relay client reconnects and never loads public relay settings. If the profile or Tor policy changes during verification, it cancels the credential handoff. A JVM test used a local HTTPS server to check repeat challenges, wrong pins, oversized and malformed proofs, redirects, and a profile switch during verification. A separate loopback smoke test ran two Kotlin-hosted native engines against the actual PrivCord relay with TLS and static membership. Both sent and received text and confirmed delivery receipts before and after disconnecting and reconnecting. Queued messages drained after reconnect. Android stores membership tokens encrypted under a separate Android Keystore key for each profile. The profile namespace and canonical HTTPS origin are authenticated with the ciphertext, so copying a record to a different scope or origin cannot make it usable there. A missing or unreadable key prevents credential use without replacing the record. Tokens can be changed or removed per origin, and emergency erase removes membership keys and records. Android also has an encrypted catalog for verified relay metadata and the selected profile. Provisioning checks the relay over HTTPS before saving it and leaves the selection alone. A profile can be selected only when its stored credential can be opened. The catalog uses a separate Keystore key and a single atomic record for the profiles and selection. It preserves the signed enrollment proof so the selected private engine can open and queue messages while the relay is unreachable. Startup verifies that the saved proof derives the same namespace. Live connections still perform fresh verification. An older catalog without enrollment evidence can open its profile offline and can refresh the proof by provisioning the same origin again. An unreadable record is reported as unavailable, and emergency erase removes it along with membership credentials. The Android app host now reads this selection before opening an engine or starting public discovery. It opens a private database only when Private Network mode and the saved selection agree. Unreadable and mismatched selections stop chat startup. The scoped socket follows connectivity and Tor changes. Public server discovery, automatic backups and quick replies are disabled for the private engine. On Android, open **Settings → Private networks** and enter the pinned HTTPS link, network ID and token from your relay operator. Verification uses the current Tor setting. Select **Switch** to close the current engine and open the new profile. **Return to public account** restores the saved public transport settings. The profile controls also open from onboarding and the startup error screen. A mismatch after an interrupted switch stops chat startup until a user selects a profile again. Desktop still needs a matching socket adapter and membership store.

## Self-hosted relay shutdown and restart

Unix service managers can stop `privcord-server serve` with SIGTERM. The server follows the same shutdown path as Ctrl+C and closes its relay storage before the process exits.

A Linux x86-64 smoke test ran two separate server processes with loopback listeners and separate data directories. It used a debug build in a container with a four-CPU quota, with mailbox storage enabled and Nostr, TURN and administration disabled. The operator CLI verified each node with its own pin and rejected the first node's pin at the second. After the first process exited successfully on SIGTERM, the second still verified. The restarted process verified with its original pin.

In that single run the initial health checks passed after 47 ms and 45 ms, and the restarted process passed after 22 ms. Resident memory sampled after the probes was about 22.6 MiB and 22.1 MiB per process. These are loopback, low-load measurements. Hosted costs, public network availability and long-duration behavior require separate measurements.
