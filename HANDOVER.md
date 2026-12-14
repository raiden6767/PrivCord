# PrivCord handover

Written 2026-12-14. Covers the work of this session; older history is in the git log and `docs/`.

## Where things stand

| Item | State |
| --- | --- |
| PR #267 "Send a copied image; clearer waiting states" (branch `claude/paste-images`) | **Open, ready for review, not merged.** Last pushed head `ce0f695`. CI on that head was still running. You asked for "merge and release when done": still to do once CI is green. |
| PR #257 `RELEASE_1_0.md` checklist | Draft, not merged (root `.md` only, so app CI is skipped). |
| Releases this session | #255 (@-mentions, tappable links), #254 (name changes reach contacts), #256 (camera/gallery in attach menu), #266 (big emoji without bubble). All installers published. |
| Version 1.0 | Not ready. Blockers are in `RELEASE_1_0.md` (below). |

### What PR #267 contains
1. **Send the copied image** (Android): an image on the clipboard shows a "Send the copied image" chip above the composer. The composer's text field cannot receive pasted images (Compose supports that only on the newer state-based `BasicTextField`; migrating risks drafts and @-mentions). The clipboard is re-read whenever the window gains focus (Codex finding, fixed).
2. **Clearer waiting states** (Android): a received file at 0% shows an indeterminate bar and "Waiting for the sender"; an own message nobody has received says "Waiting for N to come online". No change to how transfers resume; a file from an offline sender still waits until they reconnect.
3. **Notifications** (Android + desktop):
   - Android: opening a chat clears its notification (`DuoNotifications.clear`, called from `RustChatEngine.markOpen`); only the first 3 alerts in 10 s make a sound; tap action is per chat and starts the app in its own task. The "tap does not open the app" cause was not found in code, so that fix is a best guess.
   - Desktop: 3 notifications per 10 s, then one summary (`burstAction` in `apps/desktop/src/lib/notifications.ts`, tested).
   - Not fixed on desktop: notifications cannot be removed once shown, and a click does nothing when the window is closed to the tray (the Tauri notification plugin has no click or remove API).
4. **Security**: `ecdsa` 0.17.0 → 0.17.1 in `Cargo.lock` (RUSTSEC-2026-0675, a new advisory that was failing `cargo audit` on every branch).

### To finish #267
1. Wait for CI on the head commit. If "Android unit tests and APK" fails with a Maven Central `429`, re-run that one job once after the whole run ends (it did this twice; it is an outage, not the code).
2. Read the Codex review of the new head (one P2 so far, fixed).
3. Squash-merge with a `Changelog-Note`/`Changelog-Maintenance` trailer, then release (see Release procedure).

## Open items and decisions for you
- **Windows code signing**: installers are unsigned. Options explained earlier: Azure Trusted Signing, a CA certificate with cloud signing, or SignPath Foundation (free for open source). Pick one and CI can be wired. The existing `TAURI_SIGNING_PRIVATE_KEY` is only the updater key. Credentials go into GitHub secrets, never into chat.
- **Android release keystore**: `DUOCHAT_KEYSTORE_*` secrets drive release signing; test builds use the debug key.
- **Android native crash** (SIGILL, `libprivcord_ffi.so`, OnePlus CPH2613, Android 16, once only): not diagnosable because the library is stripped. Offered, not started: keep symbols, and record crash PC offsets and the build-id in `CrashLog.kt`.
- **Stuck group file at 0% / "Delivered to 0 of 3"**: only the wording changed. Real retry or cancel for a file from an offline sender is not built.
- **Desktop notification click when in tray**: needs a different mechanism than the Tauri plugin.
- **1.0 blockers** (see `RELEASE_1_0.md`, PR #257): real-device testing on two phones, Windows signing, Android keystore, background delivery limits on phones, outside security review, a 5+ person group test, a decision on what 1.0 excludes, and version bump from `0.1.x` in `apps/android/app/build.gradle.kts`, `apps/desktop/package.json`, `apps/desktop/src-tauri/tauri.conf.json`.

## Rules of this repo (from `CLAUDE.md`)
- Run `scripts/precheck.sh` (`--quick` skips Rust lints) before every push. `docs/BUG_CLASSES.md` lists past bug classes.
- CI budget is 2,000 Actions minutes a month (Windows counts double): batch changes, no empty commits, one re-run per failed job, draft PRs while in progress, cancel redundant runs after a merge.
- UI changes use the design skills; the desktop has no Tailwind (plain CSS in `apps/desktop/src/polish.css`).
- Read the Codex review (`chatgpt-codex-connector[bot]`) on every PR before merging; it runs when a draft is marked ready.
- Do not touch the clippy findings at `crates/privcord-engine/src/core/bigmedia.rs:565-566` (you said no). The clippy error at `crates/privcord-server/src/lib.rs:283` was already there.

## Mechanics that bit this session
- **Commit trailers** must be ONE contiguous final block, with no blank line between: `Changelog-Note: <slug>` (slug must exist in `site/scripts/changelog-notes.json`) or `Changelog-Maintenance: <reason>`, then `Co-Authored-By`, `Claude-Session`. A blank line between them made `changelog.mjs --check` miss the note; the fix was keying the note by the commit's short id (`592d8bd`).
- **Changelog notes**: object keyed by slug → array of `{title, areas[], changed, why}`. Insert by text before the final `    }\n  ]\n}\n`, do not re-serialize. Check with `cd site && node scripts/changelog.mjs --check`.
- **GitHub**: only `gh api` REST works (GraphQL and `gh pr` are refused). Force-push is denied. Create PR: `gh api -X POST repos/raiden6767/PrivCord/pulls --input file.json`. Ready: `POST .../pulls/N/ccr/ready_for_review`. Merge: `PUT .../pulls/N/merge -f merge_method=squash -f commit_title=... -f commit_message=...`. Re-run one job: `POST .../actions/jobs/ID/rerun`. Cancel a run: `POST .../actions/runs/ID/cancel`.
- **Sandbox**: long foreground `sleep` is blocked; use `run_in_background` loops. Android compile: `cd apps/android && export ANDROID_HOME=/opt/android-sdk && ./gradlew :app:compileDebugKotlin -q`. Tests: `./gradlew :app:testDebugUnitTest --tests '*Name' -q`.
- **Migration map**: `scripts/precheck.sh` fails on unmapped Android files until a rule is added in `docs/rust/tools/gen_migration_map.py` (helper rule near line 120).

## Release procedure
1. After the squash-merge, wait 15 to 20 s and cancel the redundant `CI` push run on `main` (never the "Landing page" run; a second cancel is sometimes needed).
2. Dispatch `test-builds.yml` with `-f ref=main -f 'inputs[publish]=true'` (Windows and Android) and `linux-build.yml`.
3. Wait for "Test builds", "Linux desktop" and "Landing page" to complete on `main`, then read the `Windows`, `Android` and `Linux` release assets' `updated_at` to confirm they are published. Tell the user when the installers are live.

## Code map for this session's changes
- Android composer, attach menu, clipboard chip, large emoji, link and mention handling: `apps/android/app/src/main/java/com/duochat/app/ui/ChatScreen.kt`; helpers in `.../data/` (`Mentions.kt`, `Links.kt`, `Emoji.kt`) with tests under `app/src/test/`.
- Android notifications: `.../notifications/DuoNotifications.kt`; engine hooks in `.../rustcore/RustChatEngine.kt` (`markOpen`, `notifier.messageReceived`, `FileIncoming`/`FileProgress`).
- Desktop notifications: `apps/desktop/src/lib/notifications.ts`, tray path in `apps/desktop/src-tauri/src/engine_host.rs` (`PageNotifier`).
- Rust engine notification decision point: `crates/privcord-engine/src/core/prefs.rs` (`notify_message_with_mention`), called from `core.rs` for direct, group, file and channel messages.
- Name-change notices to contacts: `crates/privcord-engine/src/core/profile.rs`.

## Not verified
Nothing from this session was tested on a physical phone or desktop by me. You reported earlier that everything worked, before the camera/gallery, emoji and notification changes.
