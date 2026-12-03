#!/usr/bin/env bash
# Local host → relay → viewer smoke test. Uses non-default ports (47882/47883).
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
if [[ -z "${DISPLAY:-}" ]] && [[ -f /run/user/1000/gdm/Xauthority ]]; then
  export DISPLAY="${DISPLAY:-:0}"
  export XAUTHORITY="${XAUTHORITY:-/run/user/1000/gdm/Xauthority}"
fi
BIN="${BIN:-$ROOT/target/debug}"
if [[ ! -x "$BIN/fd-relay" ]] || [[ ! -x "$BIN/freedomdesk" ]]; then
  cargo build -p fd-relay -p freedomdesk
  BIN="$ROOT/target/debug"
fi

# Mix versions for compatibility runs (e.g. an old relay or old host):
RELAY_BIN="${RELAY_BIN:-$BIN/fd-relay}"
HOST_BIN="${HOST_BIN:-$BIN/freedomdesk}"
VIEW_BIN="${VIEW_BIN:-$BIN/freedomdesk}"
SCHEME="${SCHEME:-tcp}"          # tcp | ws
TOKEN_MODE="${TOKEN_MODE:-saved}" # saved (relay-token store) | file (--relay-token-file, works with old viewers)
RELAY_PORT="${RELAY_PORT:-47882}"
HOST_PORT="${HOST_PORT:-47883}"
SESSION="e2e-test"
HTOK="hosttok12345678"
VTOK="viewtok12345678"
CFG_HOST=$(mktemp -d)
CFG_VIEW=$(mktemp -d)
trap 'rm -rf "$CFG_HOST" "$CFG_VIEW"; kill $(jobs -p) 2>/dev/null || true' EXIT

echo "=== fd-relay on 127.0.0.1:$RELAY_PORT ==="
"$RELAY_BIN" --listen "127.0.0.1:$RELAY_PORT" \
  --pair "${SESSION}:${HTOK}:${VTOK}" &
sleep 0.3

echo "=== viewer id (for host unattended list) ==="
VIEW_FP=$("$VIEW_BIN" --config-dir "$CFG_VIEW" id 2>/dev/null | awk '/Device fingerprint/{print $NF}')
HOST_FP=$("$HOST_BIN" --config-dir "$CFG_HOST" id 2>/dev/null | awk '/Device fingerprint/{print $NF}')

echo "=== host (relay outbound) ==="
if [[ "$SCHEME" == ws ]]; then URL="ws://127.0.0.1:$RELAY_PORT/v1/relay"; else URL="tcp://127.0.0.1:$RELAY_PORT"; fi
"$HOST_BIN" --config-dir "$CFG_HOST" host --once --unattended-viewer "$VIEW_FP" \
  --relay "$URL" --relay-session "$SESSION" --relay-token "$HTOK" &
sleep 0.5

echo "=== viewer via relay (headless) ==="
ADDR="relay://${SESSION}@${URL}"
TOKEN_ARGS=()
if [[ "$TOKEN_MODE" == saved ]]; then
  # The saved per-machine token (GUI path), no --relay-token flag.
  printf '%s\n' "$VTOK" | "$VIEW_BIN" --config-dir "$CFG_VIEW" relay-token "$ADDR" --stdin
else
  ( umask 077; printf '%s\n' "$VTOK" > "$CFG_VIEW/relay.token" )
  TOKEN_ARGS=(--relay-token-file "$CFG_VIEW/relay.token")
fi
"$VIEW_BIN" --config-dir "$CFG_VIEW" view "$ADDR" "${TOKEN_ARGS[@]}" \
  --expect-fingerprint "$HOST_FP" --trust-new --headless --frames 3 --seconds 15

echo "OK: relay e2e passed"