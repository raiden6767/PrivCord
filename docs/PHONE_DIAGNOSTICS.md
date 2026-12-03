# Android phone diagnostics

On a build containing this feature, open **Settings → About PrivCord** with Advanced settings enabled. Choose **Run on this phone**, or pair with a willing friend for an end-to-end test. Both people need the same test build and must already be connected as friends in PrivCord.

1. Both phones open Phone diagnostics and select the other person.
2. On one phone tap **Host test and show code**. Share the temporary code with the other person. On their phone enter it and tap **Consent and join test**. Keep both screens open.
3. Both phones run the built-in engine checks and exchange generated text, a PNG, an AAC voice note and a small file using the real chat engine. Each phone independently checks the incoming text and exact attachment bytes. The UI reports a missing peer result separately; either phone can still save what it has.
4. Tap **Save diagnostics ZIP**. The ZIP includes the app build, Android API level, per-step results and durations. If the other phone's summary arrived, it also includes that summary. It does not include names, addresses, chat content, test payloads, keys, run codes, contact IDs, or raw logs. Test messages and files themselves remain in the selected chat as ordinary messages and may sync to linked devices.

The on-phone checks run the isolated Rust probe and the built-in identity, storage, clock and outbox checks. This does **not** run the desktop/JVM test suite or prove that the phone rendered an image, played audio, recovered after restart, or used a particular network path. For Bluetooth specifically, configure both devices for the desired transport before running the suite; the separate four-phone [mesh field test](MESH_FIELD_TEST.md) is still needed to verify multi-hop delivery.

## Physical-phone acceptance checks

- On each of two phones, finish a solo run and save a ZIP that opens.
- Use a direct friend chat on both phones. Have phone B join with the wrong code first: no test fixtures should be sent by phone A. Then re-run with the correct code and verify both archives report received text, image, voice note and file.
- Repeat with one phone disconnected during the transfer. A timing or delivery failure must not show as passed; save both partial ZIPs if the reports cannot travel back.
- Verify that generated voice and image files open in the chat UI. That is a manual check, not part of the byte validation.
