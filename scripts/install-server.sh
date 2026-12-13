#!/bin/sh
# Installs the PrivCord server on Linux (a Raspberry Pi, an old laptop, a Chromebook with Linux, a small server).
#
#   curl -fsSL https://github.com/raiden6767/PrivCord/releases/download/Server/install.sh | sudo sh
#
# What it does, in order (add --dry-run to only print it):
#   1. downloads the program for this machine from the release page and checks it against the SHA-256 published there
#   2. creates a system user "privcord" that owns nothing else, installs the program to /usr/local/bin
#   3. writes /etc/privcord/privcord-server.toml with `privcord-server init` (a PRIVATE server: it makes an access token),
#      points its data at /var/lib/privcord, and installs a locked-down systemd service
#   4. starts it and prints what you need next (the admin panel's setup code and the access token)
# It never opens a port on your router and never updates anything by itself: use `sudo privcord-server update` when you choose.
# Options: --dry-run   --open (a public server instead of a private one)   --turn (also run TURN)   --no-start
# Settings by environment: PRIVCORD_BASE (where releases are), PRIVCORD_SHA256 (the program's hash, if you know it from elsewhere),
#   PRIVCORD_PREFIX (install under another root, for testing), PRIVCORD_NO_SYSTEMD=1.
set -eu

BASE=${PRIVCORD_BASE:-https://github.com/raiden6767/PrivCord/releases/download/Server}
PREFIX=${PRIVCORD_PREFIX:-}
DRY=0; OPEN=0; TURN=0; START=1
for a in "$@"; do
  case "$a" in
    --dry-run) DRY=1 ;;
    --open) OPEN=1 ;;
    --turn) TURN=1 ;;
    --no-start) START=0 ;;
    -h|--help) sed -n '2,16p' "$0" 2>/dev/null | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "unknown option: $a (try --help)" >&2; exit 2 ;;
  esac
done

say() { printf '%s\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }
run() { if [ "$DRY" = 1 ]; then say "would run: $*"; else "$@"; fi; }

[ "$(uname -s)" = "Linux" ] || die "this installer is for Linux. On macOS or Windows download the program from the release page and run it by hand."
case "$(uname -m)" in
  x86_64|amd64) PLATFORM=linux-x86_64 ;;
  aarch64|arm64) PLATFORM=linux-aarch64 ;;
  *) die "no program is published for $(uname -m). Supported: 64-bit x86 and 64-bit ARM (a Raspberry Pi 3 or newer running a 64-bit system)." ;;
esac
if [ "$DRY" = 0 ] && [ -z "$PREFIX" ] && [ "$(id -u)" != 0 ]; then
  die "run it as root: curl -fsSL $BASE/install.sh | sudo sh"
fi
if command -v curl >/dev/null 2>&1; then
  fetch() { curl -fsSL "$1" -o "$2"; }
elif command -v wget >/dev/null 2>&1; then
  fetch() { wget -q "$1" -O "$2"; }
else
  die "needs curl or wget"
fi
command -v sha256sum >/dev/null 2>&1 || die "needs sha256sum (coreutils)"

BIN="$PREFIX/usr/local/bin/privcord-server"
CONF_DIR="$PREFIX/etc/privcord"
CONF="$CONF_DIR/privcord-server.toml"
DATA="$PREFIX/var/lib/privcord"
UNIT="$PREFIX/etc/systemd/system/privcord-server.service"

say "PrivCord server installer: $PLATFORM, from $BASE"
TMP=$(mktemp -d); trap 'rm -rf "$TMP"' EXIT

say "1/4 downloading and checking the program"
if [ "$DRY" = 1 ]; then
  say "would download: $BASE/privcord-server-$PLATFORM and $BASE/SHA256-$PLATFORM.txt, and compare the SHA-256"
else
  fetch "$BASE/privcord-server-$PLATFORM" "$TMP/privcord-server" || die "could not download the program"
  fetch "$BASE/SHA256-$PLATFORM.txt" "$TMP/sums" || die "could not download its checksum"
  WANT=${PRIVCORD_SHA256:-$(awk -v f="privcord-server-$PLATFORM" '$2==f || $2=="*"f {print $1}' "$TMP/sums" | head -n 1)}
  [ -n "$WANT" ] || die "the checksum list has no entry for $PLATFORM"
  GOT=$(sha256sum "$TMP/privcord-server" | awk '{print $1}')
  [ "$GOT" = "$WANT" ] || die "the download does not match its SHA-256 (got $GOT, expected $WANT). Nothing was installed."
  say "    SHA-256 matches: $GOT"
fi

say "2/4 installing the program and a user that owns nothing else"
run mkdir -p "$PREFIX/usr/local/bin" "$CONF_DIR"
if [ "$DRY" = 1 ]; then
  say "would install the program to $BIN"
else
  install -m 0755 "$TMP/privcord-server" "$BIN"
fi
if [ -z "$PREFIX" ] && ! id privcord >/dev/null 2>&1; then
  run useradd --system --home-dir /var/lib/privcord --shell /usr/sbin/nologin privcord
fi

say "3/4 writing the settings (a private server unless --open)"
if [ -e "$CONF" ]; then
  say "    $CONF exists: left alone"
elif [ "$DRY" = 1 ]; then
  say "would run: privcord-server -c $CONF init $([ "$TURN" = 1 ] && echo --turn) $([ "$OPEN" = 1 ] && echo --open)"
else
  FLAGS=""; [ "$TURN" = 1 ] && FLAGS="$FLAGS --turn"; [ "$OPEN" = 1 ] && FLAGS="$FLAGS --open"
  # shellcheck disable=SC2086
  "$BIN" -c "$CONF" init $FLAGS > "$TMP/init.txt"
  sed -i "s#^data_dir = .*#data_dir = \"/var/lib/privcord\"#" "$CONF"
  chmod 0640 "$CONF"
  [ -n "$PREFIX" ] || chown root:privcord "$CONF"
  cat "$TMP/init.txt"
fi
run mkdir -p "$DATA"
[ -n "$PREFIX" ] || run chown privcord:privcord "$DATA"
[ "$DRY" = 1 ] || chmod 0700 "$DATA"

if [ "${PRIVCORD_NO_SYSTEMD:-0}" = 1 ] || ! command -v systemctl >/dev/null 2>&1; then
  say "4/4 no systemd here: start it yourself with: $BIN -c $CONF serve"
else
  say "4/4 installing the service"
  if [ "$DRY" = 1 ]; then
    say "would download $BASE/privcord-server.service, compare its SHA-256, install it to $UNIT, enable and start it"
  else
    # Checked against the same checksum list as the program, and put in place only whole (a copy beside it, then a rename).
    fetch "$BASE/privcord-server.service" "$TMP/privcord-server.service" || die "could not download the service file"
    WANT=$(awk '$2=="privcord-server.service" || $2=="*privcord-server.service" {print $1}' "$TMP/sums" | head -n 1)
    [ -n "$WANT" ] || die "the checksum list has no entry for the service file. Nothing was changed in systemd."
    GOT=$(sha256sum "$TMP/privcord-server.service" | awk '{print $1}')
    [ "$GOT" = "$WANT" ] || die "the service file does not match its SHA-256 (got $GOT, expected $WANT). Nothing was changed in systemd."
    mkdir -p "$(dirname "$UNIT")"
    install -m 0644 "$TMP/privcord-server.service" "$UNIT.new"
    mv -f "$UNIT.new" "$UNIT"
    systemctl daemon-reload
    if [ "$START" = 1 ]; then
      systemctl enable --now privcord-server
      sleep 2
      say ""
      say "running. The admin panel's one-time setup code is in the log:"
      say "    journalctl -u privcord-server --no-pager | grep -i 'setup code'"
    else
      systemctl enable privcord-server
      say "enabled but not started (--no-start). Start it with: systemctl start privcord-server"
    fi
  fi
fi
say ""
say "next:"
say "  privcord-server -c $CONF doctor     checks your network and tells you what is unsafe"
say "  nothing is reachable from the internet until you decide: see the README's \"Reachable without a router change\""
say "  sudo privcord-server update         when you want a newer program (it checks a signature and keeps the old one: rollback)"
