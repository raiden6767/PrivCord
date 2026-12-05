---
version: 1
slug: "src-components-firstrun-tsx"
primary_target: "src/components/FirstRun.tsx"
related_targets: []
---

# First run (desktop)

Scope: the first-run flow of the PrivCord desktop app (Windows, Linux). Mode: Operate (a short task, then out of the way).

## Audience, task, constraints
A new person on a computer: either they will chat mostly here, or they are linking a computer to a phone they already use. The task: get an identity, save the 12 words knowingly, and reach a first friend, in as few steps as honesty allows. Three starts, equal weight: create, restore from the 12 words, link to a device already in use. Engine facts that must stay true: the phrase is shown once and is the only way back; "I have saved it" is a deliberate act; no account, no server.

## Direction contract
THESIS: The first screen is a welcome with one plain promise and three starting points, not the recovery phrase; the phrase appears only when it is explained and the person is ready to write it down. Refuses the category default of a security-warning wall followed by a form.
OWN-WORLD: Plum and paper, from Android: warm paper ground (#F7F3EE), ink text, plum (#7A3E73) for the one main action, apricot (#F2A65A) only for "new"; near-black #131112 by night; Figtree throughout; 16px controls, 24px cards, no shadows, no gradients, no glow. A left rail of the three starting points with the active step marked; the content column stays narrow and calm. The mark and wordmark as in the app.
STORY: You are about to talk to your people with nobody in between. Your identity is twelve words that you own. You will write them down once. Then you add a friend.
EXPECTED FEEL: Calm, plain, a little warm. Competent. Never alarming.
RESPONSIVE/PLATFORM: Desktop window from 800 px wide; keyboard-complete (Enter continues, Esc goes back, focus visible); light and dark by system with no flash.
ANTI-GOALS: Slack-clone chrome; warning boxes as the first thing; a tutorial carousel; decorative gradients; emoji.
