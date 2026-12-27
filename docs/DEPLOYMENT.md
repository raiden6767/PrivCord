# Deployment guide

DuoChat has three things you may deploy. Only the apps are required; everything else is
optional infrastructure you can host yourself or leave to the public defaults.

| Component | Required | Where it runs |
|---|---|---|
| Windows desktop app | yes (or Android) | each user's PC |
| Android app | yes (or desktop) | each user's phone |
| Relay (signaling / store-and-forward) | no | a small server you control |
| TURN server | no, but needed on strict networks | a server with a public IP |

Be clear with users about what they are trusting: see [CONNECTIVITY.md](CONNECTIVITY.md).

## 1. Release checklist

1. (License: Apache-2.0, already in `LICENSE`.)
2. Bump the version in one pass: `package.json` (root and `apps/desktop`, which feeds the
   in-app version), `apps/desktop/src-tauri/tauri.conf.json`, `apps/desktop/src-tauri/Cargo.toml`,
   `apps/android/app/build.gradle.kts` (`versionName`, **and increase `versionCode`**).
3. `npm ci && npm run typecheck && npm test && npm run build:desktop`
4. Android: `cd apps/android && ./gradlew :app:testDebugUnitTest :app:assembleRelease -Pduochat.ciSign=true`
5. Tag `vX.Y.Z` and push the tag: `.github/workflows/release.yml` builds the installer,
   the Android bundle, and the relay image.
6. **Test the signed artifacts on real machines** before announcing (see section 6).

CI (`.github/workflows/ci.yml`) runs steps 3 to 5 on every pull request, plus a Windows
`cargo check` of the Tauri crate.

## 2. Windows desktop app

Prerequisites on a Windows build machine: Node.js 20+, Rust (stable, MSVC toolchain), the
Visual Studio Build Tools "Desktop development with C++" workload, and WebView2 (preinstalled
on Windows 11).

```bash
npm ci
npm run tauri:build      # NSIS installer in apps/desktop/src-tauri/target/release/bundle/nsis/
```

* The installer is per-user (`installMode: currentUser`), no admin rights needed.
* **Code signing.** An unsigned installer triggers Windows SmartScreen warnings. Obtain a
  code-signing certificate and configure Tauri's `bundle.windows` signing
  (`certificateThumbprint` / `signCommand`); see the Tauri 2 docs. Never commit the
  certificate.
* The webview's Content-Security-Policy (`tauri.conf.json`) allows `wss:`/`ws:` connections so
  the app can reach the signaling relays you configure. WebRTC and Bluetooth are not governed
  by it.
* Secrets (identity keys, the database encryption key) are stored in the Windows Credential
  Manager. Messages are in a local SQLite database, encrypted by the app.
* Bluetooth uses `btleplug` (central role only). Windows needs a Bluetooth 4.0+ adapter.
  **Untested on real radios.**

## 3. Android app

Prerequisites: JDK 17, Android SDK 35 (Android Studio or the command-line tools).

```bash
cd apps/android
./gradlew :app:testDebugUnitTest
./gradlew :app:assembleDebug          # debug APK
./gradlew :app:bundleRelease          # Play Store bundle (.aab)
./gradlew :app:assembleRelease        # release APK
```

* **Signing.** Create a release keystore once and keep it (and its passwords) in a password
  manager. Losing it means you can never update the published app. Never commit it.
  The release workflow reads `DUOCHAT_KEYSTORE_B64`, `DUOCHAT_KEYSTORE_PASSWORD`,
  `DUOCHAT_KEY_ALIAS`, `DUOCHAT_KEY_PASSWORD` from repository secrets.
* TURN defaults can be baked in at build time through `local.properties`
  (`turn.url`, `turn.username`, `turn.credential`); users can also change STUN and TURN in
  the app. Do not ship long-lived TURN credentials in a public build.
* The release build shrinks with R8 (`-dontobfuscate`, keep rules in `app/proguard-rules.pro`) and includes only
  the arm CPU types. CI test builds pass `-Pduochat.ciSign=true` to sign with the committed debug key; a real release
  is signed only with the key from the secrets above. The Rust core must be in `app/src/main/jniLibs` first (CI does
  this with `cargo ndk`; see [rust/ANDROID.md](rust/ANDROID.md)).
* Android can stay connected, let Android schedule periodic checks, or use optional push wake with a self-hosted relay.
  **Settings → Notifications → Background delivery** selects the mode. **Battery test** keeps two local runs for comparing them.

## 4. Server (optional): `privcord-server`

Use this if you do not want to depend on public Nostr relays for signaling, or if you want store-and-forward on
infrastructure you control. It is **one Rust program** (no Node.js, no other runtime): the signaling relay, an optional
Nostr relay, an optional TURN/STUN server for phones that cannot connect directly, automatic HTTPS and an admin panel.
Full details: [`crates/privcord-server/README.md`](../crates/privcord-server/README.md).

```bash
privcord-server init            # writes privcord-server.toml (private by default: an access token is generated)
privcord-server serve
```

Docker (runs as a non-root user; first create the settings file on the volume):

```bash
docker build -t privcord-server -f crates/privcord-server/Dockerfile .
docker run --rm -v privcord-data:/data privcord-server init
docker run -d --network host -v privcord-data:/data privcord-server
```

Then enter the server's address under *Settings > Network > your own relay*.

* The relay is **not** a way to carry live chat traffic: it only passes sealed signaling blobs. TURN, when you enable it,
  relays encrypted media/data for phones that cannot reach each other.
* It sees mailbox hashes, blob sizes and timing; it cannot read blobs (they are sealed to the recipient and signed by
  the sender).
* Store-and-forward is a setting (`relay.store_and_forward`). When on, sealed messages are kept on disk for up to 7 days;
  keep `/data` on a persistent volume.
* Health check: `GET /healthz`. Put it behind a firewall or give it access tokens if you do not want it public.

### Optional Android push wake

1. On the phone, install a UnifiedPush distributor that supports raw HTTPS wake messages, such as ntfy. In PrivCord,
   add your self-hosted PrivCord relay, enable store-and-forward, then choose **Push wake** under **Background delivery**.
2. Choose a distributor and use **Copy relay configuration** once it registers. Save that JSON array to a file readable
   only by the relay service account. For several phones, put each phone's binding object in the same JSON array.
3. Add the file's absolute path inside the existing `[relay]` section of `privcord-server.toml`, then restart the server.

   ```toml
   push_wake_file = "/var/lib/privcord/push-wake.json"
   ```

4. Close PrivCord on the phone and have a contact who uses this relay send a message. The distributor wakes an Android
   background check, which fetches and verifies the sealed message before PrivCord shows a notification. Android can
   defer that check. Periodic checks also cover public relays, missed wake hints, and older contacts using public inboxes.

The relay sends an opaque wake token to the distributor. The distributor sees the destination and wake timing. Only the
configured private inboxes on this relay trigger wakes. Keep the bindings file private and replace a phone's entry if its
distributor endpoint or private inbox changes. Remove its entry when disabling push for that phone. No push provider or
provider account is required for the other delivery modes.

## 5. TURN server (optional, recommended for strict networks)

Without TURN, two devices behind symmetric NAT or restrictive firewalls cannot connect
directly. A TURN server relays the **already end-to-end encrypted** stream; it can see
metadata but not content. Run `coturn`:

```ini
# /etc/turnserver.conf (minimal; adapt)
listening-port=3478
tls-listening-port=5349
fingerprint
lt-cred-mech
user=duochat:CHANGE-THIS-LONG-RANDOM-PASSWORD
realm=turn.example.org
cert=/etc/letsencrypt/live/turn.example.org/fullchain.pem
pkey=/etc/letsencrypt/live/turn.example.org/privkey.pem
no-multicast-peers
denied-peer-ip=10.0.0.0-10.255.255.255
denied-peer-ip=172.16.0.0-172.31.255.255
denied-peer-ip=192.168.0.0-192.168.255.255
```

Open UDP/TCP 3478, TCP 5349 and a UDP relay port range. Then add
`turn:turn.example.org:3478` (and `turns:turn.example.org:5349`) with the username and password
under *Settings > Network*. Use *Always relay* to hide users' IP addresses from each other.

## 6. Verify a real deployment

The development sandbox could not test these; do them before you call a build production-ready.

- [ ] Install the **signed** Windows installer on a clean machine; first-run phrase flow works;
      data survives a restart and is not readable as plain text on disk.
- [ ] Two devices on **different** networks (for example mobile data and home Wi-Fi) connect
      and message. Open *Settings > Connection* and record the reported path
      (*Direct, peer to peer* vs *Relayed through TURN*).
- [ ] The same pair with only TURN reachable (block UDP) still works and reports *Relayed*.
- [ ] Disable all internet on two nearby devices: Bluetooth connects (needs a phone as the
      peripheral side) and the path says *Bluetooth, no internet*. Android Bluetooth must not
      be enabled in a release until it has the secure-channel port.
- [ ] Kill the app on one side, restart: the pair reconnects automatically.
- [ ] Android install on a physical device; Room migration from any previous build.

## 7. What is *not* provided

The project currently publishes Android, Windows, and Linux apps. Local erasure affects the device where you run it.

## Cross-platform test prereleases

Use the **Publish test prerelease** workflow to assemble packages from a single verified source commit. Create a lightweight tag named `test-<commit prefix>` at that commit. Supply run IDs for CI and Android Test builds. Add Linux desktop and Server binaries run IDs when available. An expanded prerelease must include every package already published with the same checksum. The workflow waits for in-progress inputs and requires each to succeed. Run Linux desktop against the test tag and leave server publishing disabled. The prerelease workflow checks the source commit and upstream checksums, creates a combined `SHA256SUMS`, and records `SOURCE_COMMIT` with the APKs, Windows installer, Linux packages, and server binaries. Android packaging signs with the test certificate when release credentials are unavailable. Windows test installers are unsigned.


## PrivCord2 update channels

The **Publish test prerelease** workflow advances the `Android-Test/android.json` manifest after publishing a verified test release. The two APK entries point to immutable `test-<commit>` release assets for ARM64 and ARMv7. Only APKs with the repository test certificate qualify for this feed. Re-publishing an older source release can add packages without rolling back the feed. To publish Android first, select **android_only** and supply the matching main CI and Android Test builds runs. This mode requires the Android unit tests and APK job and the Android emulator launch job to pass. A later full run can add the Windows and Linux packages to the same prerelease.

An Android test build opts into this channel at build time when CI uses the repository test certificate. Install an update-enabled build once to migrate from older test APKs. Later checks run on foreground entry and about every six hours while open. The app verifies the APK checksum and Android confirms the install under its normal package-signature rules. Stable Android binaries use `Android/android.json` and the release certificate.

Windows checks `PrivCord2/releases/download/Windows/latest.json`. Publishing that feed requires a Tauri private signing key that matches the application's configured update public key. Linux users install the published packages through their package manager.

Updates contact GitHub. Private Network, Offline Only, Bluetooth Only, Tor, and Hide my IP pause public update checks and downloads.
