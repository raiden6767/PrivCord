# Real-device beta checks

Automated tests cover the shared engine and platform decision rules. They do not cover OEM background limits, real carrier
NATs, Bluetooth radios, or long-running desktop behaviour. Run these checks on release candidates and record the app build,
OS version, device model, network type, result, and a redacted diagnostics export. Never include message text, account IDs,
invite codes, relay credentials, or recovery words.

## Account and history sync

- Link an Android phone, a second Android phone from another manufacturer, a Windows PC, and a Linux PC to one account.
- Add and remove a contact, create and rename a group, send text in both directions, react, delete for me, and delete for
  everyone. Confirm the chat-history check on each active device and inspect the contact/group lists.
- Keep each device offline in turn while changes are made elsewhere. Reconnect it after an hour and after a day. Confirm
  it catches up once the app runs, and that duplicates do not appear.
- Change the same synced setting on two devices while both are online. Confirm the documented last-writer behaviour and
  that the UI shows the resulting value consistently.
- Start two sends at nearly the same time from different devices. Confirm both appear once, with correct sender, order,
  and delivery state.

## Media and recovery

- Send a photo, a voice note, and a large direct-chat file. Pause the receiver's network mid-transfer, close and reopen
  the app, and verify transfer resume and file integrity.
- Repeat with `Sync files and voice messages` on and off. Verify history can match while media is intentionally paused,
  and the UI does not report missing bytes as a history mismatch.
- Fill the receiver's storage during a transfer, free space, and retry. Confirm the app explains the pause and resumes
  without corrupting or duplicating the file.
- Keep one device offline for more than a week, then reconnect it while another account device is online. Verify whether
  the sync log repairs the gap or reports a lost item; record the exact outcome.

## Connectivity

- Test same Wi-Fi, different home networks, two mobile carriers, and mobile data behind carrier NAT.
- For each run, record whether the link used LAN, Bluetooth, a direct WebRTC route, or TURN. Do not infer a successful
  route from signaling being online.
- Repeat a restrictive-network case with a reachable TURN server over UDP and TCP/TLS. Disconnect TURN mid-session and
  confirm retry, queued-message behaviour, and the error shown to the user.
- With internet disconnected, test LAN and Bluetooth sync. Confirm relays are not required for those paths.

## Background and desktop endurance

- On Android, run with screen on and off for 24 hours on at least two OEMs. Include battery saver, Data Saver, Wi-Fi to
  mobile handoff, force-stop, reboot, and a long idle period. Record when delivery resumes and whether opening the app
  catches up correctly.
- On Windows and Linux, leave the app open and then in the tray for 24 hours. Record CPU, memory, file handles, and network
  traffic at start and at regular intervals. Repeat after sleep/wake and network changes.
- If the desktop becomes unresponsive, capture the OS process/resource view and system logs before restarting it; the app
  may not have time to flush its last diagnostic events during a hard freeze.

## Release evidence

For each run, record pass/fail, timestamps, the route actually used, and any steps needed to recover. A CI pass is not a
substitute for these checks; hardware and network results belong to the exact build being considered for release.
