# Updates, rollback and the installer (server)

## One-line install (Linux)
`curl -fsSL https://github.com/raiden6767/PrivCord/releases/download/Server/install.sh | sudo sh` (add `--dry-run` first to read what it
would do). It checks the program's SHA-256 against the release page, makes a user `privcord`, writes a **private** settings file,
installs a locked-down systemd service and starts it. 64-bit x86 and 64-bit ARM (Raspberry Pi 3 and newer with a 64-bit system).
The first install can rely only on HTTPS and that hash; every later update is checked with a signature (below).

## Updating
* `privcord-server update --check` says whether a newer build exists. Nothing updates by itself.
* `sudo privcord-server update` downloads the signed manifest and its signature, refuses it unless one of the release keys written
  into this program signed it, checks the program file against the manifest, keeps the running program as `privcord-server.prev`,
  and puts the new one in place. Then `sudo systemctl restart privcord-server`.
* `sudo privcord-server rollback` swaps back to the kept program (again to go forward). A release older than the running program is
  refused by `update`; going back is `rollback` on purpose.
* It needs write access to the program's folder, so it runs as root, not as the service user: the service cannot replace its own
  program.

## One-time setup for the maintainer (needed before `update` works)
1. `privcord-server release-key --out release.key` writes the secret to a new private file (it is never printed) and prints the public key.
2. Add the **public** line to `crates/privcord-server/src/update_keys.txt` and commit it (it is compiled into every program).
3. Add the **secret** as the repository secret `RELEASE_SIGNING_KEY`. Keep a copy somewhere safe: lose it and programs already
   installed can never update to a release signed with a new key (a new key must ship in a program they already trust, so keep the
   old key in the file while moving to a new one).
4. Run the "Server binaries" workflow with publish ticked. Without the secret the release is published unsigned and a warning says
   so; `update` then refuses it.

Each run of the workflow is one build number up; the build number is compiled in, and `update` only moves forward.
