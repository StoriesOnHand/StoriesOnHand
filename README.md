# Stories on Hand — Rust

Compatibility-preserving Rust implementation of the Stories on Hand media
suite backend. The existing frontend (`assets/`) is served unchanged, and the
server runs directly against the existing SQLite database, encrypted secret
stores, session cookies and configuration — no data migration is required.

Status: **live** — see `STATUS.md` for the verified feature surface and test
results, and `docs/DEPLOY-RUST.md` for container deployment.

## Layout

- `crates/soh-core` — shared core: config, SQLite access, Fernet stores,
  Flask-compatible signed session cookies, Werkzeug password hashes,
  acquisition engine clients/runtime, catalog, libraries, readers, subtitles,
  notifications, backups and background-worker support.
- `crates/soh-server` — axum HTTP server: router, request guard (trusted host,
  alias redirect, Origin/CSRF, JSON body validation, size limits), security
  headers, health endpoint, static/SPA serving, API/page routes and the
  background worker supervisor.
- `assets/` — frontend and packaged data (guide snapshot, help, docs).
- `docs/routes.json` — route inventory used by the parity test.
- `scripts/smoke.sh` — runs the server against a synthetic DB and curls it.
- `Dockerfile.rust` — production image (non-root, read-only friendly).

## Compatibility anchors

| Concern | Behavior |
| --- | --- |
| Session cookie | Flask `gather_session` — itsdangerous `URLSafeTimedSerializer` (HMAC-SHA1, `hmac` key derivation, salt `cookie-session`, 7-day max age); cross-verified against Python-issued cookies |
| Password hashes | Werkzeug `scrypt:32768:8:1$salt$hex` and `pbkdf2:sha256:N$salt$hex` |
| Encrypted stores | Fernet with SHA-256-derived per-store keys; Web Push subscriptions use Python's nested `keys` shape |
| Database | `gather.sqlite3`, WAL, pooled readers + one serialized writer, existing schema identifiers preserved |
| Request guard | trusted hosts, alias 308, Origin + `X-CSRF-Token`, `application/json`, object body, 64 KiB cap |

## Build and test

```sh
cargo test --workspace      # 474 passed, 0 failed (1 ignored)
cargo build --release -p soh-server
bash scripts/smoke.sh       # synthetic DB smoke test on 127.0.0.1:18731
```

## Run

```sh
SOH_CONFIG=/config/settings.json SOH_ASSETS_DIR=assets SOH_BIND=0.0.0.0:8080 ./target/release/soh-server
```

The server refuses to start if the database is missing or has no
`schema_version` row, so it can never silently create a fresh schema over
existing data.
