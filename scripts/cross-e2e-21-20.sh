#!/bin/bash
# Cross-machine e2e: host(the21th) -> relay(the20th Tailscale, non-conflicting port) -> viewer(the20th)
# Does not touch system freedomdesk.service, 47801, Showtime, halo, freedom-cloud, MPF.
set -euo pipefail
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH"

RELAY_PORT="${RELAY_PORT:-47890}"
HOST_PORT="${HOST_PORT:-47891}"
RELAY_IP="${RELAY_IP:-100.115.64.43}"
SESSION_NAME="${SESSION_NAME:-e2e-21-20}"
SECRET_DIR="${SECRET_DIR:-$HOME/Developer/FreedomDesk-win/.e2e-secrets}"
BIN20="${BIN20:-$HOME/Developer/FreedomDesk-win/target/release}"
if [ ! -x "$BIN20/fd-relay" ]; then
  BIN20="$HOME/Developer/FreedomDesk-win/target/debug"
fi

mkdir -p "$SECRET_DIR"
chmod 700 "$SECRET_DIR"
if [ ! -f "$SECRET_DIR/pairing" ]; then
  HTOK=$(openssl rand -base64 24 | tr -d '/+=' | head -c 24)
  VTOK=$(openssl rand -base64 24 | tr -d '/+=' | head -c 24)
  printf '%s %s %s\n' "$SESSION_NAME" "$HTOK" "$VTOK" > "$SECRET_DIR/pairing"
  chmod 600 "$SECRET_DIR/pairing"
fi
# read without printing
read -r SESS HTOK VTOK < "$SECRET_DIR/pairing"

CFG_VIEW=$(mktemp -d /tmp/fd-e2e-view.XXXXXX)
CFG_HOST_REMOTE="/tmp/fd-e2e-host-cfg"  # outside the fetch-only worktree
LOGDIR="$SECRET_DIR/logs"
mkdir -p "$LOGDIR"
chmod 700 "$LOGDIR"

cleanup() {
  set +e
  if [ -n "${RELAY_PID:-}" ]; then kill "$RELAY_PID" 2>/dev/null; wait "$RELAY_PID" 2>/dev/null; fi
  ssh -o BatchMode=yes -o ConnectTimeout=10 the21th "[ -f $CFG_HOST_REMOTE/host.pid ] && kill \$(cat $CFG_HOST_REMOTE/host.pid) 2>/dev/null; rm -rf $CFG_HOST_REMOTE" || true
  rm -rf "$CFG_VIEW"
}
trap cleanup EXIT

echo "=== fd-relay on ${RELAY_IP}:${RELAY_PORT} ==="
# pairing-file so tokens are not on the command line
"$BIN20/fd-relay" --listen "${RELAY_IP}:${RELAY_PORT}" --pairing-file "$SECRET_DIR/pairing" \
  >"$LOGDIR/relay.log" 2>&1 &
RELAY_PID=$!
sleep 0.4
if ! kill -0 "$RELAY_PID" 2>/dev/null; then
  echo "FAIL: relay did not start" >&2
  tail -n 40 "$LOGDIR/relay.log" >&2
  exit 1
fi

echo "=== viewer id ==="
VIEW_FP=$("$BIN20/freedomdesk" --config-dir "$CFG_VIEW" id 2>/dev/null | awk '/Device fingerprint/{print $NF}')
echo "viewer_fp=$VIEW_FP"

echo "=== start host on the21th (DISPLAY=:0, port ${HOST_PORT}, relay outbound) ==="
# Copy pairing host token to the21th 0600 file without echoing
ssh -o BatchMode=yes -o ConnectTimeout=15 the21th "mkdir -p $CFG_HOST_REMOTE && chmod 700 $CFG_HOST_REMOTE"
# Send only needed fields via stdin to a remote file
printf '%s\n' "$HTOK" | ssh -o BatchMode=yes the21th "umask 077; cat > $CFG_HOST_REMOTE/host.token"
# host.token is 0600; passed with --relay-token-file so it never hits the process list

ssh -o BatchMode=yes the21th "set -e
export PATH=\$HOME/.local/bin:\$HOME/.cargo/bin:\$PATH
export DISPLAY=:0
export XAUTHORITY=/run/user/1000/gdm/Xauthority
BIN=\$HOME/Developer/FreedomDesk-win-wt/target/release
# host fingerprint
\$BIN/freedomdesk --config-dir $CFG_HOST_REMOTE id 2>/dev/null | awk '/Device fingerprint/{print \$NF}' > $CFG_HOST_REMOTE/fp
nohup \$BIN/freedomdesk --config-dir $CFG_HOST_REMOTE host \
  --bind 127.0.0.1 --port $HOST_PORT --once \
  --unattended-viewer '$VIEW_FP' \
  --relay tcp://${RELAY_IP}:${RELAY_PORT} \
  --relay-session '$SESS' --relay-token-file $CFG_HOST_REMOTE/host.token \
  >$CFG_HOST_REMOTE/host.log 2>&1 &
echo \$! > $CFG_HOST_REMOTE/host.pid
sleep 0.8
if ! kill -0 \$(cat $CFG_HOST_REMOTE/host.pid) 2>/dev/null; then
  echo FAIL_HOST_START
  tail -n 50 $CFG_HOST_REMOTE/host.log
  exit 1
fi
cat $CFG_HOST_REMOTE/fp
"
HOST_FP=$(ssh -o BatchMode=yes the21th "cat $CFG_HOST_REMOTE/fp")
echo "host_fp=$HOST_FP"

echo "=== viewer on the20th via relay (headless, 3 frames) ==="
# token via 0600 file, not on the command line
VTOK_FILE="$CFG_VIEW/relay.token"
( umask 077; printf '%s\n' "$VTOK" > "$VTOK_FILE" )
set +e
"$BIN20/freedomdesk" --config-dir "$CFG_VIEW" view \
  "relay://${SESS}@${RELAY_IP}:${RELAY_PORT}" \
  --relay-token-file "$VTOK_FILE" \
  --expect-fingerprint "$HOST_FP" --trust-new \
  --headless --frames 3 --seconds 20 \
  >"$LOGDIR/viewer.log" 2>&1
VC=$?
set -e
echo "viewer_exit=$VC"
# Summarize viewer log without tokens
grep -Eiv 'token|password|secret|HTOK|VTOK' "$LOGDIR/viewer.log" | tail -n 40 || true
if [ "$VC" -eq 0 ]; then
  echo "OK: cross-machine relay e2e passed (host=the21th relay=the20th:${RELAY_PORT} viewer=the20th frames=3)"
else
  echo "FAIL: viewer exit $VC"
  # host log without secrets
  ssh -o BatchMode=yes the21th "grep -Eiv 'token|password|secret' $CFG_HOST_REMOTE/host.log | tail -n 40" || true
  exit 1
fi
