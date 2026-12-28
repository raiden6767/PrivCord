# privcord-server

A relay and, if you want one, a TURN server for PrivCord, in one program that you run yourself.

* **Relay**: a mailbox for sealed messages. It carries blobs it cannot read and keeps them (if you allow it) for up to
  seven days, so people who are offline still get their messages.
* **TURN** (optional): carries voice and file traffic between two phones that cannot reach each other directly (two
  different mobile networks, strict routers). Works over UDP, TCP and TLS, so it also gets through networks that block UDP.
* **Nostr** (optional): the same port also speaks the Nostr relay protocol, so it can serve as a relay for Nostr apps too.
* **Admin panel** (optional): a web page to manage the server, with admin accounts and roles.

Turn on what you want in the settings file.

> **You are responsible for your server.** Whoever runs this program is the operator of that server, of the communities
> that use it, and of what is done with it. The PrivCord authors do not run it, cannot see it, and are not responsible
> for it. The relay cannot read message contents, but you still hold addresses of connecting clients, timing and sizes:
> follow the privacy and communications rules where you live, and take legal advice before opening a server to the public.

## Quick start

```sh
privcord-server init --turn     # writes privcord-server.toml: private (a random access token), with caps for a small machine
privcord-server doctor          # checks ports, your public address, NAT, and tells you what is unsafe
privcord-server serve
```

`init` makes a **private** server by default: it prints an access token and only people who have it can connect (put it on the
address as `ws://YOUR-ADDRESS:8787/?token=...`). Use `init --open` only for a server you mean to run publicly. The file also sets
caps that suit a Raspberry Pi, a Chromebook or an old laptop on a home line (2 GB of disk, 100 GB of traffic a month, 2 Mbit/s
per connection); raise them in `[limits]` if you have room.

Then in the apps, add `ws://YOUR-ADDRESS:8787` as a relay. For `wss://`, put a certificate in `[tls]` (see below) or use a TLS
proxy such as Caddy (`reverse_proxy 127.0.0.1:8787`, with `trust_proxy = true`). TURN is `turn:YOUR-IP:3478` with credentials from
`https://YOUR-HOST/turn` (short-lived) or a fixed `name:password` in `turn.users`.

### STUN comes with it

The TURN port also answers STUN Binding requests, over UDP and over TCP, without a login (that is how TURN works: a device asks
"what address do you see me at?" before it asks for a relay). So a server with `[turn] enabled = true` is also a STUN server:
list `stun:YOUR-IP:3478` in the apps (Settings, Connection, STUN servers) next to the public ones, or instead of them to keep
your friends' addresses off third-party servers. The panel's Home page shows the address with a Copy button, and
`tests/turn_stream.rs` checks the answer on both transports. With `[turn] stun_only = true` (or "Only answer address lookups" in the panel) the server answers STUN
and nothing else: no logins, no relaying, no port range to open, no public address to configure, and almost no bandwidth. It is the
cheapest thing to host for people who only want their friends' addresses kept off third-party STUN servers. Binding requests are
answered; every allocation is refused even with a valid fixed login (`tests/turn_stream.rs`).

### Several servers (for example one per continent)

In the apps, add each server with "Use my server": a phone then holds one login per server and uses whichever answers first.
Each server hands out TURN logins signed with its own `data/turn-secret`, and a login only works on the server that made it.
So the servers need nothing from each other. Copy one server's `turn-secret` to the others only if you want a login from any
of them to work on all of them (then keep the file private: whoever holds it can make logins; with `encrypt = true` it is
encrypted on disk under that server's own key, so copy the key too).

## Nostr

Set `[nostr] enabled = true` and the same port also speaks the Nostr relay protocol (a client that sends a JSON array is
talking Nostr; one that sends an object is talking PrivCord). The PrivCord apps already use Nostr events (kinds 21733 and
31733) on public relays, so this server works as one of them too, and any other Nostr client can use it.

| | |
|---|---|
| Supported | NIP-01 (events, REQ/CLOSE/EOSE, filters, replaceable, ephemeral and addressable kinds), NIP-02, NIP-09 deletion, NIP-11 information document, NIP-12 tag queries, NIP-13 proof of work, NIP-15, NIP-16, NIP-20, NIP-22, NIP-33, NIP-40 expiration, NIP-42 authentication, NIP-45 COUNT, NIP-50 search (every word, any case; newest first), NIP-62 request to vanish, NIP-70 protected events, NIP-77 set reconciliation (negentropy), NIP-86 relay management (with NIP-98 HTTP auth) |
| Checks | every event's id and Schnorr signature, size, tag count, `created_at` window, expiry; hex must be lowercase |
| Rules you set | allowed and blocked public keys, allowed and blocked kinds, minimum proof of work, authentication required, per-address publish rate, retention (days), event cap |
| Not yet | NIP-05 write checks, NIP-29 groups |
| Storage | in memory with indexes by time, author, kind and tag, plus an append-only log in `data_dir` (synced to disk twice a second), compacted when it doubles |

Whoever publishes to a Nostr relay publishes readable content: unlike PrivCord's sealed messages, you can read what is stored
here. That is your responsibility as the operator.

### Sync (NIP-77)

`NEG-OPEN`, `NEG-MSG`, `NEG-CLOSE` and `NEG-ERR` work as the NIP describes: a client sends a filter and its first
message, the relay answers in rounds, and the client ends up knowing exactly which events each side lacks (then fetches them with
a plain `REQ`), without either side listing everything. It follows the same access rules as `REQ` (authentication, who may see
direct messages). Limits: `max_negentropy_items` (100,000: a filter that matches more is refused with `blocked: too many results`,
narrow it) and `max_negentropy_sessions` (2 open at once per connection). The tests use the reference Rust library as the
client, and `tests/nip77.rs` also runs Doug Hoyte's reference C++ implementation (`tests/support/neg_client.cpp`; build it as its header says
and set `NEG_CLIENT`) against the server: it finds the same differences.

### Management API (NIP-86)

Set `[nostr] admin_pubkey = "<hex>"` (and more keys in `admin_pubkeys`) and turn the admin panel on (`[admin] enabled = true`: what the
API changes is saved with the panel's settings). Any Nostr relay manager can then `POST` to the relay's own address with
`Content-Type: application/nostr+json+rpc`, a body like `{"method":"banpubkey","params":["<hex>","spam"]}` and an
`Authorization: Nostr <base64 of a signed kind 27235 event>` header (NIP-98: the event names the URL, `POST` and the SHA-256 of the
body, and is good for a minute). Supported: `supportedmethods`, `banpubkey`, `allowpubkey`, `listbannedpubkeys`,
`listallowedpubkeys`, `banevent`, `allowevent`, `listbannedevents`, `listeventsneedingmoderation` (always empty: nothing waits
for review), `allowkind`, `disallowkind`, `listallowedkinds`, `changerelayname`, `changerelaydescription`, `changerelayicon`,
`blockip`, `unblockip`, `listblockedips`. Changes apply at once and survive a restart. A blocked address cannot open the relay's
socket but can still make management calls (that is how it is unblocked). Without administrator keys the endpoint does not exist;
a request from anyone else is a 401, and 60 calls a minute are allowed from one address.

### What happens in a crash

The log is append-only: one event per line, written in one call. After a crash or a power cut the next start cuts off a
half-written last line (otherwise the next event would be glued to it and lost). A failed write (a full or failing disk) is
undone and the publisher is told, instead of being promised something that is not on disk; in durable mode a failed sync turns
every confirmation in that batch into an error. Compaction writes a new file, syncs it, renames it over the log and syncs the
folder, so a power cut leaves the old log or the new one, never half of either. `tests/crash.rs` runs the real program in
durable mode, kills it (SIGKILL) in the middle of a stream, appends half a line, and checks that every confirmed event is
back, and that an event written after the torn line is kept. (A power cut itself cannot be simulated here: it relies on the
disk honouring its sync.) What SQLite adds that this does not have: page checksums, so silent corruption in the middle of a file
is not detected: lines that cannot be read are skipped.

### Checked and encrypted on disk

Every record in the logs (`nostr-events.jsonl`, `queue.jsonl`) is written with a check, so damage in the middle of a file is
noticed: a record whose check fails is skipped, counted (the panel's Home page warns), and a copy of the whole file is kept as
`….damaged-<time>` before anything is rewritten. Settings:

```toml
[storage]
checksums = true        # false writes plain JSON lines
encrypt = false         # true: AES-256-GCM on every record, and on turn-secret
key_file = ""           # a file holding the key (64 hex characters), or ...
key_env = "PRIVCORD_STORE_KEY"   # ... an environment variable
```

`privcord-server store-key --out /etc/privcord/store.key` makes a key in a new file (read-only; it is never printed). Keep it off
the data volume and back it up: without it the encrypted data cannot be read. With encryption on, a stolen disk or a copy of the
data folder is noise; the GCM tag is also the check (a changed byte, a record moved to another log, or a wrong key all fail).
**A wrong or missing key stops the server at start and changes nothing**: it does not skip every record and then rewrite an empty
log. Logs written by earlier versions (plain lines) are read, and rewritten in the new shape at the next start.
What it does not do: the key lives in the server's memory while it runs, so it protects a copy of the disk and not a
compromised running server; `admin.json` holds only hashes and is not encrypted; events published to Nostr are readable by the
server by design.

### Durable mode

By default an event is confirmed as soon as it is in memory and handed to the operating system, and the log is synced to disk
twice a second: a crash of the program loses nothing, a power cut can lose up to half a second. Set `durable = true` and an
event is confirmed (and shown to subscribers) only after it has been synced to disk. Events that arrive together share one
sync ("group commit"), so most of the speed stays: on this machine stored events ran at 28-35k a second against 38-41k
without it. A slow disk will cost more; the benchmark script measures both on yours.

### Compared with nostr-rs-relay

`scripts/bench-nostr.sh` (with `NOSTR_RS_RELAY=/path/to/nostr-rs-relay`) runs the same load against it, this server, and this
server in durable mode. One run on a shared 4-vCPU container, load generator on the same machine, default settings for
nostr-rs-relay and rate limits off here:

| | nostr-rs-relay 0.8.12 | privcord-server | privcord-server, durable |
|---|---|---|---|
| start until it answers | 22-800 ms | 7-33 ms | 8-9 ms |
| idle memory | 24 MB | 5 MB | 5 MB |
| 20,000 live events to 200 rooms | 8.7k deliveries/s | 37-42k/s | 18-39k/s (noisy) |
| 20,000 events stored from 20 connections | 0.5-1.5k/s | 38-41k/s | 28-35k/s |
| 2,000 reads of 50 events, one after another | 19/s | 2.0-2.8k/s | 2.1k/s |
| one event at a time, median / 99th percentile | 0.37 ms / 1.8 ms | 0.39 ms / 1.2 ms | 0.39 ms / 1.7 ms |
| peak memory / CPU time for the whole run | 78-98 MB / 39 s | 46 MB / 4.5 s | 46 MB / 4.6 s |

Read it carefully:
- nostr-rs-relay stores in SQLite, a full database; this server keeps events in memory with a log on disk. Memory use grows
  with the number of stored events (cap them with `max_events` and `retention_days`), and a restart reads the log back.
- **The read figure is mostly a socket setting.** nostr-rs-relay leaves Nagle's algorithm on (checked with `strace`: it sets
  `TCP_NODELAY` to 0), so a burst of 50 small replies waits on the client's delayed ACK. This server turns it off.
- Latency for single events is a tie; the gains are in throughput, memory and CPU.
- Run-to-run variation on this shared machine is large (the same durable run scored 38k and 18k live deliveries); the
  figures show the order of magnitude, not exact ratios.
- strfry, the most used relay, was not measured here. The script runs it too if you give it `STRFRY=/path/to/strfry`.

### Large relays: the disk store

By default events are held in memory with a log on disk, which is the fastest and is bounded by memory. For a relay with
more events than memory holds, set

```toml
[nostr]
backend = "disk"
```

and the events and every index (time, author, kind, tag) live in a database file, `nostr-events.redb` (redb: pure Rust,
crash-safe, no C code). Memory then stays flat however many events there are. It behaves exactly like the memory store:
`tests/disk_store.rs` applies a long run of random events, deletions, requests to vanish, bans, expiry and sweeps to both
and requires the same answers after every step, and the whole Nostr test suite runs on both.

One run of `scripts/bench-nostr.sh` on a shared 4-vCPU container (20,000 events, orders of magnitude only):

| | memory | memory, durable | disk |
|---|---|---|---|
| events stored per second | 38,000 | 36,000 | 6,200 |
| reads of 50 events per second | 3,200 | 3,600 | 1,600 |
| one event at a time, median | 0.19 ms | 0.19 ms | 0.19 ms |
| memory at peak | 49 MB | 49 MB | 77 MB |

What to know before choosing it:
- It is slower to write than the memory store (each event is a database transaction); reads and live delivery are as quick as
  you can notice. It is still several times faster to write than the SQLite relay measured above.
- **It cannot be combined with `storage.encrypt`**: the indexes (times, authors, kinds) would stay readable on disk, so the
  server refuses to start with both rather than promise what it does not do. Use the memory backend with encryption, or
  encrypt the whole disk.
- Writes are committed without waiting for the disk and made durable about twice a second (or per batch with
  `durable = true`), as with the log: a power cut loses at most that last moment.
- The file reuses the space of what is removed but does not shrink by itself; copying it with `backup` (below) makes a compact one.
- Switching an existing relay from `memory` to `disk` starts the database empty; move events with `backup` and `restore`.

### What was learned from nostr-rs-relay

I read its source (event handling, storage, limits, configuration) and adopted what fits PrivCord:

| Adopted | |
|---|---|
| Confirm after the write is safe | `durable = true` (group commit) |
| A deletion that arrives before its event still wins | and for addresses (`a` tags): older versions that arrive later are refused |
| Direct messages only to their sender and recipient | `auth_dms = true` (NIP-42; the challenge is sent when a client connects) |
| Cap on how fast one connection opens subscriptions | `reqs_per_minute_per_conn` |
| Cap on events per second for the whole relay | `events_per_second_global` (protects the disk) |
| Prometheus counters | `[server] metrics = true`, at `/metrics` (needs the token if tokens are set) |
| Client address from a chosen header | `[server] real_ip_header = "cf-connecting-ip"` behind Cloudflare, with `trust_proxy` |
| Small compatibility details | subscription ids up to 256 characters, kind 41 replaceable (NIP-28), admin key in the information document, memory-only mode (`persist = false`) |

Left out on purpose: NIP-05 write verification (needs outbound web requests from the server), pay-to-relay, an external
admission service, and logging each client's address and browser (this server keeps no such log).

## What the server runs, and how much it may use

The panel's Settings page shows each protocol the server runs (the PrivCord relay, Nostr, and TURN/STUN) with the ports it uses and
whether the setting comes from the panel or from your settings file. An owner can add a protocol from the "Add a protocol" menu,
turn one off, or switch calls between "address lookup only" and "calls and files". Several can run at once. The relay and Nostr share
one web port (they are both WebSockets, told apart by the request); TURN and STUN use their own UDP port (and TCP or TLS ports if you set them).

Saving a change restarts the server for a few seconds with the new choices. If they cannot start (a port is taken, a setting is
refused), the server goes back to the last choices that worked, and the panel says why. The panel's choices are kept in
`data_dir/panel.json` and are laid over the settings file when the server starts.

Limits, in the `[limits]` section or on the panel (Advanced), each 0 for "no limit":

```
[limits]
monthly_traffic_gb = 500    # relay, Nostr, tunnel and TURN together; at the cap new connections get 503 with a long Retry-After
connection_kbps = 2000      # each relay/Nostr connection, each way
disk_quota_mb = 20000       # shared out as the Nostr and waiting-message caps
```

The month's traffic is counted in `data_dir/usage.json` (saved about once a minute; a crash can lose up to a minute of counts)
and shown on the panel and in the health report, which warns at 80% and turns red at the cap. The counters split the relay and
Nostr together from TURN for now; they will be split further when each protocol is its own module.

## Being reachable from the internet without logging in to the router

Phones have to be able to reach the server. On a home connection that normally means forwarding ports in the router. With
`[server] port_mapping = true` the server asks the router to do it (UPnP), for only the ports it listens on (never the admin
panel's), renews the request every half hour (each lasts an hour, so a crash leaves nothing open for long), and removes them when it
stops. It is off by default: opening a port is a decision.

It cannot help when the provider shares one internet address between customers (carrier-grade NAT); the health report says so in
words. Then the choices are a small rented server (about $3-5 a month) running this program, or a tunnel to one.

## Reachable without a router change: edge and tunnel

A home connection usually cannot be reached from outside. Instead of a port forward (see below), a **home server dials out** to an
**edge**: a PrivCord server on a machine with a public address (a cheap VPS, a friend's server). The edge opens one public TCP port
per home server and passes each visitor's connection back down the home server's one outgoing connection.

* On the edge (panel, Settings, Reachable from the internet, "Act as an edge", or `[edge] enabled = true`): open the web port and
  the range `port_min`-`port_max` (default 20000-20099, one port per home server). The home server must be trusted on the edge
  (Settings, Advanced, Other servers: add its key and type its fingerprint). An untrusted server is turned away and told why.
* On the home server (panel, same section, or `[tunnel] edge = "wss://edge.example.org/tunnel"` and `edge_key = "..."`): the edge's
  key is checked at every connection, so a different server at that address is refused. Once connected the panel shows the address
  to give friends (`ws://edge.example.org:20007`).
* The tunnel carries any TCP service unchanged (the relay, Nostr, and what is added later) and does not look inside; put TLS on the
  home server for `wss://`. Visitors are capped per address and per home server, a slow connection is cut off without slowing the
  others, and the edge's traffic counts against its own monthly cap. UDP (TURN relaying) cannot go through a TCP tunnel: the
  edge can run its own TURN role.
* `tests/tunnel.rs` runs an edge and a home server and sends relay messages (including a 60 KB one) through a visitor's connection
  to the edge's public port, and checks an untrusted home server and an imposter edge are both refused.

Not done: UDP through the tunnel; the edge does not yet forward ACME challenges, so a certificate for the edge's name is made on
the edge, and a home server's own `wss://` needs a certificate it can get itself.

## Keeping bad actors out (beyond rate limits)

Everything here is in the panel (Settings, Keeping bad actors out) and in `[abuse]`.

* **Sign-up by themselves**, off by default. `join = "invite"`: an admin makes one-time codes (shown once, kept as hashes, work once,
  expire in up to 30 days, can be withdrawn). `join = "pow"`: a visitor's browser does some computing (`pow_bits`; 20 is a few seconds
  on a phone, each bit doubles it) and gets an access token. Either way people use the page `https://YOUR-SERVER/join` and paste the
  address it shows into the app. A challenge is stateless, signed by the server, works once and for five minutes, so a flood of
  sign-ups costs the attacker a great deal and the server one hash each. It is capped per hour (`join_per_hour`) and in total
  (`join_max_total`); sign-up tokens are listed under People and can be removed one by one. Needs the admin panel, which keeps the tokens.
* **Automatic blocking**: a wrong access token, a wrong sign-up proof or a wrong invite code counts as a strike against the address;
  `block_strikes` of them within a minute block it for `block_minutes`. The panel lists the blocked addresses, the reason and the time
  left, with an Unblock button. Blocks and strikes are in memory only (a restart clears them; nothing is logged or stored).
* `tests/abuse.rs` runs the real endpoints: a token earned by work opens the relay, a proof works once, a made-up or reused one is
  refused, sign-ups are capped, an invite works once and can be withdrawn, repeated wrong tokens block an address (even for its right
  token) until the admin lifts it, and blocking can be turned off. `join.js` was checked in a real browser against the server.

Not covered: an attacker with many addresses (a botnet) is slowed by the work and the caps but not stopped (that needs a provider
or a proxy in front); a block counts the address the server sees, so behind a proxy set `trust_proxy` and `trusted_proxies`.

## Scheduled backups to a folder, a USB drive or the cloud

Settings, Backups in the panel (owner only), or `backup-plan.json` in the data folder (private to the server's user, never part of a backup).

* **Destinations**: a folder (mount your USB drive first; the path may not be inside the data folder) and/or S3-compatible storage
  (Backblaze B2, Cloudflare R2, Wasabi, Amazon S3, MinIO: one implementation, requests signed with AWS Signature V4, checked against
  Amazon's published example). A destination is **tried before it is accepted** (a small test file is written and removed), so a wrong
  key or bucket is found when you add it, with the storage's own reason, not at 3 a.m.
* **Always encrypted**: the server makes a long random passphrase when you first turn backups on and shows it **once**; write it down
  somewhere other than this server. It is kept in the plan file so unattended runs work, which protects a cloud copy but not a stolen
  machine. `privcord-server restore --in FILE --passphrase-env NAME` restores.
* **Made while the server runs, without stopping it**: the event database is written out from one read snapshot into a fresh
  database (not by copying the file, which is locked on Windows), so the copy is whole as of one moment and Nostr keeps working.
  Other files are small and written whole or appended to.
* **Every archive is checked**: before delivery it is restored into a scratch folder and the files are counted; one that would not
  restore is reported as a failure and not delivered.
* Each destination keeps the newest `keep` archives (default 7); other files in the folder are never touched. A failed run is tried
  again an hour later; the panel shows the last result per destination and the health report turns red on a failure.
* `tests/backups.rs`: a folder with retention and a restore of what was delivered (wrong passphrase refused, the plan not inside); an
  S3 fake that rejects any request whose signature or payload hash is wrong; a disk-backed Nostr store backed up while events keep
  arriving, restored, and opened.

Not done: restoring from the panel (restore is a command, on purpose: it replaces data); other cloud APIs than S3-compatible ones
(Google Drive, Dropbox, OneDrive: use rclone to push the folder destination there).

## Trust between servers (no fake servers)

Every server has a signing key, made on first start (`data/identity.key`, private to the server's user, included in a backup so a
moved server keeps its identity). `GET /identity` shows its key and its **fingerprint** (the first 20 characters, in groups of
four), `GET /identity/prove?nonce=...` signs a challenge (proof it holds the key now), and `GET /trust` lists the vouches and
revocations it has itself signed.

* To trust another server, an operator adds its key in the panel (Settings, Advanced, Other servers) and must **type the fingerprint
  the other operator read out** or sent by another route. A pasted key alone is refused, so a fake server cannot be added by
  showing a web page.
* A trusted server may **vouch** for others ("this key is a real server, until this date"), and may **revoke** one. Each statement is
  signed and proves itself, so it does not matter how it arrived. Trust spreads along vouches for at most three steps, only
  while a vouch has not expired (at most 400 days), and a revocation from any trusted key ends it. A server nobody you trust has
  vouched for is *unknown*, not trusted.
* With an address added, this server asks each trusted server for its statements every six hours (and on "Ask them for news
  now"), but only after that server signs a fresh challenge with the key you verified: an imposter at the same address is
  refused. Only statements a server signed itself are taken from it.
* The trust list is in `data/trust.json`. `tests/trust.rs` runs four servers against each other: fingerprint required, vouch,
  refresh, fake server unknown, revocation, imposter at a trusted address.

Android and desktop pin the server's key in **Use my server** and warn if it changes. To provision an independently trusted
key before first contact, run `privcord-server inspect-node https://relay.example.org --key "$PINNED_SERVER_KEY" --bootstrap-link`
and give the resulting link to your users through a trusted channel. Federation remains separate from client discovery.
See the [distributed network guide](../../docs/DISTRIBUTED_NETWORK.md).

## Backup, restore, and moving to another server

One command saves everything the server keeps (people's waiting messages, Nostr events, admins, the TURN secret, the TLS
account) into one file, and one command puts it back:

```
privcord-server backup  --out saved.pcbk --passphrase-env BACKUP_PASSPHRASE   # on the old server
privcord-server restore --in  saved.pcbk --passphrase-env BACKUP_PASSPHRASE   # on the new one, before it first starts
```

- **Moving:** make the backup, copy the file to the new machine, install the server there, run `restore`, start it. Point your
  name (DNS) at the new address; people's apps follow the name. Add `--with-config` to carry the settings file too (it is
  put beside the data as `restored-config.toml`, not applied over yours).
- **Safe by default:** the file is created private (0600) and never overwrites another. It is checked whole before a single
  file is written, so a cut-off, edited or wrong-passphrase backup is refused and nothing changes. `restore` will not mix into
  a folder that already has data; add `--replace` and the old data is moved aside to `<folder>.before-restore`, not deleted.
- **Passphrase:** give the name of an environment variable, never the passphrase itself (it would show in the process list).
  Without one the file is not encrypted; it holds your admins' access and the TURN secret, so keep it private. It is
  encrypted with AES-256-GCM under an Argon2id key.
- **Disk store:** with `nostr.backend = "disk"` stop the server first (the command tells you if it is running); the memory
  store can be backed up while running.
- **Not in the file:** the storage key (`storage.encrypt`) lives outside the data folder on purpose; copy it yourself.
- The health report on the admin panel shows when the last backup was made and turns amber when there is none.

## Certificates that renew themselves

```toml
[tls]
https_listen = "0.0.0.0:443"
domain = "relay.example.com"
acme = true
acme_accept_terms = true        # you accept the certificate authority's terms (Let's Encrypt: letsencrypt.org/repository)
acme_email = "you@example.com"  # optional
# acme_directory = "https://acme-staging-v02.api.letsencrypt.org/directory"   # try the staging one first
```

The server gets a certificate for `domain` by itself (ACME) and renews it 30 days before it runs out (it looks twice a day;
a failed try is repeated after 5 minutes, then less often, up to every 6 hours, and the reason is printed). The name is proved
with TLS-ALPN-01 on the HTTPS port, so **port 443 of `domain` must reach `https_listen`**; nothing else has to be open (no port
80, no DNS access). The certificate and its key are written to `data_dir/tls` (private files), the account to `acme-account.json`
there (encrypted when `storage.encrypt` is on), and the new certificate is served at once, with no restart. Until the first one
arrives a placeholder is served (apps will not trust it). `acme_ca_root` points at the root certificate of a private authority
(step-ca, Pebble). Checked against a mock authority that behaves like Let's Encrypt (it connects back and checks the challenge
the way the real one does, signs the request, and the server then serves that certificate and renews it), **not against the real
Let's Encrypt, which this machine cannot reach**: try the staging directory first on your own server.

## Admin panel

```toml
[admin]
enabled = true
listen = "127.0.0.1:8788"
# token_days = 90              # admin tokens expire after this many days (0 = never)
# allow_plain_http = false     # only for a VPN you trust: the panel over plain HTTP on a non-local address
```

Start the server and it prints `admin panel: http://127.0.0.1:8788/admin` and a **setup code** that works once, for 15 minutes.
No admin token exists yet, so nothing long-lived is ever printed or written to a file (a terminal's output ends up in a service
journal or a log file; a code that has already been used or has expired is worth nothing there). Open the page, enter the code,
and the **owner token is shown once, in your browser**: copy it. Only its hash is kept. If the 15 minutes pass, restart the
server for a new code. Then sign in with the token and you can:

| | |
|---|---|
| **Overview** | what is running, addresses to give the apps (with Copy buttons), counters, and warnings (an open server, a self-signed certificate, TURN without TCP/TLS, a panel on a public address over plain HTTP) |
| **Access** | make and remove access tokens (one per person or device); with at least one, apps must present it. Removing the *last* token (which would open the server to everyone) asks for confirmation |
| **Admins** | add and remove admins, each with their own token: **owner** (everything), **moderator** (rules, tokens, removing events), **viewer** (look only). There is always at least one owner |
| **Nostr rules** | allowed and blocked authors and kinds, applied at once and saved; remove an event for good |
| **TURN** | the addresses phones are given and what to open in the firewall |

`privcord-server admin-invite --name Sam --role moderator` makes a **one-time setup code** for another admin (a running server
notices). Sam opens the panel, enters it under "Have a setup code?", and gets their own token there; nothing long-lived is ever
printed. Tokens **expire after 90 days** (`admin.token_days`, 0 = never): the Settings page shows the days left and replaces your token
in one click (the old one stops at once). If every owner's token has run out, the server prints a new setup code at start, so the
panel can never lock you out.

**Where to reach it from.** The panel has its own listener, on localhost by default, and is never served on the relay's port.
To reach it from elsewhere you do not need anything built in:
- an SSH tunnel: `ssh -L 8788:127.0.0.1:8788 you@your-vps`, then open `http://127.0.0.1:8788/admin`; or
- put `listen` on a private-network address, for example your Tailscale or WireGuard address (`listen = "100.x.y.z:8788"`): only
  devices on that network can reach it, and the traffic is already encrypted; or
- set `tls = true` (needs `[tls]`) to serve it over HTTPS, if you must expose it.
The server **refuses to start** with the panel on a non-local address over plain HTTP, unless you set `allow_plain_http = true`
(for a VPN you trust). With TLS it also sends HSTS.

**What protects it.** Tokens are 256 random bits, kept only as SHA-256 hashes (in `admin.json`, readable by the server's user only);
ten wrong tokens or setup codes from an address lock that address out for a minute (a setup code is also 99 bits); the page loads nothing from anywhere else (strict
content-security-policy, no inline script) and builds everything with `textContent`, never HTML from server data; the API uses a
bearer token, not cookies, so there is nothing for another website to ride on. The page was checked with an automated
accessibility scan (axe, WCAG 2.2 AA, light and dark, no violations) and by keyboard.

## TLS (wss, https, and TURN over TLS)

Put a certificate in `[tls]` and the web side can also listen over TLS (`https_listen = "0.0.0.0:443"`), so apps connect with
`wss://` and you need no reverse proxy:

```toml
[tls]
cert_file = "/etc/letsencrypt/live/example.org/fullchain.pem"
key_file  = "/etc/letsencrypt/live/example.org/privkey.pem"
domain    = "example.org"
https_listen = "0.0.0.0:443"
```

The files are read again every 30 seconds when they change, so a renewed certificate is picked up without a restart (a broken
new file is ignored and the old certificate stays). Getting the certificate is yours to do (certbot, your host's tool, or
a reverse proxy such as Caddy that handles it for you); this server does not talk to Let's Encrypt itself yet.
`self_signed = true` makes a certificate for trying things out; apps and browsers will not trust it.

## Behind a router, a home connection, or a cloud NAT

TURN is the part that is hard to run behind NAT, because phones must be able to reach it from the internet.

1. **Ports.** Forward (or allow in your cloud firewall) **TCP 8787** (or 443 via TLS) for the relay, **UDP 3478** and the
   **UDP range `min_port`-`max_port`** (default 49152-49400, one port per relayed connection) for TURN.
2. **Networks that block UDP.** Turn on `tcp_listen` (TURN over TCP, for example `0.0.0.0:3478`) and `tls_listen` (TURN over
   TLS, for example `0.0.0.0:443`, which gets through networks that only allow HTTPS). Forward those TCP ports too. The
   phone's own leg goes over TCP or TLS; what the server sends on to the other phone is still UDP, so the UDP range must
   stay open. Phones are told every way in (`/turn` lists `turn:`, `turn:...?transport=tcp` and `turns:...`).
3. **Public address.** `public_ip = "auto"` asks a public STUN server what address the internet sees, and tells phones to
   use it. On a cloud VM with a private address and a 1:1 public one, this is what you want. If your address changes,
   restart the server (or use a dynamic-DNS name and set the IP by hand).
4. **Two phones on the same server** relay to the server's own public address; many routers cannot loop traffic back to
   themselves, so the server delivers it locally instead (this is tested below).
5. **Carrier-grade NAT.** If your provider shares one public address between customers (`doctor` says so, or your router's
   WAN address starts 100.64-100.127), nothing can reach you from outside. Run the server on a small VPS instead, or put a
   tunnel (a VPS with the ports forwarded over WireGuard) in front.
6. **Testing from your own network.** Many routers cannot loop traffic back to their own public address ("hairpin NAT"),
   so test with a phone on **mobile data**, not Wi-Fi.

### Tested behind NAT (an emulation)

`sudo scripts/nat-lab.sh` builds a small internet out of network namespaces: two phones behind two separate NAT routers
(real Linux conntrack), the internet between them, and this server behind its own gateway with port forwards (a VPS with a
private address, or a home server). It runs the real server and a real TURN client. Result on this machine:

| Scenario | Result |
|---|---|
| two ordinary home routers (cone NAT): can the phones reach each other directly (UDP hole punching)? | yes |
| two symmetric NATs: direct connection | no (this is when TURN is needed) |
| two home routers: TURN over UDP through the forwarded server | works |
| two symmetric NATs: TURN over UDP | works |
| both offices block UDP: TURN over UDP | fails, as it must |
| both offices block UDP: TURN over TCP | works |
| only TCP 443 gets out: TURN over TCP 3478 | fails, as it must |
| only TCP 443 gets out: TURN over TLS 443 | works |
| one phone behind a UDP-blocking office, the other behind a symmetric NAT (TCP) | works |

The same lab against the server as it was before the local-delivery fix (point `SRV_BIN` at an older build): both UDP relay
scenarios fail, so that fix is what makes two phones on one port-forwarded server work.

What this does not show: a real ISP or carrier (some do odd things to UDP), a real phone, the real internet's latency and
loss, IPv6. It shows the server's logic is right in the situations that make TURN hard.

## What the numbers and guarantees mean (read before you rely on them)

Written after an engineering audit of this server; each line is a guarantee as the code keeps it today.

* **A stored message is acknowledged when the server has it in the queue file, not when the disk has it.** The disk is asked to
  keep what was written about every second, so a power cut can lose the last second of messages. `relay.durable = true`
  acknowledges only after the disk has it (slower). `/healthz` shows `storage.ok`, `storage.durable` and `storage.sync_errors`;
  a write that cannot be undone, or a queue that cannot be reopened after a rewrite, stops new messages (they are refused with a
  storage error) until the next rewrite repairs it. The queue is rewritten without what expired every ten minutes, alone: puts wait
  for the rewrite, so an acknowledged message is never missing from the new file.
* **A stored message is told apart by its id and its content.** The apps number their puts per process, so two senders (or one
  sender after a restart) reuse ids for different messages; both are kept. Sending the very same message again is kept once and
  is not announced to listeners a second time.
* **`del` does not delete.** A mailbox name is not a deletion capability (anyone who can work it out could wipe the queue), so
  messages leave by expiry. The reply is still `ok` for older apps, now with `"deleted": false`.
* **Limits that count bytes count the message, not the memory or disk it takes.** `max_queued_bytes` and `nostr.max_store_bytes`
  are caps on the content kept; the process, the index, the log before its next rewrite and any backup take more. Plan the disk
  and memory with headroom, and read the real figures from `/healthz` and the admin panel.
* **The monthly traffic limit also applies to open connections.** Relay, Nostr, tunnel and TURN traffic share one monthly
  allowance. Transfers larger than the remaining allowance are refused, and new connections and TURN credentials are refused
  once the budget is exhausted.
* **`delivered` in `/healthz` counts messages handed to a connection's queue, not bytes confirmed on a socket.** A slow client that
  is then cut off still counted. A TURN stream client that stops reading is disconnected, and a frame that could not be queued
  is an error to the sender (never reported as sent).
* **`/healthz` shows counters to anyone who can reach the server** (no message content, but how busy it is). Keep the port behind a
  firewall or require access tokens if that matters to you.
* **Only one server may use a data folder** (a lock file refuses the second). On Windows the server also needs permission to
  create the lock file next to its data folder so a restore can replace the folder while keeping the lock. The first start
  tightens an existing data folder and its files to your user only.
* **Management requests (NIP-98) cannot be replayed**, also not after a restart inside their one-minute window (the recent ones
  are kept in `nip98-seen.log`).
* **Access tokens may travel in the URL (`?token=`)** because a browser's WebSocket cannot set a header. Those URLs appear in a
  reverse proxy's access log unless you strip the query string there; prefer the `Authorization` header wherever the client can
  send one.
* **`blockip` and the automatic blocks cover everything**: the relay, Nostr, TURN credentials and TURN logins. An IPv6 address
  blocks its whole /64 (the unit every limit counts as one visitor).

## Safety defaults

* TURN refuses to relay to loopback, private, link-local, carrier-grade-NAT and multicast addresses, so it cannot be used
  to reach the machine it runs on or the network behind it (`allow_private_peers = false`).
* TURN credentials expire (default 1 h); there are no accounts to leak. Fixed accounts exist only if you add them.
* `access_tokens` makes the server private: clients must present a token.
* Per-address limits on connections, mailboxes, subscriptions, message rate; caps on total messages and bytes stored.
* `GET /healthz` shows counters only; `GET /.well-known/privcord-server` tells apps what the server offers.

## Capacity

Everything is sharded and lock-light, with no per-message disk wait. On a laptop (client and server sharing the same
machine), 1,000 listeners and 1,000 senders moved 20,000 messages of 2 KiB in 1.3 s (about 15,000 messages/s), every one
delivered, slowest 0.23 s. Run it on your own hardware:
`cargo test -p privcord-server --release --test load -- --ignored --nocapture` (`LOAD_PAIRS`, `LOAD_MSGS` set the size).
A machine that only relays TURN, or a small one, uses less CPU with a single runtime thread (`TOKIO_WORKER_THREADS=1`, about a third less
in the benchmark in `docs/SERVER_BENCHMARKS.md`); leave it alone on a server that also verifies many Nostr events.

Raise the open-files limit (`ulimit -n 65536`, or `LimitNOFILE=` in systemd) for many thousands of connections. TURN
capacity is bounded by your network bandwidth; use `max_kbps` to cap each relayed connection.

### Against the Node relay (history)

The Node relay this section compared against has since been removed from the repository (one Rust server is the only relay
now); the figures are kept as they were measured, and `scripts/bench-relay.sh` now runs the Rust relay alone.

`scripts/bench-relay.sh [pairs] [messages]` runs the same load (same limits, 2 KiB messages) against the Node relay and
this one, and prints start-up time, memory, CPU time and throughput. One run on a shared 4-vCPU container, the load
generator on the same machine:

| | Node 22 | Rust |
|---|---|---|
| start until it answers | 74-103 ms | 9-10 ms |
| idle memory | 63 MB | 5 MB |
| 200,000 messages (200 listeners, 200 senders): time | 5.9 s (34k msg/s) | 1.15 s (174k msg/s) |
| the same run: CPU time / peak memory | 6.1 s / 94 MB | 2.7 s / 61 MB |
| 20,000 messages across 2,000 connections: CPU time / peak memory | 1.55 s / 94 MB | 0.58 s / 25 MB |
| the same run: time (the load generator is the limit) | 14k msg/s | 16k msg/s |
| one message at a time, median / 99th percentile (separate Node client) | 0.12 ms / 0.97 ms | 0.13 ms / 0.67 ms |

Honest notes: a flood is slowed at the door (a sender's socket is not read while too much is waiting to be written), which
keeps memory flat; a listener that cannot keep up is cut off past a byte limit, as in the Node relay. The load test also
prints delivery times measured at the Rust test client; under a burst they are higher for this server (about 50 ms
median at 2,000 connections against under 1 ms for Node). I believe that is the test client being flooded faster than it can
read, since one-at-a-time delivery is a tie, but I have not proven it. Numbers vary by machine: run it on yours.

## Docker

```sh
docker build -t privcord-server -f crates/privcord-server/Dockerfile .
docker run -d --network host -v privcord-data:/data privcord-server
```
(`--network host` keeps the TURN port range simple.)

The admin panel embeds the Bricolage Grotesque and Figtree fonts (SIL Open Font License 1.1, the same files as the landing page; see `site/THIRD_PARTY.md`).

## Slow and greedy clients

The web side (the relay's port, HTTPS and the admin panel) does not use a stock accept loop: a client has `header_timeout_secs`
(10) to send its whole request head, also while waiting for the next request on a kept-alive connection, so a client that sends
one byte a minute, or says nothing at all, is cut off (the "slow header" attack); a request not answered in `request_timeout_secs`
(30) gets a 408 (a body that trickles in); the head's size is bounded; and a connection that is over `max_http_connections`
(20,000) or `max_http_connections_per_ip` (100, per /64 for IPv6, off with `trust_proxy`) is dropped before anything is read. A
WebSocket leaves these counts once upgraded: the relay's per-address and rate limits apply to it. `tests/hardening.rs` attacks
the real server with a half-sent head, a silent connection, a stalled body and many connections. Not covered: a flood big enough
to fill the network link (that needs a provider or a proxy in front), and slow *reading* of a response by a client, which the
relay already cuts off for WebSockets (`stall_secs`).

## Running it as a service (hardened)

`contrib/privcord-server.service` is a systemd unit that gives the server only what it needs: its own data directory, network
sockets, no privileges (`NoNewPrivileges`, an empty capability set; use `CAP_NET_BIND_SERVICE` for ports below 1024), a
read-only system (`ProtectSystem=strict`), a filtered set of system calls, and memory and task limits. The steps are in the
file's header; `systemd-analyze security privcord-server` scores it.
