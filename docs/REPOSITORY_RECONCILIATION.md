# PrivCord repository reconciliation

The destination is [raiden6767/PrivCord](https://github.com/raiden6767/PrivCord). This branch tracks integration work before a consolidated PR. The inventory below records evidence to verify. A port reference alone does not establish that the final candidate preserves the fix.

- Original branch tip at audit start `d378c73ab19621b6b444575c234ea08e4ba2d896`.
- PrivCord2 release source at audit start `6c4a2161681396baf18bc073f1af6fb29e04aa6e`.
- Original fork baseline `213cfa1c1359e34c81ae9e33d65fbb156f8dfb1f` and PrivCord2 import `c71c2997f8f25ebbd315658efae6c26183201870`. Both commits reference tree `938f8e9d8eb7bcdbb6aff402c210660465d15d8f`. Git reports separate histories. The identical tree supplies the merge base.
- The integration uses a lineage commit whose parents are the original fork baseline and the audited PrivCord2 revision. Its tree equals the PrivCord2 revision's tree. The integration merge uses the original fork baseline for its three-way comparison and keeps the original repository as the first parent.
- The explicit-base comparison identified 33 conflicts. Keep the original [reliability audit](AUDIT_2026-12-26.md) alongside this inventory. Its numbered regressions specify the behavior to check when changes come from a bulk fix commit.

## PrivCord2 work brought into the candidate

- Protocol boundaries and Android network visibility, BitChat Bluetooth and Noise messaging, groups and saved peers, and Matrix homeserver and encryption metadata. See the [compatibility matrix](PROTOCOL_COMPATIBILITY.md) for capabilities and external-client evidence.
- Adaptive transports, bounded delivery queues and file recovery, offline location channels, and pinned private-network enrollment and transport.
- Native hybrid session and relay protection from the audited donor revision, with the original release and storage behavior reconciled separately.
- Donny Android provider configuration. The settings support HTTPS providers and on-device loopback endpoints. Sending prompts and attachments is still pending.

The donor history contains 203 commits including its import. Compare its changes from the imported root with `git log --stat c71c2997..6c4a2161` and its final source diff with `git diff c71c2997 6c4a2161`. The original-side history and resulting treatment are listed below.

## Reconciled behavior awaiting release verification

| Area | Candidate behavior | Verification |
| --- | --- | --- |
| Android startup, discovery and BLE | Serializes radio work and BitChat startup. Retains the native queue budget, generation checks, service-registration retries, and permission/state transitions alongside BitChat stream handling. | Android compile and unit tests, plus direct and group exchange against the official BitChat app on physical devices. |
| Android and Windows updates | Uses original repository feeds and Android app ID. Retains immutable download URLs, the exact-version installer check, and disabled public update traffic in isolated network modes. | The published Android v0.1.143 APK's manifest checksum and release certificate were verified. Candidate production publication checks that same certificate. A release-signed in-place update still needs verification. |
| Local encrypted storage | Original Android Keystore namespace and desktop app ID are retained. Schema v5 upgrades to v8 with new delivery-state constraints and outbox fields. Foreign-key integrity is checked while existing messages and attachments migrate. | The production-schema test seeds an encrypted v5 database with a message, attachment, reaction, pending transfer, outbox row, and device setting. An OS-level upgrade with real Keystore credentials is a separate gate. |
| Linked devices and attachments | Keeps pending removal cancellation, retryable checkpoint erasure, attachment notices in backups, and group membership checks. Keeps donor delivery deadlines and attachments enqueued by a received snapshot. | Native regression suites and linked-device upgrade test. |
| Desktop network settings | Keeps failed-refresh feedback, TURN redial after settings change, and fallback to another configured online relay with public Internet transport enabled. Saved-server discovery and update checks respect the active network policy. | TypeScript and desktop regression suites, then CI against the real Rust engine. |
| Release history and site | Original licence, website source, first-parent release history, desktop identity and signing settings are retained. Website changelog notes from both histories are present. | Canonical homepage and download links stay bound to the original repository. Current candidate release verification is pending. |

## Upgrade gates

- Preserve the original Android application ID `com.duochat.app`, desktop app ID `com.duochat.desktop`, original updater feeds, signing configuration, maintainer attribution, website and licence. Validate the APK signer and increasing version code against a previously released original PrivCord APK.
- Test an in-place upgrade with an existing account, linked devices, queued messages and files, encrypted credentials, local history and settings. Exercise existing backup restore and storage migrations. The PrivCord2 app uses a separate Android app ID. Verify its export and import path independently.
- For PrivCord2 installs, verify an encrypted backup export and restore in the canonical app. The Android sandbox and Keystore are tied to the source app. Check which adapter data the backup includes before offering that migration.
- Start with PrivCord2 code at the audited source revision. The separate native first-contact hybrid candidate `b36283d` passed 928 workspace Rust tests with seven ignored. Check cross-version recovery and in-place upgrades before adding it to the consolidation.
- Record each original-only item as already incorporated with evidence, ported and tested, or obsolete with evidence before requesting the final review.

## Local verification so far

- Both audited source revisions are ancestors of the integration merge. The original licence, citation and Tauri application configuration match the original tip byte for byte.
- TypeScript type checking, desktop production build, 173 protocol tests, 444 desktop tests, and the production npm advisory scan passed. Three test files were skipped. All five hosted desktop end-to-end tests also passed against live native engine processes.
- The website and all ten generated Pages routes built with the original first-parent changelog.
- Android build tooling confirmed the published production package is `com.duochat.app` with version code 143 and certificate SHA-256 `f9e4bf4e4e46a81984f85ed37e4c43397b71df7cc04008081d27de650c2ba3b8`. The publication workflow checks the candidate's signer, package, and version before replacing public assets.
- All 25 storage tests passed, including the encrypted production-schema upgrade and the delivery-state migration's foreign-key and cascading-delete checks.
- The Rust FFI library built and its Kotlin bindings were regenerated from that build. Android APK, production-signed upgrade and cross-platform native verification are separate gates.

## Original-side commits since the baseline

| Commit | Change | Reconciliation |
| --- | --- | --- |
| [`a17cc397`](https://github.com/raiden6767/PrivCord/commit/a17cc397258698f125c069fa370e4897242df184) | fix(sync): persist sync log before live delivery | Port reference `6ad38eb4`. Verify the merged behavior. |
| [`d0201987`](https://github.com/raiden6767/PrivCord/commit/d020198765bab89e997f0ef75c053bece2a08235) | docs(sync): clarify delivery and recovery guarantees | Port reference `092b930b`. Verify the merged behavior. |
| [`5704bac1`](https://github.com/raiden6767/PrivCord/commit/5704bac1257b6dd13da9f57cbddc9addb73989df) | fix(ui): distinguish history and media sync status | Port reference `03f284f0`. Verify the merged behavior. |
| [`31dfc11e`](https://github.com/raiden6767/PrivCord/commit/31dfc11e2e24ae154c847c05585aade1b45706ec) | fix(ui): explain sent versus delivered | Port reference `84423865`. Verify the merged behavior. |
| [`e45e725b`](https://github.com/raiden6767/PrivCord/commit/e45e725b223237c8a321f8e47fc02b8085ee548b) | fix(ui): explain signaling and data route states | Port reference `73fa3811`. Verify the merged behavior. |
| [`216dce64`](https://github.com/raiden6767/PrivCord/commit/216dce64958745e1514ee695113b2b970d4c1821) | docs: add real-device release verification matrix | Already incorporated. All affected paths match the original tip byte for byte. |
| [`c8f82916`](https://github.com/raiden6767/PrivCord/commit/c8f829169d23ba8d7f2941baa536f629a5b95547) | docs(security): refresh independent audit scope | Already incorporated. All affected paths match the original tip byte for byte. |
| [`64348189`](https://github.com/raiden6767/PrivCord/commit/64348189f4d3cf162c310db5624df304c15b4a17) | fix(backup): fail when file data is unavailable | Port reference `8b0244e9`. Verify the merged behavior. |
| [`605fa00d`](https://github.com/raiden6767/PrivCord/commit/605fa00d04e91a4cd6b8ad4f019e605c512bba37) | fix(sync): report per-device media readiness | Port reference `13daae43`. Verify the merged behavior. |
| [`6f0da17a`](https://github.com/raiden6767/PrivCord/commit/6f0da17a3e66c96e5f278c5e4608cf4142453c4f) | ci(release): cache Windows Rust dependencies | Already incorporated. All affected paths match the original tip byte for byte. |
| [`21f02c89`](https://github.com/raiden6767/PrivCord/commit/21f02c894ad2555a7dd989155932f206db8ca643) | fix(backup): allow deleted attachment tombstones | Port reference `954094bf`. Verify the merged behavior. |
| [`518c004a`](https://github.com/raiden6767/PrivCord/commit/518c004a9901c77c1e789886dd5915a298d5ba9f) | fix(media): keep staged pieces until completion commits | Port reference `aa60a74d`. Verify the merged behavior. |
| [`4a24b2ab`](https://github.com/raiden6767/PrivCord/commit/4a24b2ab8290bc64136238a1655d75ecc8ed66de) | fix(backup): explain missing attachment data | Port reference `069c5398`. Verify the merged behavior. |
| [`be3ca6ea`](https://github.com/raiden6767/PrivCord/commit/be3ca6ea030247e2f28df1d28346e6ff9b57d3a1) | fix(media): preserve queues on storage read errors | Port reference `fe59e948`. Verify the merged behavior. |
| [`08612451`](https://github.com/raiden6767/PrivCord/commit/08612451297e790e85e9d86dbe224334cd60d6ea) | fix(media): preserve large transfer recovery state | Port reference `fb83b934`. Verify the merged behavior. |
| [`fdfa9f75`](https://github.com/raiden6767/PrivCord/commit/fdfa9f7515683b6423ca90fae13b4f695312d15e) | fix(sync): protect writer cursor on read failure | Port reference `a7d6b949`. Verify the merged behavior. |
| [`e7d58b20`](https://github.com/raiden6767/PrivCord/commit/e7d58b209db6829739b9d555217d7a39a0ab9073) | fix(sync): guard startup against missing recovery state | Port reference `9181a790`. Verify the merged behavior. |
| [`c5d3188a`](https://github.com/raiden6767/PrivCord/commit/c5d3188a3d5a79c95ff6148b6500eb0bc3b6edfd) | fix(desktop): bound stalled peer send queue | Port reference `2bd3c072`. Verify the merged behavior. |
| [`d757bb04`](https://github.com/raiden6767/PrivCord/commit/d757bb04c45f09bc876c67c0040d2212c868601f) | fix(android): bound stalled peer send queue | Port reference `f52f5f1b`. Verify the merged behavior. |
| [`05fc8065`](https://github.com/raiden6767/PrivCord/commit/05fc80656266a6483a86547b554e597ff3517982) | fix(media): retry queued uploads after read failures | Port reference `5a36ec48`. Verify the merged behavior. |
| [`de286031`](https://github.com/raiden6767/PrivCord/commit/de286031b55709327ab4f079162a89f04574f10e) | fix(desktop): reconnect after inbound frame failures | Port reference `26e0c870`. Verify the merged behavior. |
| [`8a344445`](https://github.com/raiden6767/PrivCord/commit/8a344445ee0dbde546bcb01dbaf8e682660ea725) | fix(android): reconnect after inbound frame failures | Port reference `5872e506`. Verify the merged behavior. |
| [`d51a9a23`](https://github.com/raiden6767/PrivCord/commit/d51a9a235fd3f127dd126d7a3fd09c753fb7be30) | fix(sync): validate state before recording | Port reference `454b678a`. Verify the merged behavior. |
| [`8c6637d0`](https://github.com/raiden6767/PrivCord/commit/8c6637d07efcfdffbfcfd2063b065d9003776e03) | fix(sync): preserve local group state on decode errors | Port reference `458126b1`. Verify the merged behavior. |
| [`ec64a514`](https://github.com/raiden6767/PrivCord/commit/ec64a5146d3a524b160bdfc0523752b77712e635) | fix(devices): guard identity data against corruption | Port reference `0f5c5eed`. Verify the merged behavior. |
| [`00c14979`](https://github.com/raiden6767/PrivCord/commit/00c14979306210bdd44e6ad791ed22325af4eac9) | fix(media): preserve key after storage read errors | Port reference `e8725fa5`. Verify the merged behavior. |
| [`eca3eb46`](https://github.com/raiden6767/PrivCord/commit/eca3eb46057189acfb389c66eb8e303dfe5c15c6) | fix(files): preserve resumable checkpoints on read errors | Port reference `d338adb9`. Verify the merged behavior. |
| [`9423f7dc`](https://github.com/raiden6767/PrivCord/commit/9423f7dc82fcf99dc70cc98ad9e7466db38ef7fd) | fix(prefs): preserve settings on read errors | Port reference `36c1215b`. Verify the merged behavior. |
| [`301a192b`](https://github.com/raiden6767/PrivCord/commit/301a192ba1869069f48787c3b71bde3f477f909c) | fix(files): preserve saved transfer policy on errors | Port reference `2465fc65`. Verify the merged behavior. |
| [`c739ccee`](https://github.com/raiden6767/PrivCord/commit/c739ccee8c9fd431c3b8ed6b11c122a158c8e9bd) | fix(sync): protect deferred message index | Port reference `a9f72e58`. Verify the merged behavior. |
| [`132ee3f3`](https://github.com/raiden6767/PrivCord/commit/132ee3f38821789fedb9c2608ec4b1e370d91929) | fix(sync): preserve gap recovery timers | Port reference `d5fc6e0f`. Verify the merged behavior. |
| [`4e6e62b9`](https://github.com/raiden6767/PrivCord/commit/4e6e62b941d654bc78719af8b7ba283f9972f9f0) | fix(social): preserve withdrawn reaction replay state | Port reference `9c003ada`. Verify the merged behavior. |
| [`d0444dc4`](https://github.com/raiden6767/PrivCord/commit/d0444dc4675d1a612414d7cff8acc293efdbb41c) | fix(keys): fail startup on unreadable prekey state | Port reference `5b85b466`. Verify the merged behavior. |
| [`13a0a679`](https://github.com/raiden6767/PrivCord/commit/13a0a679059966e009d917aa12fb5b5713eb0804) | fix(media): pause when download queue is unreadable | Port reference `d77b77ff`. Verify the merged behavior. |
| [`99cb3588`](https://github.com/raiden6767/PrivCord/commit/99cb358811ea28a66aff6920bd34bf094644a904) | docs: credit PrivCord as a co-developed project | Review original behavior and regression coverage. |
| [`12aea52e`](https://github.com/raiden6767/PrivCord/commit/12aea52e2786715a462496db114a2b6045766265) | docs: record both PrivCord maintainers in metadata | Already incorporated. All affected paths match the original tip byte for byte. |
| [`096e3280`](https://github.com/raiden6767/PrivCord/commit/096e3280328c2798f844aa85b5f0721844b1b62e) | docs: align protocol package co-author metadata | Already incorporated. All affected paths match the original tip byte for byte. |
| [`69dbf63a`](https://github.com/raiden6767/PrivCord/commit/69dbf63a790e74193ccb3febbaa4c7cde032a4de) | docs: align license with joint project maintainers | Already incorporated. All affected paths match the original tip byte for byte. |
| [`24c3144e`](https://github.com/raiden6767/PrivCord/commit/24c3144eea0b12d14c0fba3edb8aba28c122bc49) | ui: credit both maintainers in app about section | Already incorporated. All affected paths match the original tip byte for byte. |
| [`3a78b0ac`](https://github.com/raiden6767/PrivCord/commit/3a78b0aca88721dfb8e12ce8ab119d089a8e01af) | ui: align desktop about creator label | Already incorporated. All affected paths match the original tip byte for byte. |
| [`41e4fc3f`](https://github.com/raiden6767/PrivCord/commit/41e4fc3f8badb1f4f899bc5af44d6c02e36a63ad) | docs: add public notes for sync reliability release | Review original behavior and regression coverage. |
| [`b42ee501`](https://github.com/raiden6767/PrivCord/commit/b42ee501cd18954344a2af04d6ab0c47f97dadc0) | fix(sync): handle row_json error and format core files | Review original behavior and regression coverage. |
| [`9126f590`](https://github.com/raiden6767/PrivCord/commit/9126f590de20c9f046db79f3bcf042d7d5da11be) | Merge branch 'codex/sync-reliability-fixes' into main | Review merge resolution and reconcile its component commits. |
| [`4ade40d8`](https://github.com/raiden6767/PrivCord/commit/4ade40d873c897d52849036e24bfecf26c73ede9) | Fix Rust CI lint failures | Review original behavior and regression coverage. |
| [`30f117ec`](https://github.com/raiden6767/PrivCord/commit/30f117eca56c15e0c5e224d952fd9be063346f1d) | Merge pull request #287 from raiden6767/laughing-engine | Review merge resolution and reconcile its component commits. |
| [`bd7eb5ff`](https://github.com/raiden6767/PrivCord/commit/bd7eb5ff8879a341a8ebe1fbd776b83148550993) | Fix direct media sync completion | Review original behavior and regression coverage. |
| [`642d5d84`](https://github.com/raiden6767/PrivCord/commit/642d5d84fe784b0145c1628294757fe7e57f3a2f) | Restore missing public changelog entries for Pages | Review original behavior and regression coverage. |
| [`25bf397c`](https://github.com/raiden6767/PrivCord/commit/25bf397c53d722173a6cfdd7eff6dcc7f6f97e5a) | Fix PrivCord desktop interaction and Android diagnostics (#300) | Review original behavior and regression coverage. |
| [`ae2a1e25`](https://github.com/raiden6767/PrivCord/commit/ae2a1e25c9a65d2cd36bdd10ac8299cf4783da42) | Update AndroidX Core KTX to 1.20.0 (#289) | Review original behavior and regression coverage. |
| [`3711af21`](https://github.com/raiden6767/PrivCord/commit/3711af21aee9079fdeff0d4d68c552d279bacd32) | Prevent path traversal in Android camera attachment handling (#288) | Review original behavior and regression coverage. |
| [`c900117d`](https://github.com/raiden6767/PrivCord/commit/c900117df65137b0c119180c42b96ff41b30987e) | build(deps): bump com.google.devtools.ksp from 2.3.15 to 2.3.16 in /apps/android (#296) | Already incorporated. All affected paths match the original tip byte for byte. |
| [`1f797a29`](https://github.com/raiden6767/PrivCord/commit/1f797a29c705dbc6bfe0b13f81f9587c532198d6) | build(deps): bump the rust-minor-and-patch group with 6 updates (#295) | Review original behavior and regression coverage. |
| [`f146edfb`](https://github.com/raiden6767/PrivCord/commit/f146edfbd44929c2a147e306d3c3ff0dfddeef5d) | build(deps): bump the npm-minor-and-patch group with 5 updates (#297) | Already incorporated. All affected paths match the original tip byte for byte. |
| [`a08b5548`](https://github.com/raiden6767/PrivCord/commit/a08b5548b3891211eedab43baaa7fec02f8b6697) | build(deps): bump btleplug from 0.13.5 to 0.13.6 in /apps/desktop/src-tauri (#291) | Review original behavior and regression coverage. |
| [`9d1b2698`](https://github.com/raiden6767/PrivCord/commit/9d1b2698bb2dd83316bbb12304e67637f3a68a52) | build(deps): bump gradle/actions/setup-gradle from 6.4.1 to 6.5.0 (#294) | Already incorporated. All affected paths match the original tip byte for byte. |
| [`2b030b62`](https://github.com/raiden6767/PrivCord/commit/2b030b627ff4b5af333627c566249caf04db59bf) | build(deps): bump androidx.fragment:fragment-ktx from 1.9.1 to 1.9.2 in /apps/android (#290) | Review original behavior and regression coverage. |
| [`d8eec25f`](https://github.com/raiden6767/PrivCord/commit/d8eec25fd2b28d5c0eab33081a671e05a656cd93) | build(deps): bump tokio from 1.54.1 to 1.54.2 in /apps/desktop/src-tauri (#292) | Review original behavior and regression coverage. |
| [`fcf32834`](https://github.com/raiden6767/PrivCord/commit/fcf32834a08ae2ae3dda8cd3347e9c8602190b1d) | build(deps): bump serde from 1.0.229 to 1.0.230 in /apps/desktop/src-tauri (#293) | Review original behavior and regression coverage. |
| [`761b96be`](https://github.com/raiden6767/PrivCord/commit/761b96bec6d8029cf4241dfa6b9b9920c060ea18) | Add prospective Anthropic exclusion to the PrivCord license | Already incorporated. All affected paths match the original tip byte for byte. |
| [`a786704e`](https://github.com/raiden6767/PrivCord/commit/a786704e35db91844ad5128dd52c9fba26b9ae7d) | Expand Anthropic exclusion with MITNC-inspired safeguards | Already incorporated. All affected paths match the original tip byte for byte. |
| [`e47dcf36`](https://github.com/raiden6767/PrivCord/commit/e47dcf3611c1d718b3ca9331fc9e9c8995027f0a) | Improve project reliability and website wording | Review original behavior and regression coverage. |
| [`71a0f3c3`](https://github.com/raiden6767/PrivCord/commit/71a0f3c33e4b7c164becd316ee8c069acc842fab) | Improve connection reliability and project wording | Review original behavior and regression coverage. |
| [`466ea9f4`](https://github.com/raiden6767/PrivCord/commit/466ea9f45b71591af8c240960e393bce51eb63cb) | Improve connection reliability, recovery, and website interactions | Review original behavior and regression coverage. |
| [`d378c73a`](https://github.com/raiden6767/PrivCord/commit/d378c73ab19621b6b444575c234ea08e4ba2d896) | Document the reliability improvements and homepage interaction | Review original behavior and regression coverage. |
