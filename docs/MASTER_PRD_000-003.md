# PrivCord — Master PRD 000–003
## Integration, interoperability, adaptive communication, distributed infrastructure and production hardening

**Version:** 2.0 | **Date:** 20 December 2026 | **Priority:** P0 | **Status:** Proposed execution specification
**Target:** raiden6767/PrivCord2 (confirm current target before implementation)
**Reference:** raiden6767/PrivCord and PrivCord_PRD_001-003_Audit.md
**Audience:** OpenCode, Codex, Claude Code and human maintainers

## 1. Mission and scope

Complete the original PRDs 001–003 as one integrated, secure, working product. Begin with PRD 000 (baseline audit, repository consolidation and stabilization). Do not merely add abstractions, settings, mock adapters or documentation. Deliver working, tested native and external communication paths, while preserving PrivCord's native identity, cryptography, architecture and existing features.

The result must allow a PrivCord user to communicate natively, exchange supported messages with unmodified BitChat users, automatically select an eligible secure communication path, and use independently operated infrastructure where available. No single central infrastructure operator should be mandatory for supported local workflows. No claim of communication without an available route, anonymity, or equal feature support across protocols.

This document supersedes conflicting implementation directives in the original three PRDs. It does not remove existing product features. It separates minimum release scope from research and experimental extensions. PRDs 004–008 are not part of this milestone except security hardening necessary for safe release.

## 2. Audit snapshot and technical starting point

These are historical findings, not assertions about the current HEAD. Recheck every one before editing:
- PrivCord main at 41e4fc3f8badb1f4f899bc5af44d6c02e36a63ad; PrivCord2 main at eeeeed7df6c7eaf34f74a8e03d562e7c95fc198c.
- PrivCord2 was designated as the implementation checkout in its AGENTS.md. Original PrivCord continued to receive native changes.
- PRD 001: protocol-scoped model and ProtocolManager present; real BitChat/Nostr adapters, key storage, runtime registration, packet fixtures and UI integration not demonstrated.
- PRD 002: native engine already owns queue/ACK/deduplication; transport-mode, retry and bounded outbox changes on separate branches.
- PRD 003: existing Rust self-hostable relay, Nostr relay, TURN/STUN and optional mailbox; new signed capabilities, verified discovery, failover and pinned bootstrap work on branches.
- Older parsers may interpret the new OFFLINE_ONLY mode as AUTOMATIC. Treat this as a privacy migration risk; no actual leak established.
- Pinned servers are not equivalent to isolated networks: default public signaling can remain in configuration.
- Check Rust/Kotlin/TypeScript store-and-forward defaults and all effective host paths.
- Local audit: 11 targeted tests passed, including reproductions of limitations. Full local suites blocked; several historical CI jobs succeeded, older offline branch failed Android dependency resolution for Kotlin Compose 2.5.0. Some distributed branch CI still running. No physical BitChat interoperability or radio/battery validation established.

Audit references:
- https://github.com/raiden6767/PrivCord2
- https://github.com/raiden6767/PrivCord
- https://github.com/permissionlesstech/bitchat-android
- https://github.com/permissionlesstech/bitchat

## 3. PRD 000 — Audit, consolidation and stabilization (release blocking)

### 3.1 Establish authoritative baseline
1. Read AGENTS.md, project conventions, original PRDs, current issue/PR history, known limitations and audit documents.
2. Identify the active checkout, HEAD SHA, default branch, in-flight PRs, dirty worktrees, release tags and actual supported platforms.
3. Compare PrivCord2 with original PrivCord, including changes since the import baseline. Identify fixes that must be ported; avoid overwriting native functionality or diverging schemas and releases.
4. Classify every original requirement and finding: implemented/merged, implemented/unmerged, incomplete, missing, failed, untested, deferred or blocked, with file/commit/test evidence. Do not duplicate completed work.
5. Capture baseline build/test results, binary versions, queue semantics, live network dependencies, threat model, licensing/dependency inventory and performance measurements where possible.

### 3.2 Integrate relevant branches
Investigate the following historical branches and their actual ancestry, merge state and latest successors:
- adaptive/offline-transport
- adaptive/battery-saver
- adaptive/delivery-recovery
- adaptive/outbox-capacity
- distributed/node-capabilities
- distributed/verified-discovery
- distributed/discovery-failover
- distributed/pinned-bootstrap

Do not blindly merge all eight: some are cumulative and overlap. Use the latest compatible changes per workstream, reconcile duplicate/conflicting edits and test the combined tree. Preserve history, native cryptography, schema migrations, user preferences and existing feature flags. Review GitHub Actions results and failures at the exact head. Fix real dependency/build errors without disabling failing jobs or weakening checks.

Work on reviewable branches/PRs. No force-push, history rewrite, destructive reset, production release, secret changes or bypass of branch protection. Merge only authorized, reviewable changes after applicable gates pass. If live approval is required, record the blocker rather than circumventing it.

### 3.3 Baseline regression gates
Run existing Rust formatting, lint, workspace tests, feature combinations, shared protocol vectors and dependency checks; JS/TS typecheck, unit/integration tests and desktop build; Android unit, lint, APK and emulator/device smoke checks; existing fuzz and desktop-to-real-engine tests. Include Windows/Linux and platform-native hosts where supported. Preserve pairing, messages, public channels, groups, files, voice notes, notifications, sync, history, settings, backups, encryption and relay behavior where currently supported.

Record blocked toolchains, devices, permissions, network access and licensing constraints. Never claim a blocked check passed. Use reproducible CI when local dependencies are unavailable. Output a baseline report and ordered integration plan, then proceed incrementally.

## 4. Required architecture

    Shared PrivCord UI + local storage
                  |
         Conversation service
                  |
      Protocol-scoped routing boundary
          /                     \
    Native PrivCord         External adapters
    Rust engine             BitChat BLE / Nostr
          |                     |
    Native transports       Protocol-specific transports
          |                     |
    Direct links, relays, platform radios and services

Keep native Rust engine and Kotlin/Compose and Tauri/React hosts. Reuse existing engine/transport ports, not a second competing native messaging core. A protocol specifies identity, wire format, cryptography, message semantics and routing. A transport moves compatible data. A node provides infrastructure. These are independent layers; do not substitute one for another.

For each conversation, resolve protocol, verified remote identity, required protection, supported capabilities, and eligible transport/infrastructure. Any failure should be explicit. No implicit protocol bridging, plaintext fallback, identity linking, or rewriting of encrypted payloads. Share UI and normalized storage only above the cryptographic boundary. Coordinate BLE discovery, radio use, permissions, service lifecycle and resource budgets.

## 5. PRD 001 — Real universal interoperability

### 5.1 Native preservation and protocol manager
Extend the existing ProtocolManager rather than replace it. External adapters are opt-in and independently registered, started, stopped, restarted and monitored. Define typed protocol-scoped sender/destination and conversation IDs, versioned capability reports, security state, message acceptance versus delivery status, and explicit error states. Ensure the native runtime stays functional when an adapter fails, is disabled or removed. Integrate actual platform services, secure storage, inbox and settings. Do not register a mock as a production adapter.

Validate inbound adapter events against protocol identity, recipient and session/room; do not trust a self-reported E2EE label alone. Constrain payload sizes, receive batches, discovery data, fragments, decompressed sizes, queues and memory. Handle adapter failures without cross-protocol data exposure. Store only approved metadata and use secure platform-specific, protocol-scoped keys with distinct lifecycles. No automatic reuse of PrivCord recovery identity as an external key.

### 5.2 BitChat compatibility
PrivCord and BitChat use different wire formats, service identifiers, identity and encryption systems. Native P-256/ML-KEM and AES-GCM machinery must not be repurposed as a substitute for BitChat Noise. PrivCord's Nostr signaling traffic is not a generic Nostr private conversation.

Pin and inspect official Android/Apple source revisions and released builds. Historical inspected revisions: Android 2c5a68c5713bf25e9657c76921b0b82383844580; Apple 465d963812bfa5b2ca6048054c06b1453ec6e45c. Verify current protocol details, licensing per source/dependency, packet headers, framing, signature requirements, peer identifiers, advertisements, fragmentation, compression, replay protection, routing and version differences. Maintain a compatibility/version matrix and known-good upstream fixtures. Do not copy proprietary UI/assets, and retain required attribution for code reused under compatible terms.

Stage A — peer discovery and signed public text:
- Dedicated compatible GATT service/characteristic discovery and advertising; coordinate with native BLE without corrupting native links.
- Versioned codec, strict parser, peer announcements, freshness and signatures, deduplication, bounded fragmentation/reassembly, size/rate limits.
- Signed public text in both directions with official, unmodified BitChat; explicit public/non-private UI; verify authenticity without equating public visibility to privacy.

Stage B — authenticated private messages:
- Use established compatible Noise implementation and verified fixtures; match protocol variant and key binding, reject mismatched keys and altered handshakes.
- Authenticated session lifecycle, verification/fingerprint UI, replay protection, rotation/key change warnings, expiry and secure persistence.
- Every private send either uses verified compatible protection or fails/queues safely; never routes to a public room. No silent downgrade from native hybrid security. Present external conversation guarantees accurately, not as native PQ encryption.

Stage C — BitChat mesh rules:
- Version-compatible routing, duplicate suppression, bounded TTL/hop count, valid signed packets, controlled forwarding and reconnect.
- Optional and consent-driven relay participation. Public or private payloads remain in their own protocol. Test multi-hop using at least three real devices where possible.

Stage D — external internet interoperability:
- Implement independently verified BitChat-compatible Nostr private-message envelopes. Source-confirmed distinctions between standard gift-wrapped NIP-17/NIP-44/NIP-59 and legacy formats must be version-aware; do not infer current support from shared Nostr relay use.
- Separate identities, validated recipient and sender binding, signature/expiry/replay checks, reconnect, duplicate suppression, configurable eligible relays and clear metadata limitations. Use controlled local relays first. No unsupported legacy fallback that weakens required protection.

### 5.3 UX and feature negotiation
Single inbox; distinguish native and external conversations. Show protocol, available connection, public/private and verified/unverified state, accurate queued/sent/acknowledged/unknown statuses. Use protocol capability gating for calls, media, group messaging, edits, read receipts and other features. Hide unsupported controls; do not simulate unsupported delivery. Settings allow opt-in/out, manage external keys, privacy, permissions and diagnostics. Keep onboarding simple and advanced details optional.

### 5.4 Interoperability acceptance
Verified bidirectional discovery and supported text on actual Android phones with Internet disabled and BLE on, unmodified BitChat, official app/version recorded. Repeat for private messages only after verified encrypted sessions; test mismatched keys, malformed packets, duplicate delivery, out-of-range/reconnect, reboot, background, protocol toggles and simultaneous native conversations. Test official Apple build where hardware exists; report unsupported/untested platforms. Use real protocol vectors in CI; no simulated peer may be counted as an official-client compatibility result. No external capability marketed until demonstrated.

Future adapters: general Nostr, Matrix, XMPP, Meshtastic (requires compatible radio hardware), Briar, SimpleX and Session after separate feasibility/security/license review. Restricted proprietary networks only through authorized interfaces. No automatic cross-network messaging bridges within initial release.

## 6. PRD 002 — Adaptive communication and reliable delivery

### 6.1 Transport selection
Maintain separations among native WebRTC, native paired BLE, same-account LAN, public-channel mesh, existing relay delivery, and external adapters. Implement eligibility-first deterministic policy: protocol, recipient, session protection, mode, permissions, platform support, route availability, privacy requirements first; latency, bandwidth, battery, observed health, data cost and message size second. Never choose a route incompatible with the peer or privacy requirements. Avoid competing routes and scan storms; use explicit lifecycle management.

Modes: Automatic, Bluetooth Only, Offline Only, Internet Only and Battery Saver. Privacy Priority and Performance Priority may be exposed only when tested and accurately defined. Offline Only permits compatible local paths but forbids internet signaling/STUN/TURN/relay traffic from messaging services; Bluetooth Only also forbids LAN; Internet Only forbids BLE and dedicated local-only discovery. Tor/privacy and force-relay constraints must compose with modes without relaxing protection. Define the handling of platform-imposed services, update checks and any independent background traffic explicitly.

P0: version the connection policy, persist restrictive settings securely, migrate unknown restrictive values fail-closed, block unauthorized network startup on downgrade/malformed settings, and require an informed user decision rather than silently enabling automatic mode. Test policy on Rust, Kotlin and TypeScript, including startup, migration, corruption, background, permissions, and switching while sockets/scans/queues are active. Capture network traffic in controlled environments to verify zero prohibited paths.

### 6.2 Route switching and outbox
Reuse existing native durable per-recipient queue and authentication. On path loss retain ID, intended recipient, protocol, original protection and authenticated acknowledgement semantics. Reauthenticate on each new path; don't reuse session ciphertext across incompatible sockets or downgrade security. Persist retry deadlines and expiry; use bounded exponential backoff/jitter, deduplicate across transports/restarts, reconcile late ACKs, cancel unsent messages, preserve tombstones. No stall of new messages behind older retries.

Integrate existing 4,096 pending-delivery admission limit (confirm current implementation/configuration and justify change), atomic group admission, scheduled sends, ACK/cancellation slot release, restored-over-limit behavior, byte and disk quotas. Explicit queue-full/expired/canceled/error states. Handle crash/reboot/storage corruption safely. Ensure retry counts, deadlines, dedup caches and total persistent bytes bounded; no loss of already-admitted messages under ordinary restart.

### 6.3 Store-and-forward and media
Compatible encrypted delayed delivery: intermediate relays cannot read contents; opt-in contribution, bounded resources and expiry, authenticated retrieval/ACK, loop and duplicate prevention. Distinguish local queued, relay accepted, recipient acknowledged, expired and unknown states.
Native public-channel mesh is not arbitrary private multi-hop and same-account LAN is not arbitrary contact Wi-Fi discovery. Offer broader capabilities only when implemented and tested.

For images, voice notes and files, select eligible higher-bandwidth direct paths where supported; chunk/window, verify integrity and size, resume, show progress, cancel and clean temporary data. Preserve existing user choices and no silent compression or data exposure.

### 6.4 Performance and extensions
Battery Saver restricts automatic BLE scanning, unnecessary mesh and background retries while preserving supported manual actions. Measure actual drain on target devices; adapt scan intervals and use background services consistent with OS restrictions.
Investigate Wi-Fi Direct/Aware, arbitrary private mesh, optional long-range radio/Meshtastic, emergency low-bandwidth UI and optional SMS only after baseline safety gates. Emergency communication must not imply guaranteed delivery or substitute for emergency services. No automatic transmission of location or identity; SMS requires explicit consent, supported permissions and clear encryption limitations. USB research is optional.

## 7. PRD 003 — Distributed network infrastructure

### 7.1 Reuse existing server and clients
Audit centralized dependencies: native signaling, Nostr, discovery, STUN/TURN, mailbox, push, default servers and DNS. Classify essential, replaceable, optional or platform-imposed. Existing Rust server supports multiple roles; avoid building redundant services or replacing proven protocols without justification. Node roles: bootstrap/discovery, signaling, relay, mailbox, NAT traversal and private operator infrastructure.

Native direct P2P remains preferred when allowed and authenticated; NAT traversal uses existing compatible ICE/STUN/TURN/relays. No guarantee of direct connections across every firewall/carrier NAT or without any path.

### 7.2 Authenticated node discovery and failover
Integrate signed versioned capability endpoint with fresh unpredictable caller nonce, separately pinned node key, canonical signed roles, strict verification, bounded requests/responses and rate limits. Reject malformed structures, role contradictions, wrong nonce/key, outdated or downgrade claims. Role proof is not uptime or operator trust. Verify eligible route/session identity as well as discovery record; use HTTPS and appropriate TLS for remote credentials and operations. No sending token before proof/eligibility. Explicit, informed local-development exception only where required. Avoid secrets in URLs/logs.

Multiple independent configured bootstrap sources, signed/pinned provisioning, cached peers within valid trust policy, configurable priorities and safe retries. HTTPS provisioning fragment is local; reject wrong pins and do not leak fragment or tokens. Capability-required state persists across refresh/restart and old-server fallback is never silently allowed after a signed-capability requirement. Define expiration/revocation/key rotation and remove stale/failed/untrusted roles from routing; track independent sources without one slow source blocking another.

Support authenticated local discovery and trusted peer exchange where privacy allows. Evaluate DHT/Sybil/eclipse risks before public automatic discovery. Do not publish private contact lists, unnecessary persistent identity or detailed topology. No requirement to add blockchain, token or cryptocurrency.

### 7.3 Relay and encrypted mailbox
Independently hosted relays should carry only authenticated eligible encrypted payloads, never user keys or plaintext. Establish limits, rate control, access policies, message-size cap, quotas, bounded retention/expiry, safe deletion and revocation procedures, replay protection and sanitized logging. Provide optional encrypted mailbox redundancy across independently authorized nodes; reconcile ACKs and suppress duplicates. Do not promise deletion of every remote copy or metadata anonymity. Authenticate retrieval and keep identity, operator trust, availability and traffic permissions separate.

### 7.4 Private network isolation (P0)
Implement an explicit Private Network mode and separate network identifier, provisioning, authorized membership/admission, bootstrap/relay allowlist, scoped discovery/state and credentials. Public defaults must not survive into this mode. No public Nostr/STUN/TURN, unauthorized discovery, fallback or automatic cross-network routing; any platform-imposed background dependencies must be disclosed and independently controlled. Disable incompatible external adapters or configure them for the network explicitly. Adding a pinned server alone is not private-network isolation. Test two isolated networks and a public network, forged membership, failed/revoked pins, restart and mode switch with active sockets and pending messages. Fail closed when eligible nodes are unavailable.

### 7.5 Self-hosting and operator UX
Provide versioned documented Docker/Linux deployment, configuration, trusted provisioning links, health/status, resource limits, admin authentication, secure defaults, upgrades/rollback, backups and graceful SIGTERM/storage recovery. Restrict administrative endpoints and avoid raw content or keys. Voluntary mobile/local forwarding only with consent, battery/data/storage budgets and charging/Wi-Fi settings. No unrestricted mobile proxy. Investigate UnifiedPush/other supported wake mechanisms; document platform limits and notification metadata.

Validate two independently configured nodes, preferably separate hosts/providers: first node removal, relay/mailbox restart, network partition, DNS/credential expiry, malformed claims, queue exhaustion, failover and return. Loopback is useful but not proof of multi-provider resilience. Run controlled load at 2/5/10/50/100/1,000 simulated nodes as resources permit and 1h/6h/24h/72h soak tests; report measured capacity, storage, resource budgets, costs and limitations, no unsupported production scaling claims.

## 8. Cross-cutting security requirements

- Threat-model native/external identities, contacts, device linking, transport boundaries, relays, storage, UI and logs.
- Established crypto libraries, versioned test vectors and upstream protocol conformance; no homegrown primitives, bogus security indicators or weakening checks to pass CI.
- Keep native hybrid PQ handshake and pinned identities; validate fail-closed paths. Do not claim PQ or ratcheted security in external or unused code paths.
- Cryptographic identity and encryption guarantees are adapter/session-specific. Use secure storage, least privilege and no API/private key logging. Separate user and infrastructure keys.
- Bound parsing, fragmentation, decompression, batches, message size, delivery queues, routing and response buffering. Test malformed inputs, tampering, replay, invalid signatures, impersonation, downgrade, cross-protocol contamination, routing loops, flood/resource exhaustion, and node poisoning.
- Metadata: disclose IP/timing/volume and public message visibility; minimize retention and export diagnostics only with consent. Define and test schema migration, safe rollback, secret/permission handling, backup/recovery and deletion limitations.
- Resolve all release-blocking security findings before release. Use dependency/secret scanning, fuzz, signed package/release validation where applicable and independent review before security-sensitive production claims. Security tests only against authorized isolated fixtures/devices, never public users or production relays.
- Review effective store-and-forward defaults across Rust/Kotlin/TypeScript; ensure consistent documented policy and explicit opt-in where privacy expectations warrant. Test absent/invalid settings, restore, linked devices and app updates.

## 9. Test plan and acceptance matrix

| Area | Required evidence |
|---|---|
| Native baseline | Existing supported text/groups/voice notes/files/sync/notifications/history/pairing/security regressions pass on integrated tree |
| External codecs | Versioned official upstream fixtures, signatures, fragmentation, unsupported versions, fuzz and limits |
| BitChat | Real unmodified Android app, bidirectional public text offline, authenticated private text if supported, iOS separately reported |
| Transport policy | Mode matrix across all hosts, no forbidden packets during offline/private tests, secure handoff/restart, dedup and retry/cancel |
| Queue | Atomic group admission, limits, persisted deliveries, restored over-limit, expiry, ACK and media interruption |
| Infrastructure | Signed proof validation, credentials protected, independent source failure/recovery, mailbox behavior, isolated private networks |
| Security | Downgrade, forged identity, replay, oversized/malformed packet, malicious adapter, cross-protocol isolation, log audit, fuzz/dependency scans |
| UI | Long messages/history, nested scrolling, keyboard/insets, permissions, rotation, small devices, unsupported controls, dark/light accessibility |
| Hardware & networks | Two phones and at least three for mesh; Bluetooth/Wi-Fi/mobile/airplane, weak signal, background/screen lock, process/device reboot, different carrier/NAT, real radios and measured battery |
| CI | Combined Linux/Windows Rust, desktop renderer/build, Android unit/APK/emulator, fuzz and relevant installer jobs; distinguish skipped jobs |

Use repository-standard commands discovered in Phase 0. Candidate examples from previous repository CI: cargo fmt --all --check; cargo clippy --workspace --all-targets --all-features --locked -- -D warnings; cargo test --workspace --all-features --locked; npm ci; npm run typecheck; npm test; npm run build:desktop; Android Gradle unit/APK tasks as configured. Use exact existing platform configurations and lockfiles; do not invent commands or secrets. Repeat after merges.

Record for every test: commit/build, official app version if applicable, platform/device, network state, input workload, expected/actual result, duration, raw sanitized log or CI link and status (PASS/FAIL/SKIP/BLOCKED). Physical tests blocked by hardware should include exact manual steps and remain release gates for the corresponding feature.

## 10. Proposed engineering targets

| Metric | Target / interpretation |
|---|---|
| Existing applicable regression suite | 100% pass on final candidate; skips documented |
| Controlled eligible text delivery | At least 99% of 1,000 messages with defined timeout/connectivity per supported route; recipient ACK not relay acceptance |
| Duplicate displayed messages | Zero in controlled tests |
| Silent security downgrade / protocol key leak | Zero in defined tests |
| Forbidden network paths in Offline Only and Private Network | Zero observed in controlled packet-capture matrix |
| Persisted admitted message loss on normal restart | Zero in defined tests |
| Malformed packet crashes/corrupted completed transfers | Zero in defined fuzz/integrity tests |
| Critical/high-severity unresolved security issues | Zero for production release |
| Node outage failover | Successful when an eligible independent alternative exists |
| Latency/battery/storage/CPU | Establish baseline and budgets before measuring new implementation; report physical device results |
| Verified BitChat compatibility | Mandatory per advertised feature/platform |

These are acceptance targets, not measured results or claims of universal reliability.

## 11. Sequential implementation and dependency gates

| Milestone | Work | Exit gate |
|---|---|---|
| 000-A | Repository, source, CI, security, architecture audit and requirement matrix | Actual HEAD identified; plan and existing capabilities documented |
| 000-B | Consolidate compatible branches and native fixes; clean build | Combined baseline native tests pass; unresolved issues tracked |
| 001-A | Secure adapter runtime, key namespaces, settings and capability model | Native regression and isolation tests pass |
| 001-B | Official BitChat discovery, codec, signed public messages | Physical official-client public exchange passes |
| 001-C | Verified private Noise and mesh; external Nostr stages | Versioned fixtures, security and actual compatible-client tests pass |
| 002-A | Integrate mode, queue, retry, recovery and battery changes; fail-closed migration | Cross-host policy, queue and switch tests pass |
| 002-B | Multi-path and media recovery; real-device battery/reliability | Measured hardware tests for advertised functions |
| 003-A | Signed nodes, provisioning, multiple sources, relay/mailbox and failover | Proof/credential/role tests and live independent-source drill |
| 003-B | Isolated private networks and self-hosting documentation | Public defaults excluded; two isolated networks and authorized access validated |
| 003-C | Full integrated regression, security, soak, scale, documentation | All applicable release gates satisfied |

Transport and infrastructure work may be reviewed in parallel with external adapter work if dependency contracts are clear. Do not skip gates or combine security-sensitive changes into an unreviewable mega-PR.

## 12. Deliverables for each phase

1. Requirement traceability matrix: original IDs/sections, audit finding, implementation files, current status, acceptance tests, evidence.
2. Latest repository and architecture audit, branch/PR reconciliation plan, protocol/version/license matrix and threat model.
3. Production code and migrations, feature flags off for unverified features, reusable adapters/ports, test fixtures and automated tests.
4. Pull requests with rationale, test logs, security/performance impact, known limitations, migration and rollback. No automatic bypass of reviews.
5. Test summary with CI and actual physical device evidence, benchmarks, packet-capture summary, security findings and remediation status.
6. User and operator docs, self-host deployment and troubleshooting, precise feature support matrix, release readiness and residual risk report.
7. Final integrated commit IDs, merged/unmerged work, remaining blockers, reproducible commands and next steps.

## 13. Non-negotiable coding agent directive

Begin by revalidating current repositories and branch state. Reuse functioning native architecture; never hardcode credentials, disable tests, weaken cryptography, suppress failures, create fake placeholders, claim simulated interoperability is real, make unverifiable privacy assertions, or silently alter user settings. All security-sensitive user actions need appropriate consent. Test only in authorized environments. Use no unnecessary paid API or mandatory centralized infrastructure.

Implement all feasible, in-scope requirements incrementally. Fix discovered regressions and relevant bugs before merging affected work; distinguish blocking issues from deferred research. Do not stop after writing only a plan unless a genuine dependency, permission, hardware or safety blocker prevents progress. If blocked, report precisely what evidence is missing and keep affected functionality off or explicitly experimental. Respect project branch protections and maintainer approval requirements.

Definition of done: one integrated verified candidate; native features preserved; protocol-specific working adapters and transparent security; deterministic transport eligibility and durable reliable delivery; authenticated configurable distributed infrastructure; verified isolated private-network mode; applicable tests and documented limits. Unvalidated compatibility remains disabled or experimental, never represented as released/production-ready. Do not proceed to new major PRDs as a substitute for closing this milestone's release-blocking requirements.
