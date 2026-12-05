# Server benchmarks: what was measured, what was not

One shared 4-vCPU container, load generator on the same machine, release build. Run it yourself:
`scripts/bench-relay.sh [pairs] [msgs]` (`SERVER_PIN=0 LOAD_PIN=1,2,3` pins the server to one core, roughly a Raspberry Pi class
of single-core speed; it is not a Pi: memory bandwidth and storage differ).

## Measured

| | PrivCord server (Rust) | Node relay (removed since; history) | coturn 4.6 (apt) |
|---|---|---|---|
| binary on disk | 8.8 MB, one file, no libraries | needs Node 22 (~100 MB) | 0.5 MB + shared libraries |
| start until it answers | 7-11 ms | 72-150 ms | not timed |
| idle memory (relay) | 7.4-8 MB | 62-67 MB | 16.9 MB (TURN only) |
| 20,000 x 2 KiB messages, 200 pairs, server on all cores: CPU time / peak memory | 0.28 s / 35 MB | 0.89 s / 94 MB | n/a |
| the same, server pinned to one core: CPU time / peak memory | 0.22 s / 49-54 MB (after write batching; 0.37 s before) | 0.90 s / 77 MB | n/a |
| the same run: wall time | 0.2-1.05 s (19k-96k msg/s, varies run to run) | 0.65-0.75 s (27k-31k msg/s) | n/a |
| delivery time under that burst, median | 40-133 ms | 2-14 ms | n/a |
| one message at a time, median | 0.13 ms | 0.12 ms | n/a |

## What this says, honestly

* Footprint and CPU cost: the Rust server wins clearly (a quarter to a half of the CPU, a tenth of the idle memory, starts in
  under 10 ms, one file to copy). That is what matters on a Pi or an old laptop.
* Burst latency is **not** a win. When 400 connections flood 20,000 messages at once, this server's median delivery time is
  tens to over a hundred milliseconds, against a few milliseconds for the Node relay, although the server is not CPU-bound
  (0.22 s of CPU in about 1 s). One message at a time they tie. The cause is not found. TCP_NODELAY is on, backpressure only starts at 32 MiB, and
  flushing once per message was one cost (fixed: frames waiting behind one now go out together), but the median did not move.
  The README's earlier guess that the test client is the limit is unproven. This needs a measurement by a client that is not
  this test (for example `tcpdump` timestamps, or another client). Treat "faster than Node" as true for CPU and memory only.
* The earlier "FAILED" in the pinned run was the benchmark's own settings: the per-address connection cap added with the
  hardening (100 HTTP connections from one address) dropped the load test's 400 connections. The script now lifts it.

## Nostr relays, same load, same machine

`tests/nostr_load.rs` aimed at each server as a separate process (`NOSTR_URL=ws://host:port cargo test -p privcord-server --release
--test nostr_load -- --ignored --nocapture`): 200 listeners and 200 publishers, 20,000 live events; 20,000 events stored from 20
connections; 2,000 queries of 50 events; one event at a time. strfry and nostr-rs-relay were built from their current `master`
(shallow clones, release builds), with their defaults except for lifted rate limits. PrivCord has two default protections that
the test would trip, so for this run `events_per_minute_per_ip` and `reqs_per_minute_per_conn` are 0 (they are on in a normal
install, and the second one's default of 600 requests a minute is what ended an earlier run).

| | PrivCord server | strfry | nostr-rs-relay |
|---|---|---|---|
| live events delivered | 18,000-42,000/s (varies by run) | 16,500/s | 13,400/s |
| events stored, accepted | 35,000-41,000/s | 15,200/s | 1,740/s |
| queries (50 events each) | 7,000-7,400/s | 2,640/s | 20/s |
| one event at a time, median / 99th | 0.20 ms / 0.43 ms | 101 ms / 103 ms | 0.25 ms / 0.38 ms |
| memory after the run | 50 MB (6 MB idle) | 123 MB | 55-117 MB |
| CPU time for the run | 3.9 s | 8.6 s | 31.6 s |
| program on disk | 8.8 MB, one file | 153 MB (unstripped build) | 28 MB |

Notes: strfry's 100 ms single-event delay is its batching by design, not a fault. With `durable = true` (an event is confirmed
only after it is on disk, as in the other two) PrivCord stored 35,000 events/s and the rest was unchanged. PrivCord's disk store
for Nostr events is, in this configuration, an append-only file read into memory at start; the redb store (`[storage]`) is the
choice for a large relay, and it was **not** the one measured here. One machine, one run each for the other two relays, and the
load generator shares the CPUs: read these as ratios, not absolutes.

## Large relay (hundreds of thousands of events, the redb store)

`NL_STORED=200000`, 20 connections, strict confirmation (`durable = true`, as strfry does). The load test was changed to read
replies while it sends (before, it sent everything first and read later, which any server that stops reading a socket whose
replies are not being taken will deadlock on).

| | PrivCord, `backend = "disk"` (redb) | strfry | nostr-rs-relay |
|---|---|---|---|
| 200,000 events stored | 3,200-3,400 events/s sustained; past about 100,000 in one burst the replies stall for the test client (it gave up after 30 s) | 14,900 events/s (13.4 s) | did not finish in 9 minutes (340 s CPU) |
| 2,000 queries of 50 events (after storing) | 1,300-1,900/s | 2,470/s | n/a |
| CPU time for 200,000 events | about 59 s | 39 s | over 340 s |
| peak memory | 280-440 MB | 835 MB | 228 MB (unfinished) |
| on disk | 233 MB (for the part stored) | 304 MB | 255 MB (unfinished) |

**This is a weakness to fix, not a result to boast about**: on a very large relay the redb store is about four times slower than
strfry and its memory is not flat (the point of the disk store). The memory store (small and medium relays) is the fast one:
35,000-41,000 events/s. A task is open to profile and fix the disk store.

## TURN against coturn (corrected)

The earlier coturn numbers were wrong: coturn had been started with `-n` ("do not use the configuration file"), so it ran with
defaults. Redone with its configuration, same load (`examples/turn_bench.rs`, 1,000-byte packets, echoed through the relay):

| | PrivCord TURN | coturn 4.6 |
|---|---|---|
| 20 phones x 2,000 packets: packets/s | about 11,000 (4 phones: 33,000-38,000) | about 400,000 |
| CPU time for the 20-phone run | 3.1 s | 0.29 s |
| packets lost (loopback) | about 0.6% at 20 phones, none at 4 | none |
| idle memory | 7.6 MB | 16-17 MB |
| round trip, median | 0.17-0.7 ms | 0.25-0.8 ms |

That table is from before the work below and is kept for history. Redone on a 4-core machine with the server pinned to two cores
and the load generator on the other two (60 phones x 3,000 packets of 1,000 B, window 64, `turn_bench`; coturn 4.6 with a
configuration file):

| | PrivCord TURN before | PrivCord TURN now | coturn 4.6 |
|---|---|---|---|
| packets/s through the relay | about 47,000 | about 55,000 (2 workers), 49,000-54,000 (1 worker) | about 55,000 |
| packets lost | about 2.1% | about 0.6% | about 0.08% |
| server CPU for the run | 3.05 s (2 workers), 1.8-2.0 s (1 worker) | 2.3-2.5 s (2 workers), 1.6-2.1 s (1 worker) | 2.3-2.4 s |
| round trip, median (queueing when saturated) | 0.4-0.5 ms | 18-30 ms | 11-17 ms |

What was found and changed:

* The "ten times coturn's CPU" figure no longer holds: it was measured on an older build. On this load the server uses about the
  CPU coturn does. The profile of the server is almost all kernel (waking threads and switching between them, 40%), with its own
  code a few percent.
* The loss was the kernel dropping packets: the UDP receive buffer is about 200 KB (200 packets), and `UdpRcvbufErrors` rose by the
  number of packets lost. The server now asks for 4 MB on the TURN port and 1 MB on each relay socket (the kernel caps it at
  `net.core.rmem_max`), which cut the loss to a third and raised the rate to coturn's. The rest of the loss is on the load
  generator's own sockets. A bigger buffer also means packets wait instead of being dropped, so the median round trip under
  saturation rises to coturn's level; at an ordinary call's rate there is no queue.
* One runtime thread does the same work with about 30-40% less CPU than two or four, because packets stop waking other threads.
  `TOKIO_WORKER_THREADS=1` (in the environment, for example `Environment=` in the systemd unit) selects it. It is not the default:
  the same threads verify Nostr signatures, and a server that does a lot of that wants them. One thread relayed 47,000 packets/s
  (190 Mbit/s each way) using a quarter of one core, so TURN-only machines can use it without a visible limit.
* Not measured: a load generator on a separate machine, and IPv6.

The `channel bind: error 400` from coturn's `turnutils_uclient` is understood: the TURN library in this server accepts channel
numbers 0x4000-0x4FFF (RFC 8656, the current standard); coturn's tool uses numbers up to 0x7FFE (the older RFC 5766 range) and is
refused. Browsers and this repository's client start at 0x4000, so this does not affect real use.

## Burst delivery on the PrivCord relay protocol (resolved: it was the benchmark)

The old numbers above (a run of 20,000 messages always taking about 1 s, a median delivery time of 40-130 ms, "a stall somewhere")
came from `tests/load.rs` starting its clock before the senders had connected: opening 200-1,000 sockets took about a second whatever
the number of messages, which is why 5,000 and 20,000 messages both "took 1.0 s". With the senders connected first (the test now
does this), on the same shared 4-core machine as the generator:

| clients (listeners + senders) | messages | time | rate | delivery median / p99 |
|---|---|---|---|---|
| 200 + 200 | 5,000 | 0.16 s | 30,600/s | 78 / 151 ms |
| 200 + 200 | 20,000 | 0.49 s | 40,500/s | 241 / 469 ms |
| 400 + 400 | 20,000 | 0.61 s | 32,600/s | 303 / 567 ms |
| 1,000 + 1,000 | 20,000 | 0.73 s | 27,200/s | 302 / 670 ms |

The median is about half the run because every sender dumps everything at once, so a message waits for its share of the queue: a
burst, not a stall. There is nothing to fix in the relay here; the figures in the first table that used the old method (wall time,
delivery time under the burst) are superseded by these. Not measured: a generator on another machine.

## A short soak (memory over time)

Twelve rounds of the relay load (200 + 200 clients, 10,000 messages of 2 KiB each, 120,000 in all, about 50 seconds) against one
running release server with the Nostr side on: memory (RSS) was 18.8 MB after the first round, 25.4 MB after five, and 27.3 MB after
twelve, flattening out rather than climbing. That shows no leak at this size over a minute; it says nothing about days, a Raspberry
Pi, or the Nostr stores growing to their caps.

## Not measured (do not claim)

* A real Raspberry Pi, a Chromebook, SD-card or eMMC storage, Wi-Fi, long runs (days), memory growth over time.
* Behaviour under real attack traffic (`tests/hardening.rs` covers slow-header, silent and many-connection cases only).
