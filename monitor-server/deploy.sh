#!/usr/bin/env bash
# Build the RTC monitor-server from THIS local source tree and deploy it to the
# signaling host. Source is shipped via tar-over-ssh (no rsync needed), built
# natively on the remote (it has the cargo toolchain), then the binary at
# /usr/local/bin/rtc-monitor-server (run by systemd unit rtc.service) is backed up,
# atomically replaced, and the service restarted.
#
# Run from Git Bash / the Bash tool:   bash deploy.sh
# Override any of the vars inline:      HOST=ubuntu@1.2.3.4 bash deploy.sh
#
# The change is observe-only (reads the ?n= query param, adds a dashboard column);
# it does not touch the signaling wire, so client pairing is unaffected.
set -euo pipefail

HOST="${HOST:-ubuntu@158.180.4.166}"
KEY="${KEY:-/c/Users/User/.ssh/ssh-key-2026-06-15.key}"
SERVICE="${SERVICE:-rtc.service}"
BIN_DEST="${BIN_DEST:-/usr/local/bin/rtc-monitor-server}"
REMOTE_SRC="${REMOTE_SRC:-/home/ubuntu/deploy/monitor-server}"

SRC_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SSH=(ssh -i "$KEY" -o BatchMode=yes -o ConnectTimeout=15 "$HOST")

echo ">> [1/4] shipping source -> $HOST:$REMOTE_SRC"
"${SSH[@]}" "mkdir -p '$REMOTE_SRC'"
tar czf - -C "$SRC_DIR" --exclude target --exclude .git . \
  | "${SSH[@]}" "tar xzf - -C '$REMOTE_SRC'"

echo ">> [2/4] building --release on remote (-j1; adds a temporary swapfile on low-RAM hosts)"
# The signaling host is a ~1 GB instance with no swap. A default parallel release
# build of the async stack (tokio at opt-level=3) exhausts RAM and wedges the box,
# which also degrades the live service. So: build single-threaded, and on a low-RAM
# host add a temporary 2 G swapfile for the duration of the build (removed on exit).
"${SSH[@]}" "REMOTE_SRC='$REMOTE_SRC' bash -s" <<'REMOTE'
set -e
need_swap=0
mem_total=$(free -m | awk '/^Mem:/{print $2}')
if [ ! -e /swapfile ] && ! swapon --show | grep -q . && [ "${mem_total:-0}" -lt 1536 ]; then
  need_swap=1
fi
cleanup() { if [ "$need_swap" = 1 ]; then sudo swapoff /swapfile 2>/dev/null || true; sudo rm -f /swapfile; fi; }
trap cleanup EXIT
if [ "$need_swap" = 1 ]; then
  echo "   low RAM (${mem_total}M) - adding temporary 2G swapfile for the build"
  sudo fallocate -l 2G /swapfile 2>/dev/null || sudo dd if=/dev/zero of=/swapfile bs=1M count=2048 status=none
  sudo chmod 600 /swapfile
  sudo mkswap /swapfile >/dev/null
  sudo swapon /swapfile
fi
source ~/.cargo/env
cd "$REMOTE_SRC"
cargo build --release -j 1
REMOTE

echo ">> [3/4] backup + swap binary + restart $SERVICE"
"${SSH[@]}" "
  set -e
  sudo cp -a '$BIN_DEST' '$BIN_DEST.bak.\$(date +%s)' 2>/dev/null || true
  sudo systemctl stop '$SERVICE'
  sudo install -m 0755 '$REMOTE_SRC/target/release/rtc-monitor-server' '$BIN_DEST'
  sudo systemctl start '$SERVICE'
"

echo ">> [4/4] status"
"${SSH[@]}" "systemctl is-active '$SERVICE'; pgrep -a -f rtc-monitor-server || true"
echo ">> done. Tunnel 8787 and open http://127.0.0.1:8787 to see the new 'name' column."
