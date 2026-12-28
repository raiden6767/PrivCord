# Product

PrivCord is a private messenger with no company in the middle: messages are sealed on the sender's phone, carried by relays that cannot read them, and the apps work without accounts or phone numbers. Anyone can run their own relay (and TURN and Nostr) with `privcord-server`.

## Users of the server's admin panel

- **A person running a server for themselves, family or friends**, often a beginner on a home machine or a small VPS. They open the panel rarely: to get the addresses for the apps, make a token for a friend, or check it is healthy. They should never need to know what a mailbox quota is.
- **An experienced operator** who wants limits, rules, moderation and several admins with roles.

## What the panel is for

Connect the apps to this server, control who may use it, keep it healthy, and clear data on purpose. The important and irreversible things (clear stored messages, clear events) are at the top of Settings, not buried.

## Tone

Plain words. Say what a control does, not what it is called in the code. Honest about risk (an open server, a self-signed certificate). No marketing voice inside the tool.

## Constraints

- Served by the server program itself: plain HTML, CSS and JavaScript, no framework, no build step, nothing loaded from anywhere else (strict content-security-policy), fonts and icons embedded.
- Works on a phone and on a desk, in light and dark, by keyboard and with a screen reader.
- Beginners see little; an Advanced switch shows the rest.

## Anti-references

Generic SaaS dashboards: grids of identical stat cards, neon-on-black "terminal" styling, glowing edges, emoji icons, modals for everything.

## The messenger apps (desktop and Android)

PrivCord is one product on two platforms. The phone leads; the desktop must read as the same product, never as a port.

- **Who:** people who want private chat with friends and family without accounts or phone numbers. Some are technical, most are not. On the desktop they are two kinds of person: those who will chat mostly from the computer, and those who keep it as a companion to the phone (longer typing, files from the computer). The first run has to serve both.
- **Identity shared with Android ("plum & paper"):** a warm paper ground by day and a warm near-black by night, ink text, Figtree for every word. Plum is yours (your messages and the main action on a screen); apricot is "new" (unread counts, reactions you gave). Everything else is ink on paper, so the two colours keep their meaning. Surfaces step by tone, not shadow. Both apps already run it: Android from `ui/Theme.kt`, the desktop from `lib/themes.ts` and `look.css` (the indigo tokens left in `styles.css` are only a fallback). What differs between the two is structure and flow, not colour.
- **What the desktop adds:** structure built for a keyboard, a wide window and a mouse (Ctrl+K, panels instead of modals, drag and drop, the tray), not a stretched phone layout.
- **Tone:** plain words. Say what protects the person before how it works; the 12 words are explained once, at the moment they matter, not as a warning wall on the first screen.
- **Anti-references:** a Slack, Discord or WhatsApp lookalike with no character of its own; a first run that is a security warning or a wall of key jargon; long tutorials before a person can chat; glow, decorative gradients, emoji icons, modals for everything.

## Planned assistant

- **Donny** is an optional built-in assistant with a visible **AI** label in its chat and on its replies.
- Let users connect Donny with their own provider API key or a local LLM endpoint. Support local models through a compatible local API and evaluate an on-device runtime separately.
- Let Donny receive images and common files alongside text, and return images and downloadable files when the selected model supports them. Use the app’s attachment previews and download controls, and show when a model cannot handle a file type.
- Show a typing animation while Donny prepares a reply. Stop the animation when the reply starts streaming, completes, is canceled, or fails.
- Keep model credentials in secure storage. Let users choose which messages to share with Donny, and show where the prompt will be sent before an external provider receives it.
