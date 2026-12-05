# Desktop and Android: what each has

Both apps run the same Rust engine, so what differs is the screens. This list was made by reading the code and searching it, then checked against real screenshots of both apps (Android rendered with
Robolectric's native graphics, desktop in a browser, same sample data). "Checked" means a screen or string was found in the code; nothing here has been tried on a device.
Where the search was weak the row says so. Update it when a row changes.

## Desktop has it, Android does not (found)

| What | Notes |
|---|---|
| Network transparency page (what the app contacts and why) | `NetworkTransparency.tsx`. No Android equivalent found. |
| Transfers inbox (files in progress and received) | `TransfersInbox.tsx`. Android's inbox was removed from the app on `main` (see its `TransfersInbox` history); check what Android shows instead. |
| Command palette (Ctrl+K) | Desktop only on purpose: a phone has no keyboard flow for it. |
| Side details column for a friend or group | Desktop only on purpose: on a phone the friend screen is already a full page. |

## Android has it, desktop does not (found)

Nothing found. (An earlier version of this list said Android can forward a message; it cannot. `ShareToChat.kt` is for sharing *into* PrivCord from other apps.)

## Neither has it

| What | Notes |
|---|---|
| Forwarding a message to another chat | Not in either message menu. |
| Editing a sent message | Not in the engine API or either screen. |
| Disappearing messages | Not found in either app. |

## Both have it, but check they match

| What | Notes |
|---|---|
| First run | Same steps (twelve words, "I have written them down", type two words) and the same wording for the shared lines; `contracts.test.ts` checks the wording. |
| Connection stage per friend | Same steps and sentences in the friend's details and in the chat header; `contracts.test.ts` checks the wording. |
| Settings sections | Profile, Appearance, Notifications, Backup, Devices and Connection are named the same. Desktop also has Privacy and About as sections; on Android these live in cards (Privacy checkup, About tools). A contract test now covers the names that match. |
| Friend details | Both: rename, safety numbers, reset connection, remove friend. Reached by different gestures. |
| Pin and archive | Both can pin from the chat list row. Archive is in the chat's "More" menu on desktop; whether Android offers it on the row was not checked. |
| Mentions-only and quiet hours | Both have them. Same words not checked. |
| Scheduled messages, voice notes, drop-send, file transfer | Both have them. Not compared in detail. |
| Chat list | Same filters (All, Unread, People, Groups; Android shows them once there is something to filter), same search with a magnifier, and one "New chat" entry with Add a friend, New group (needs a friend first) and Public channels. `contracts.test.ts` checks the names. |
| Message box | Same layout: a tonal field with attach and text (and Send later once there is text), and one round button beside it that is the microphone while the field is empty and Send once there is text. The counter shows only near the limit. |
| Add a friend | Same headings (My invite, Their invite), numbered six words and the same safety sentence; desktop shows both side by side, Android as two tabs. `contracts.test.ts` checks the wording. |
| Group members | Same rows in the group's details: avatar, name ("You" for yourself), then "Admin · Added by … · Connected", and "Group only: no direct chat unless you swap invites" where that applies. |
| Empty states | Same sentences for a failed message ("Not delivered · Retry"), an empty chat ("Say hello", end-to-end encrypted and kept only on your device) and an empty search ("Nothing matches …"). `contracts.test.ts` checks them. |
| Chat screen | Same "Sealed" chip, a plain day label, flat own bubbles; message actions show on hover on desktop and on long-press on Android. |

## The shared baseline

The two apps are meant to be one product in two layouts, not copies of each other. The baseline both follow: the same names and
wording, the same starts (a single "New chat" menu), the same filters and the same flat look. Layout may differ where the device
differs (a side-by-side window on desktop, one page at a time on a phone). When one app lacks something basic, add it to that
app rather than removing it from the other (the Unread filter was added to Android this way).

## Weak spots in this list

- Searches by word miss features that are named differently on each side (for example, Android names the safety-number check
  differently from the desktop). Treat a row as a lead until someone opens both screens.
- No row covers things only visible at run time (animations, focus order, layout on a small window).

## How it is kept honest

`apps/desktop/src/lib/contracts.test.ts` already checks the device-link stages and error tables for drift. It now also checks the
Settings section names that both apps share. Add a check there when a row above is fixed.
