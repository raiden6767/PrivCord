# Matrix on the PrivCord server: plan

Chosen as the second protocol after Nostr (Matrix is the most used self-hosted chat protocol; XMPP was the smaller option).
A Matrix homeserver is a very large piece of work: this plan says what is built in which order, what is checked at each step, and
what is **not** promised. Nothing here is built yet.

## The rule for every step
It ships only when a real Matrix client library (matrix-js-sdk, run from `npm` in a test) can do the step against this server in
the repository's tests. "Passes our own tests" is not enough for a protocol other people's software speaks.

## Phases

1. **Door and identity** (smallest useful): `GET /_matrix/client/versions`, `/.well-known/matrix/client`, register and login
   (register only with one of the server's access tokens, so a home server is never an open sign-up), `whoami`, logout, profile.
   Not shown in the panel and not in any release until the whole list below passes: the phases are our milestones, not a half-product for users.
2. **Rooms on this server only**: create, join, invite, leave, send messages, `/sync` (long poll, incremental), message history.
   Storage on the existing disk store (redb) with the disk quota applying.
3. **Encrypted rooms**: the server only stores and passes what clients upload (device keys, one-time keys, to-device
   messages: `keys/upload`, `keys/query`, `keys/claim`, `sendToDevice`). It never sees message contents.
4. **Media** (`/_matrix/media`), with the per-user size cap and the disk quota.
5. **Federation** (talking to other servers): server keys, request signing, joining remote rooms, state resolution (v2).
   Part of the goal: "full or nothing". Checked against a real Synapse running next to ours (rooms joined both ways, messages
   both ways, a restart in the middle), because our own tests cannot show two implementations agree.

## Safety (same rules as the rest of the server)
Private by default (registration needs a token), per-address rate limits and the traffic/disk caps apply, no open federation
until phase 5 is chosen on purpose, nothing is exposed that the panel does not show.

## Not promised
Bridges, the push gateway and anything past what Element-class clients and Synapse peers use; VoIP signalling beyond passing
events (calls use the TURN role that already exists: `/voip/turnServer` is cheap and comes with phase 2).

## Order of work and the first deliverable
Phase 1 first, with the matrix-js-sdk test (login, whoami, versions) before anything else is added.
