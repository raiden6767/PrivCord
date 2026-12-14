# Profile pictures: plan

Status: proposal, nothing built. Decide the open questions at the end first.

## Goal
Let a person set a picture that their friends see next to their name, without any server ever seeing it.

## Principles
- **No server in the middle.** The picture travels inside the encrypted friend connection (the same sealed messages as chat), never as a plain file on a relay.
- **Friends only by default.** A picture is sent to people you have added. Groups are a separate switch (see questions).
- **Small and boring.** One fixed size, one format, re-encoded on the sender's device.

## Design
1. **Format.** Square crop, 256 x 256, WebP (JPEG fallback), at most 24 KB. Re-encoding on the sender strips EXIF (location, camera) and any odd chunks.
2. **Where it lives.** A new optional field on the profile the app already shares with a friend (display name): `avatar: { hash, bytes }`. The hash is of the picture bytes.
3. **Transfer.** Send the profile with only the hash. The friend asks for the bytes when it does not have that hash; the sender replies once over the same encrypted channel. Changing the picture changes the hash, so friends refetch; unchanged pictures are never resent.
4. **Receiving safely.** Treat the bytes as untrusted: check size and hash first, decode with a bounded decoder (max 256 x 256, max 24 KB), reject anything else, never decode before the hash matches what the profile announced. Decode in the Rust engine so both apps share one path.
5. **Storage.** Kept encrypted with the rest of the friend's data; deleted when the friend is removed. Included in the backup.
6. **Display.** Circle avatar in the chat list, chat header and settings; fall back to the current initial-on-colour tile when there is none or it fails to decode. Honour reduced motion; no animation needed.
7. **Controls.** Settings: choose / change / remove picture. "Who sees it": friends (default) or nobody. Removing sends an empty avatar so friends drop it.

## Work breakdown
1. Engine (Rust): avatar field, hash-pull exchange, bounded decode + re-encode helper, storage, tests (oversize, wrong hash, corrupt bytes, change and remove).
2. Protocol: document the field and the pull message in `docs/` and `packages/protocol`.
3. Android: picker (system photo picker, no storage permission), square crop, avatar composable, settings row.
4. Desktop: file picker and crop, same avatar component.
5. Tests: unit tests per layer, one render test per app, one end-to-end between two simulated devices.
6. Changelog note and wiki line.

## Risks
- **Abuse.** Someone sends an offensive picture. Only friends can send one; a block or remove-friend clears it. Add "hide pictures" in settings.
- **Decoder bugs.** Image decoders are a classic attack surface. Mitigation: size caps before decoding, re-encode, and decode in Rust with a maintained crate.
- **Traffic.** At most 24 KB per friend per change; negligible.
- **Old app versions.** They ignore the unknown field; no break.

## Open questions
1. Friends only, or also people in the same group?
2. Is a picture also allowed on a server profile (not just friends)? Default: no.
3. Animated pictures? Default: no, still images only.
