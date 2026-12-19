#!/usr/bin/env bash
#
# Copyright (c) Meta Platforms, Inc. and affiliates.
#
# This source code is licensed under the MIT license found in the
# LICENSE file in the root directory of this source tree.

# Installs bunnylol as a launchd system daemon on the host and exercises the
# service lifecycle. Requires macOS with passwordless sudo (GitHub macOS runners).

set -euo pipefail

repo_root="$(git rev-parse --show-toplevel)"
plist_path="/Library/LaunchDaemons/bunnylol.plist"
log_path="/var/log/bunnylol.log"
pid_path="/var/run/bunnylol.pid"
newsyslog_conf_path="/etc/newsyslog.d/bunnylol.conf"

log() {
  echo "::group::$*"
}

end_log() {
  echo "::endgroup::"
}

require_command() {
  if ! command -v "$1" >/dev/null 2>&1; then
    echo "error: required command not found: $1" >&2
    exit 1
  fi
}

wait_for_health() {
  for _ in $(seq 1 60); do
    if curl --fail --silent --show-error http://127.0.0.1:8000/health 2>/dev/null | grep -qx ok; then
      return
    fi
    sleep 1
  done

  echo "error: /health did not become ready" >&2
  sudo cat "$log_path" >&2 || true
  exit 1
}

cleanup() {
  sudo bunnylol service uninstall >/dev/null 2>&1 || true
}

if [ "$(uname -s)" != "Darwin" ]; then
  echo "error: this test must run on macOS" >&2
  exit 1
fi

require_command cargo
require_command curl

# Registered after the checks so rejecting a host never touches its services
trap cleanup EXIT

cd "$repo_root"

log "Build release binary"
cargo build --release --all-features
end_log

log "Install release binary into PATH"
sudo install -m 0755 target/release/bunnylol /usr/local/bin/bunnylol
bunnylol --version
end_log

log "Remove any stale service state"
sudo bunnylol service uninstall >/dev/null 2>&1 || true
end_log

log "Install bunnylol launchd service"
sudo bunnylol service install
test -f "$plist_path"
plutil -lint "$plist_path"
test "$(stat -f %Lp "$log_path")" = 600
test -f "$newsyslog_conf_path"
sudo launchctl print system/bunnylol >/dev/null
end_log

log "Verify /health"
wait_for_health
end_log

log "Verify command redirect"
response_headers="$(mktemp)"
curl --silent --show-error --output /dev/null --dump-header "$response_headers" \
  "http://127.0.0.1:8000/?cmd=gh%20facebook/react"
cat "$response_headers"
grep -Eq "^HTTP/[0-9.]+ 30[23]" "$response_headers"
grep -Eiq "^location: https://github.com/facebook/react" "$response_headers"
end_log

log "Check status and logs"
sudo bunnylol service status
sudo bunnylol service logs -n 20
end_log

log "Restart service"
sudo bunnylol service restart
wait_for_health
end_log

log "Stop and start service"
sudo bunnylol service stop
if sudo launchctl print system/bunnylol >/dev/null 2>&1; then
  echo "error: job still loaded after stop" >&2
  exit 1
fi
test -f "$plist_path"
if curl --fail --silent http://127.0.0.1:8000/health >/dev/null 2>&1; then
  echo "error: service still responding after stop" >&2
  exit 1
fi
# A second stop is a no-op, not an error
sudo bunnylol service stop
sudo bunnylol service start
wait_for_health
end_log

log "Restart a stopped service"
sudo bunnylol service stop
sudo bunnylol service restart
wait_for_health
end_log

log "Rotate log with newsyslog"
old_pid="$(cat "$pid_path")"
sudo newsyslog -F -f "$newsyslog_conf_path"
# newsyslog SIGHUPs the daemon; launchd restarts it, which writes a new pid
new_pid="$old_pid"
for _ in $(seq 1 30); do
  new_pid="$(cat "$pid_path" 2>/dev/null || true)"
  [ -n "$new_pid" ] && [ "$new_pid" != "$old_pid" ] && break
  sleep 1
done
echo "pid before rotation: $old_pid, after: $new_pid"
test -n "$new_pid"
test "$old_pid" != "$new_pid"
wait_for_health
for _ in $(seq 1 10); do
  [ -f "${log_path}.0.gz" ] && break
  sleep 1
done
test -f "${log_path}.0.gz"
test "$(stat -f %Lp "$log_path")" = 600
curl --fail --silent --show-error --output /dev/null "http://127.0.0.1:8000/?cmd=after%20rotation"
sudo grep -q "after rotation" "$log_path"
end_log

log "Uninstall service"
sudo bunnylol service uninstall
test ! -e "$plist_path"
test ! -e "$newsyslog_conf_path"
if sudo launchctl print system/bunnylol >/dev/null 2>&1; then
  echo "error: service still loaded after uninstall" >&2
  exit 1
fi
end_log

echo "launchd service test completed successfully."
