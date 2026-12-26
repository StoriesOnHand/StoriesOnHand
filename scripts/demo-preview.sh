#!/usr/bin/env bash
# Run the Rust server as an isolated, synthetic-data demo preview.
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ "${1:-}" == "--help" ]]; then
  printf 'Usage: SOH_DEMO_PORT=18187 SOH_DEMO_BINARY=target/debug/soh-server scripts/demo-preview.sh\n'
  printf 'The preview uses a fresh scratch directory and only binds to 127.0.0.1.\n'
  exit 0
fi

SCRATCH_ROOT="${SOH_DEMO_SCRATCH_ROOT:-/opt/data/profiles/story-builder/cache/scratch}"
PORT="${SOH_DEMO_PORT:-$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')}"
BINARY="${SOH_DEMO_BINARY:-$PWD/target/debug/soh-server}"
if [[ ! -x "$BINARY" ]]; then
  printf 'Build the server first: cargo build --locked -p soh-server\n' >&2
  exit 1
fi
mkdir -p "$SCRATCH_ROOT"
D=$(mktemp -d "$SCRATCH_ROOT/soh-demo-XXXXXX")
PID=""
cleanup() {
  if [[ -n "$PID" ]]; then
    kill "$PID" 2>/dev/null || true
    wait "$PID" 2>/dev/null || true
  fi
  if [[ -n "$D" && -d "$D" ]]; then
    rm -rf "$D"
  fi
}
trap cleanup EXIT INT TERM

SOH_DEMO_MODE=1 \
SOH_CONFIG="$D/settings.json" \
SOH_DATA_DIR="$D/data" \
SOH_ASSETS_DIR="$PWD/assets" \
SOH_PUBLIC_URL="http://127.0.0.1:$PORT" \
SOH_BIND="127.0.0.1:$PORT" \
  "$BINARY" >"$D/server.log" 2>&1 &
PID=$!

for _ in $(seq 1 80); do
  if curl -fsS "http://127.0.0.1:$PORT/health" 2>/dev/null | python3 -c 'import json,sys; d=json.load(sys.stdin); sys.exit(0 if d.get("ok") is True and "mode" in d else 1)' 2>/dev/null; then
    printf 'Isolated demo: http://127.0.0.1:%s\n' "$PORT"
    printf 'Synthetic data only; scratch: %s\n' "$D"
    wait "$PID"
    exit $?
  fi
  if ! kill -0 "$PID" 2>/dev/null; then
    printf 'Demo server exited; log: %s\n' "$D/server.log" >&2
    exit 1
  fi
  sleep 0.25
done
printf 'Demo server did not become healthy; log: %s\n' "$D/server.log" >&2
exit 1
