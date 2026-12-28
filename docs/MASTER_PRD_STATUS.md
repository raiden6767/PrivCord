# Master PRD integration status

The [master PRD](MASTER_PRD_000-003.md) defines this milestone. Work on the combined project is tracked in the original PrivCord repository through the [repository reconciliation](REPOSITORY_RECONCILIATION.md). The PrivCord2 links below record earlier development and test releases.

## Repository baseline

| Reference | Verified revision | Role |
| --- | --- | --- |
| PrivCord2 default branch | `eeeeed7df6c7eaf34f74a8e03d562e7c95fc198c` | Import plus the protocol adapter foundation |
| Original PrivCord import source | `213cfa1` | Source tree copied into PrivCord2 |
| Original PrivCord default branch | `41e4fc3f8badb1f4f899bc5af44d6c02e36a63ad` | Native reliability series and later publication and maintainer metadata changes |
| Integrated PrivCord2 baseline | `7318341` | Native fixes, adaptive and distributed changes, BitChat public codec, private relay admission, and dependency compatibility fixes |

The candidate imports 33 upstream source commits through `13a0a67` with source commit references. They cover sync durability, device/media readiness, resumable transfers, storage failure handling, backup behavior, and platform queue and reconnect fixes. The upstream release workflow and subsequent publication and maintainer metadata updates remain outside the native reliability port.

The imported application, crate and protocol directories matched the original source baseline before these ports. PrivCord2 uses `main` as the default branch. The README links to the verified PrivCord2 test prerelease and original PrivCord stable downloads.

| Workstream | Branches brought together | Review evidence at the audited heads |
| --- | --- | --- |
| Adaptive transport | `adaptive/battery-saver` at `5944f62` includes `adaptive/offline-transport` at `07ace97` | The older offline head failed its Android job. The successor passed Android, Linux and Windows Rust, desktop build and desktop real-engine checks. [PR #12](https://github.com/raiden6767/PrivCord2/pull/12) · [PR #15](https://github.com/raiden6767/PrivCord2/pull/15) |
| Delivery and admission | `adaptive/delivery-recovery` at `65bdd8c` and `adaptive/outbox-capacity` at `a7ce43a` are separate branches | Both heads passed the light jobs. [PR #13](https://github.com/raiden6767/PrivCord2/pull/13) · [PR #14](https://github.com/raiden6767/PrivCord2/pull/14) |
| Distributed networking | `distributed/pinned-bootstrap` at `f84af3f` includes `distributed/discovery-failover`, `distributed/verified-discovery`, and `distributed/node-capabilities` | Android and Linux Rust passed on all four. Windows Rust was still running for two at the audit snapshot. [PR #16](https://github.com/raiden6767/PrivCord2/pull/16) · [PR #17](https://github.com/raiden6767/PrivCord2/pull/17) · [PR #18](https://github.com/raiden6767/PrivCord2/pull/18) · [PR #19](https://github.com/raiden6767/PrivCord2/pull/19) |

Prior checks are evidence for their own branch heads. The combined tree requires its own results. Heavy jobs were skipped on the audited draft pull requests. The workspace has no attached Android phones, iOS hardware, or emulator toolchain.

## Requirement traceability

| Master requirement | Candidate evidence | Release gate remaining |
| --- | --- | --- |
| 000 §3.1 | Repository tips and source range above. [Native risks](KNOWN_LIMITATIONS.md), [security audit](../AUDIT.md), [architecture](ARCHITECTURE.md), [licenses](../LICENSE) and [dependency rules](../deny.toml) | Independent security review and cross-platform release evidence |
| 000 §§3.2–3.3 | Upstream commits, one tip per cumulative stack, separate delivery/admission heads, regenerated Kotlin bindings and migration map | Combined CI and native packaged-host, emulator and device regression checks |
| 001 §5.1 | Rust adapter boundary, protocol-scoped model, and an opt-in BitChat public adapter with a bounded Android UniFFI packet interface, per-link BLE frame assembly, Android GATT integration for an explicit foreground public room and a dedicated Android Keystore slot. [Interop audit](INTEROPERABILITY.md) | Physical-device GATT, room delivery and identity lifecycle validation |
| 001 §5.2 A–D | Reviewed official source revisions and licenses, signed BitChat public codec, bounded peer pinning and duplicate suppression, authenticated Noise XX private transport, a Rust host interface for directed BLE routing, an experimental Android private inbox, encrypted delivery receipts verified on simulated links, bounded routed packet receive, and an optional Nostr private text adapter with in-memory tests | Official-client discovery, reconnect and encrypted one-to-one delivery tests, BitChat mesh forwarding, and a native Nostr relay host |
| 001 §§5.3–5.4 | Native product remains on the existing engine. External messaging is unshipped. | Capability-gated UI and bidirectional tests against official Android and Apple builds |
| 002 §6.1 | Shared policy for Automatic, Bluetooth Only, Offline Only, Internet Only and Battery Saver. Versioned settings carry restrictive legacy modes. Unknown or unreadable saved policy suspends internet and LAN startup. Saved-server HTTP discovery and app update entry points observe restrictive modes. | Installed older-build downgrade, rapid switching, independent background traffic and packet capture |
| 002 §6.2 | Persisted per-recipient outbox, 4,096-entry admission, authenticated ACK handling, bounded retry delay, seven-day expiry for newly queued direct and group texts and files, queued text cancellation, outgoing file cancellation on Android and desktop, distinct, retryable expiry and file cancellation statuses on Android and desktop, and a shared 8 GiB budget for retained files and reserved partial transfers. [Admission](OUTBOX_CAPACITY.md) · [Recovery](DELIVERY_RECOVERY.md) | Native-device disk measurements and partial delivery drills on physical hardware |
| 002 §6.3 | Existing sealed mailbox delivery, resumable native file transfers, and imported storage and reconnect fixes | End-to-end route-switch/media workloads and documented mailbox acceptance versus recipient delivery |
| 002 §6.4 | Battery Saver implementation in native hosts | Battery and radio measurements on supported phones. Wi-Fi Direct/Aware, arbitrary mesh and optional SMS are later research. |
| 003 §§7.1–7.2 | Existing node roles, signed capability proofs, sticky proof requirement, pinned bootstrap links, parallel discovery and loopback relay shutdown test. [Distributed guide](DISTRIBUTED_NETWORK.md) | Provider-diverse failover, peer exchange, operator revocation and role expiry drills |
| 003 §§7.3–7.5 | Token-controlled native relay, scope-bound storage, signed private network ID, credential-free Android and desktop provisioning checks, offline profile storage and queue isolation tests, a proof-checked relay-only engine entry point with a delivery-receipt regression, an Android relay adapter with TLS admission tests, Android membership tokens scoped to profile and origin, an encrypted Android profile catalog with persistent selection, Android profile provisioning and switching controls, and offline-capable app engine startup through a scoped relay, Android app-wide private-profile erase, Android and desktop credential-store diagnostics, graceful Unix shutdown, and a fail-closed unprovisioned Private Network transport policy | Desktop relay transport, physical-device and packet-capture proof, controlled mailbox redundancy, partition and resource tests |
| §§8–10 | Existing vectors, source-based compatibility audit and controlled local tests in the respective guides | Independent security review, packet capture on isolated fixtures, 1,000-message delivery measurements, scale and long-duration tests |

Direct links, saved-server discovery and the relay are distinct boundaries. A trusted server supplies eligible infrastructure, and the native engine still authenticates its peers and owns the delivery queue. Public default infrastructure can coexist with pinned servers until a private network policy explicitly separates it. Relay operators may observe IP addresses, timing and volume. The experimental Android Nearby BitChat room uses its own protocol namespace, identity, and Bluetooth service.

The unprovisioned `PRIVATE_NETWORK` policy clears ordinary signaling and ICE configuration, prevents saved servers from being applied, and disables native relay, WebRTC, LAN and Bluetooth messaging routes. The desktop loopback test checks an active public relay transition and rejects a second relay supplied through unscoped settings. Android and TypeScript tests check that public settings do not survive policy parsing or serialization. The on-disk format writes a Bluetooth Only fallback with Bluetooth disabled and empty public routes for older readers. Installed downgrade behavior, background services, in-flight connections and full packet capture remain release gates. Profile provisioning and allowlisted credential-bearing routes are still in development.

All eight jobs passed for `12a83dd`, which includes the experimental BitChat private inbox, support for signed directed Noise frames, and a fresh session on a replacement BLE link. The Rust tests cover peer selection, replay rejection, link closure and bidirectional delivery on simulated links. [Source CI](https://github.com/raiden6767/PrivCord2/actions/runs/51917127722)

The [v0.1.6 Android test APKs](https://github.com/raiden6767/PrivCord2/actions/runs/51945777479/artifacts/17911950973) package this revision with the experimental private inbox. Both APKs use the repository test certificate with SHA-256 fingerprint `ad7aee25ff228f2fe26fa4b69b7ddddbfb20561767fa4cd33c976b0d74959f61`. The ARM64 APK SHA-256 is `082e4d4a474d7bce4e31319547db31d902a32b597406adc1f07fc2449cee3412`. The ARMv7 APK SHA-256 is `b84ce6e0776f5f1c98a9c8557c04af1a302a64ac48ec66bebb1476236c2d5a19`.

Android acceptance includes delivering an installable APK from the verified commit. The Android-only [Test builds workflow](https://github.com/raiden6767/PrivCord2/actions/workflows/test-builds.yml) verifies APK signatures and includes the source commit and SHA-256 checksums in the downloadable artifact. The [interim build of `acf9962`](https://github.com/raiden6767/PrivCord2/actions/runs/50773034066) produced signed APKs for ARM64 and ARMv7. Both signatures were verified with Android apksig and the same source revision passed the [Android emulator launch](https://github.com/raiden6767/PrivCord2/actions/runs/50772784071). The Android unit job found a permission-table fixture missing the Private Network entry. That fixture was updated in `521445c`.

The [v0.1.3 Android test build](https://github.com/raiden6767/PrivCord2/actions/runs/51881892176/artifacts/17886690611) packages `ac29157d6a06f7ef271bd6dead6c2c21285cfb10` for ARM64 and ARMv7 with application ID `com.duochat.app.privcord2` and the experimental Nearby BitChat room. Both v2 signatures and SHA-256 sums were verified locally. The APKs use the repository test certificate. Android unit tests and emulator launch passed. Physical-device installation, official-client exchange, and full release acceptance are pending. [Source CI](https://github.com/raiden6767/PrivCord2/actions/runs/51881885987)

The [test prerelease](https://github.com/raiden6767/PrivCord2/releases/tag/test-ac29157) pins the APKs and unsigned Windows x64 installer to the same tested source revision. GitHub’s published asset digests match the downloaded artifacts. The same prerelease contains the Debian, RPM and Arch desktop packages and four server binaries. All ten package digests match the combined SHA-256 manifest. [Expansion run](https://github.com/raiden6767/PrivCord2/actions/runs/51913527072)

Offline Only writes a Bluetooth Only fallback for older clients and keeps local LAN eligibility in the versioned setting. Battery Saver writes an Internet Only fallback for older clients. Existing unversioned settings remain readable on the candidate. For a rollback, use a reader that understands the restrictive legacy modes. The fallback applies to settings saved by the candidate. Android and desktop request handling checks the current mode before each new discovery request. A mode transition can occur while a previously started HTTP request is in flight. Android and Windows apply the same policy before starting public update checks and downloads. Android stops the download at the next read boundary when the policy changes. Android also pauses UnifiedPush registration, configuration export and wake delivery while public internet routes are disabled. Previously registered distributors and operator relays have their own state. In-progress requests and external push traffic still need packet-capture coverage.

The desktop and Android app settings enable store-and-forward by default and pass their effective mode to the engine. The Rust settings parser has a separate default of false. Existing persisted values remain authoritative for each app. Consent and effective behavior after restore, older tray startup and missing preferences need a dedicated parity review.

## Current test candidate

The Android-only [v0.1.22 test prerelease](https://github.com/raiden6767/PrivCord2/releases/tag/test-9e0103a) packages `9e0103a` and is available through the Android test update feed. Android unit tests and emulator launch passed. Both APK signatures, source and feed checksums were verified. The build has separate PrivCord and BitChat chat tabs and a Matrix placeholder. [Android CI](https://github.com/raiden6767/PrivCord2/actions/runs/52137844303)

The [v0.1.10 test prerelease](https://github.com/raiden6767/PrivCord2/releases/tag/test-e8a43ab)
packages `e8a43ab`. Both Android APK signatures and their published SHA-256 checksums were verified.
The signed Android builds, unsigned Windows installer, Linux packages and four server binaries
correspond to the green source CI. All eleven entries in the release checksum manifest match the
downloaded files. The APKs still need official BitChat and physical-device acceptance.
[Source CI](https://github.com/raiden6767/PrivCord2/actions/runs/51950185499)

Native location channels add coarse area codes and an authenticated direct WebRTC path for recent
room participants who already have a contact connection. A controlled Rust test covers a direct
exchange after discovery through the channel service and excludes a contact in another area.
[Location channel guide](CHANNELS_AND_MESH.md#location-channels)

## Combined validation

The [CI run for `d232107`](https://github.com/raiden6767/PrivCord2/actions/runs/50774742474) completed its Android, Windows, desktop, fuzz and Rust test jobs. The Linux audit flagged [RUSTSEC-2026-0620](https://rustsec.org/advisories/RUSTSEC-2026-0620) in the BitChat key dependency. The patched dependency resolves to `curve25519-dalek` 5.1.0 in the workspace, desktop and fuzz lockfiles. The separate fuzz lockfile also uses the same patched `serde_json` as the shipping builds. Local audits of all three lockfiles report zero vulnerabilities and retain their advisory warnings. The RFC 7748 compatibility test checks that an existing BitChat key still derives the expected public key.

The first combined Rust run exposed an attachment regression in direct LAN sync. The receiving device applied the snapshot, then replaced its download queue with the copy from before that snapshot. The integration fix removes the completed snapshot from the current queue and retains the new attachment downloads. The exact regression test `two_devices_of_one_account_sync_directly_without_any_relay` passed locally after the fix.

The local environment is Linux x86-64 with Node 24.22.3, npm 11.19.1 and Rust 1.100.1. The integration build regenerated Kotlin UniFFI bindings from the combined Rust API. Comparing the generated and committed files succeeded. The merged engine suite passed all 35 cases, including outbox admission, group atomicity, queued delivery recovery, authenticated receipts and restart. The final JavaScript rerun with two workers passed 172 protocol tests with seven skips and 330 desktop tests. The desktop renderer built successfully. Nine focused Rust checks passed for transport policy, native relay liveness and encrypted settings. Workspace Clippy passed with warnings denied after correcting a lint in the imported code. The production npm dependency audit reported zero vulnerabilities. Combined CI results are available on the [integration pull request](https://github.com/raiden6767/PrivCord2/pull/20).

```sh
scripts/precheck.sh --quick
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-features --locked
npm run typecheck
npm test
npm run build:desktop
npm audit --omit=dev --audit-level=high
```

The cloud workspace lacks the Android SDK and native GTK/WebKitGTK build headers. The local renderer build and Rust host checks cover different layers than an Android APK or a packaged Tauri host. Use CI for builds and the [native device checklist](DEVICE_BETA_CHECKLIST.md) for physical-device validation. Official-client compatibility requires the release/version, device, radio and traffic observations in the [interoperability test plan](INTEROPERABILITY.md#validation).

## Review order

Review the combined baseline and settle build, schema and host regressions first. Follow with external adapter conformance, restrictive transport migration and private-network policy on focused branches. Record device evidence using the [device checklist](DEVICE_BETA_CHECKLIST.md) and the acceptance matrix in the master PRD. Keep checks tied to the tested candidate revision.
