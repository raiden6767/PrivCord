# The PrivCord relay protocol

What the relay (`crates/privcord-server/src/relay.rs`) and its clients (`crates/privcord-engine/src/signaling/mux.rs`,
`crates/privcord-domain/src/signaling.rs`) promise each other. Every rule below has a test named in the last column; a rule
without a test is marked **untested**.

Frames are JSON objects sent as WebSocket **text** frames, at most 64 KiB + 1 KiB. A binary frame is answered with
`err "text frames only"`. A JSON array is a Nostr frame, not ours.

## Mailboxes and blobs

A mailbox is a name (1..128 characters) derived from a contact's key. A blob is a sealed message, already encoded by the
sender; the relay never reads it. A blob is at most 64 KiB encoded. Sender, relay and receiver use the same limit.

## Client to relay

| Frame | Meaning |
|---|---|
| `{op:"sub", mailbox, since}` | Listen on `mailbox`; first send what is stored there with a relay time greater than `since` (ms). |
| `{op:"unsub", mailbox}` | Stop listening. |
| `{op:"put", mailbox, id, blob, ttl, kind}` | `kind` is `sig` (live only, ttl up to 120 s) or `msg` (stored for an absent listener, ttl up to 7 days). |
| `{op:"del", mailbox, id}` | Accepted for old clients; deletes nothing (`deleted:false`). Messages leave by expiry. |

## Relay to client

| Frame | When | What the client must do |
|---|---|---|
| `{op:"event", mailbox, id, blob, ts}` | A live or stored blob. | Hand it on once (dedupe by content). |
| `{op:"ok", mailbox}` | Answer to `sub`, **after** every stored item was sent. | The mailbox is held; its stored items have all arrived, so the newest `ts` seen is a safe position. |
| `{op:"ok", id, delivered}` | Answer to `put`. `delivered` counts the connections that were handed the frame. | An explicit zero leaves a live-only `sig` eligible for the existing short retry if no other relay accepts it. Stored messages and acknowledgements from older relays without a count still count as accepted. |
| `{op:"err", reason, id?, mailbox?, retry_ms?}` | A refused frame. `id` for a put, `mailbox` for a sub, `retry_ms` when rate limited. | Settle the put with the reason, or ask for the mailbox again after at least `retry_ms` (own backoff 2 s doubling to 30 s; 5 min after "too many subscriptions"). |
| `{op:"unsubscribed", mailbox}` | Answer to `unsub`. | Forget the mailbox on this link. |

An `err` that carries neither `id` nor `mailbox` (a frame too large to read, or bad JSON) cannot be matched to a request; the
client ignores it and relies on its own timeouts.

## Connections

* The client keeps one connection per relay however many mailboxes it listens on, and listens on at most 20 per connection.
* A dropped connection is reopened after 1 s, doubling to 30 s. The wait is reset only after the link stayed up 20 s: a server
  that accepts and drops at once is not asked every second.
* A handshake refused with HTTP 401/403 is retried after 5 minutes; 429/503 after 1 minute.
* A reconnect asks `since` = (newest item received before the relay's `ok`) - 5 s. Before any `ok`, or against a relay that
  answers `ok` without a mailbox, `since` is 0 and everything stored is sent again (and dropped as a duplicate).
* The relay pings every beat and drops a connection that stays silent; the client replaces a link silent for 55 s.

## Limits the relay applies

Frames per minute per address (IPv6: per /64), mailboxes per connection, stored messages per mailbox (500) and per address,
total stored bytes, bytes queued per connection (a reader that never reads is cut off). The numbers are admin settings.

## Tests

| Rule | Test |
|---|---|
| refused `sub` and rate limit name mailbox and wait | `abuse.rs::a_refused_subscription_names_its_mailbox_and_says_when_to_come_back` |
| binary frames refused; `delivered` on a `put` | `abuse.rs::binary_frames_are_refused_and_a_live_put_says_how_many_heard_it` |
| refused `sub` retried, backoff grows, unsub cancels | `engine/tests/mux.rs::a_subscription_the_relay_refuses_is_asked_again_later`, `a_refusal_for_a_mailbox_we_stopped_listening_to_is_ignored` |
| subscription limit waits 5 minutes | `mux.rs::a_relay_that_says_it_holds_no_more_subscriptions_is_not_asked_every_half_minute` |
| Nostr `CLOSED` retried | `mux.rs::a_nostr_relay_that_closes_our_subscription_is_asked_again_later` |
| reconnect backoff only resets after a stable link | `mux.rs::a_server_that_drops_us_the_moment_we_connect_is_not_hammered_once_a_second`, `a_link_that_stayed_up_starts_over_with_a_short_wait` |
| HTTP 401/403/429/503 waits | `mux.rs::a_refused_login_waits_minutes_not_seconds_and_a_busy_server_waits_a_minute`, `desktop-host native_signaling::handshake_tests` |
| a live put can retry when nobody heard it | `mux.rs::live_put_can_retry_when_no_one_is_listening`, `real_mux.rs::a_live_signal_retried_after_the_recipient_subscribes_gets_through` |
| position after reconnect | `mux.rs::a_reconnect_asks_only_for_what_is_newer_than_what_was_safely_received`, `a_drop_in_the_middle_of_a_replay_does_not_skip_what_had_not_arrived` |
| a put is stored once and delivered live | `crates/privcord-server/tests/mailbox_integrity.rs` |
| the client the apps use, against the real server: stored delivery, `ok` per mailbox, a reconnect asks only for what is newer | `engine/tests/real_mux.rs`, `desktop-host/tests/native_signaling.rs` |

**Not tested against a real server:** the Android adapter (`RelaySockets.kt`; it compiles, nothing more is shown); a refused
subscription retried against the real server (engine unit test only).

**Note:** the older single-mailbox clients (`hub`, `relay`, `nostr`) and the tests that exercised only them were removed; `mux.rs`
is the one client. Its Nostr side is tested against the Nostr relay built into `privcord-server` (`real_mux.rs`), not against
an independent relay.
