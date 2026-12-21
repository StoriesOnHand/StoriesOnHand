#!/usr/bin/env bash
# Local smoke test for the Rust server against a synthetic database.
set -euo pipefail
cd "$(dirname "$0")/.."
D=$(mktemp -d)
trap 'kill "${PID:-0}" 2>/dev/null || true; rm -rf "$D"' EXIT

python3 - "$D" <<'PY'
import sqlite3, sys, json, pathlib
d = pathlib.Path(sys.argv[1])
c = sqlite3.connect(d / 'gather.sqlite3')
c.execute("CREATE TABLE schema_version(id INTEGER PRIMARY KEY CHECK(id=1), version INTEGER NOT NULL)")
c.execute("INSERT INTO schema_version VALUES(1,42)")
c.commit(); c.close()
cfg = {
    "public_url": "http://localhost:18731",
    "session_secret": "smoke-test-session-secret-0123456789abcdef012345",
    "owner": {"username": "owner", "password_hash": "scrypt:32768:8:1$smokesalt$00"},
    "data_dir": str(d),
}
(d / 'settings.json').write_text(json.dumps(cfg))
PY

SOH_CONFIG=$D/settings.json SOH_ASSETS_DIR=assets SOH_BIND=127.0.0.1:18731 ./target/debug/soh-server >"$D/server.log" 2>&1 &
PID=$!
for _ in $(seq 1 60); do
  if curl -sS -o /dev/null http://127.0.0.1:18731/health 2>/dev/null; then break; fi
  if ! kill -0 "$PID" 2>/dev/null; then cat "$D/server.log"; exit 1; fi
  sleep 0.25
done

echo "--- health"
curl -sS -i http://127.0.0.1:18731/health | sed -n '1,10p'
echo "--- index /settings"
curl -sS -o /dev/null -w "%{http_code} %{content_type}\n" http://127.0.0.1:18731/settings
echo "--- unknown api"
curl -sS -o - -w " [%{http_code}]\n" http://127.0.0.1:18731/api/nope
echo "--- static asset"
curl -sS -o /dev/null -w "%{http_code} %{content_type} %{size_download}\n" http://127.0.0.1:18731/assets/app.js
echo "--- csrf-less mutation"
curl -sS -o - -w " [%{http_code}]\n" -X POST -H 'Content-Type: application/json' -d '{}' http://127.0.0.1:18731/api/settings
echo "--- untrusted host"
curl -sS -o - -w " [%{http_code}]\n" -H 'Host: evil.example' http://127.0.0.1:18731/health

kill "$PID" 2>/dev/null || true
wait "$PID" 2>/dev/null || true
echo "--- server log"
cat "$D/server.log"
