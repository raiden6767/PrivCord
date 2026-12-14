# PrivCord help and setup

PrivCord is an end-to-end encrypted messenger for Android, Windows, and Linux. This guide covers installation, linked devices, connection problems, and running your own relay.

## Install PrivCord

| Platform | Download and installation |
| --- | --- |
| Android | Download [PrivCord.apk](https://github.com/raiden6767/PrivCord/releases/tag/Android). If Android asks, allow installation from the app you used to open the APK. |
| Windows | Download [PrivCord-setup.exe](https://github.com/raiden6767/PrivCord/releases/tag/Windows). See the [Windows install notes](https://raiden6767.github.io/PrivCord/download/) for the SmartScreen prompt. |
| Linux x86-64 | Pick the Debian or Ubuntu, Fedora, or Arch package from the [Linux release](https://github.com/raiden6767/PrivCord/releases/tag/Linux). Install it using the command for your distribution on the release page. |

On your first device, write down the 12 recovery words and store them privately. You will need them to recover your identity if you lose access to your device.

## Link your phone and computer

1. Open **Link a device** on the new device and display its QR code.
2. On the device that already has your identity, open the linking screen and scan the code.
3. Type the six digits shown on the existing device into the new device. Leave both apps open while the first sync runs.
4. Open the same conversation on both devices to check that recent messages appear.

If linking stalls, check that both apps can reach a relay, update both apps, and try a new linking code. The [linked-device guide](https://github.com/raiden6767/PrivCord#multi-device-sync-one-account-on-your-phone-and-your-pc) explains what syncs and how to remove a lost device.

## Fix a connection problem

- **A friend looks offline.** Open both apps, confirm each device has internet, then try the conversation again. If it works on Wi-Fi and fails on mobile data, try changing networks or [configure TURN](https://raiden6767.github.io/PrivCord/server/) to help the devices connect.
- **Messages arrive only while the Android app is open.** Check notification permission and choose **Always connected** under Background delivery. Some phones also restrict background battery or network use.
- **A linked device is missing messages.** Open both apps and let them reconnect. Check the diagnostic log in Settings if recent messages continue to differ.
- **Report a repeatable problem.** Include the app version, device and OS, and the steps that led to it. Review logs before sharing them and leave out recovery words and access tokens. [Open an issue](https://github.com/raiden6767/PrivCord/issues/new/choose).

## Run your own server

The [Server setup guide](https://raiden6767.github.io/PrivCord/server/) has copyable commands for Linux, Windows, and macOS. It covers downloading the server, setting up an admin account, issuing device tokens, and connecting the apps over HTTPS. The [server reference](https://github.com/raiden6767/PrivCord/blob/main/crates/privcord-server/README.md) covers TURN, storage, and backups.

## Learn more

- [Frequently asked questions](https://raiden6767.github.io/PrivCord/faq/)
- [Release notes](https://raiden6767.github.io/PrivCord/changelog/)
- [Known limitations](https://github.com/raiden6767/PrivCord/blob/main/docs/KNOWN_LIMITATIONS.md)
- [Security policy](https://github.com/raiden6767/PrivCord/blob/main/SECURITY.md)
