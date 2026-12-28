# Release 1.0 checklist

Written 14 December 2026 from the repository and from what the owner has tested by hand. A box is ticked only when the
evidence is named. Everything else says who has to do it.

## Done (evidence)
- [x] Everyday use works on the owner's phone: messaging, display-name updates, @ mentions, tappable links, attach menu
  (camera, gallery, files), background runner. *Tested by the owner, 14 Dec 2026, one phone.*
- [x] One Rust engine on both apps; the Kotlin engine and the Node relay are gone from `main` (no `relay/` in the tree).
- [x] Server identity pinning on "Use my server" (verified / new / unverified / changed states, Android and desktop).
- [x] Files up to 2 GB in a direct chat (stages 3 and #237); resumable transfers.
- [x] Windows updater refuses a mismatched or older signed update (unit tested).
- [ ] An independent security audit has not been done; the internal review is not a substitute (`AUDIT.md`).
- [ ] CI results apply to the commit that ran them. The current workflow runs a lighter set on pull requests and heavy
  jobs on pushes to `main` or explicit request; a green earlier run does not verify later code.

## Needs the owner
- [ ] **Real-device beta matrix** in [`docs/DEVICE_BETA_CHECKLIST.md`](docs/DEVICE_BETA_CHECKLIST.md): second Android OEM,
  cross-carrier/TURN connectivity, interrupted media, long-offline catch-up, and a 24-hour Linux/Windows endurance run.
- [ ] **Windows code-signing certificate** (SmartScreen warns on the unsigned installer). Configure `bundle.windows`
  signing in Tauri; see `docs/DEPLOYMENT.md` section "Code signing".
- [ ] **Android release keystore** created once, backed up in two places, and stored as the `DUOCHAT_KEYSTORE_*` CI
  secrets. Changing it later stops every installed phone from updating.
- [ ] **Real Windows Hello and Android biometric prompt** tried once each (`docs/KNOWN_LIMITATIONS.md`, section 6).
- [ ] **A group of 5+ real phones** sending text and a file (the 10-member limit is only simulated; see the beta matrix).
- [ ] **Decide on an outside security review** before the name "1.0" (the existing review is in-house).

## Needs a decision, then I can do it
- [ ] What 1.0 will **not** include, said plainly on the site: no iPhone or macOS chat app, no push service (a phone
  maker can still stop the background runner), groups of at most 10, 50 MiB files in groups.
- [ ] Version number: apps are `0.1.0` (`apps/android/app/build.gradle.kts`, `apps/desktop/package.json`,
  `apps/desktop/src-tauri/tauri.conf.json`). Bump all three together, plus the site, when 1.0 is cut.

## Open items in `docs/SECURITY_REVIEW.md` ("Open (not fixed yet)")
Six-word invites can be raced before the safety numbers are compared; a removed device keeps working until a friend sees
the newer list; app lock covers the screen, not the data. Each is a known limit, none is a data-loss bug. Decide which
must be fixed before 1.0 and which are documented.

## Release-candidate week
1. Cut `1.0.0-rc1` with the version bumps and signing in place.
2. Install it on real phones and PCs. Bug fixes only: no new features.
3. If a full week passes with no new bug, tag `1.0.0`.
