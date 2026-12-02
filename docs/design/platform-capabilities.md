# Android and desktop capability map

PrivCord uses the same Rust engine on Android and desktop, but each app has its own adapter and screens. This map records
which behavior should stay the same and which differences come from the operating system. Update it when adding or
changing a user-visible capability.

## Shared chat behavior

These capabilities should be available on both Android and desktop. Layout and input methods may differ, but behavior and
meaning should match.

| Capability | Shared engine surface | Android surface | Desktop surface |
| --- | --- | --- | --- |
| Direct and group chats; message history and pagination | `ChatEngineApi` / `PrivcordEngine` | `ChatScreen` | `ChatLayout`, `MessageList` |
| Text, replies, reactions, delete, search | `send`, `delete_message`, `react`, `search` | `ChatScreen` | `Composer`, `MessageList` |
| Files and voice notes; resumable transfer | `send_file`, media and file transfer operations | `ChatScreen`, `MemoryMedia` | `Composer`, `MessageList` |
| Account-level delivery plus known per-device receipts | `message_receipts` | Delivery details in `ChatScreen` | Delivery details in `ChatLayout` |
| Groups, membership, legacy-group recovery | group operations | `GroupScreens` | `GroupDialogs`, `PersonDialog` |
| Public channels and sender mute | channel operations | `ChannelsDialog` | `ChannelsDialog` |
| Device linking, recovery, and device removal | device-link and device-list operations | `DeviceLink`, `SettingsDialog` | `DeviceLinkDialog`, `SettingsDialog` |
| Pins, archive, quiet hours, chat mute and silent notifications | shared preferences | `ChatScreen`, `SettingsDialog` | `ChatLayout`, `SettingsDialog` |
| Media sync preference and local storage by chat | `set_sync_media`, `storage_by_chat` | `SettingsDialog` | `SettingsDialog`, `StorageByChat` |
| Backups, diagnostics, and engine self-check | backup and diagnostics operations | `BackupSection`, `DiagLogSection` | `BackupSection`, `DiagLogSection` |
| Connection policy, relay/store-forward, manual connection, Bluetooth, LAN | shared network config and transport callbacks | `SettingsDialog`, `ManualConnectDialog` | `NetworkSettings`, `ManualConnectDialog` |

## OS-specific behavior

These may differ where the operating system requires it. Keep the limitation visible and provide an equivalent path where
possible.

| Capability | Android | Desktop |
| --- | --- | --- |
| Device-link QR scanning | Camera scanner, plus paste/type fallback | Paste/type code; QR display |
| App lock | Android biometric/device credential prompt | No app-managed biometric lock; use OS account lock |
| Hide sensitive app content | Android secure-window flag | Native window/tray integration |
| Background lifecycle | Android background-work and notification limits apply | Tray/background process lifecycle |
| Permissions | Runtime Bluetooth, camera, notification, and media permissions | OS Bluetooth and file-picker permissions/capabilities |
| Navigation and input | Touch-first Compose layout, system back, text scaling | Keyboard/mouse navigation, resizable window, tray controls |

## Change checklist

When a shared engine operation or user-visible feature changes:

1. Update the Kotlin `ChatEngineApi` and Rust-backed Android adapter.
2. Update the TypeScript `ChatEngineApi` and Rust-backed desktop host adapter.
3. Check both screens expose the same behavior, status meaning, retry action, and error explanation.
4. Add a row or clarify the platform-specific exception here.
5. Keep OS-only capabilities behind platform adapters; do not create different chat or sync semantics in the UI.

Delivery terminology is account-level: “delivered” and “read” mean at least one recipient device acknowledged the message.
The receipt list identifies known devices, but cannot identify which device the person is currently using.
