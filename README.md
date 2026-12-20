# Stories on Hand — Rust rewrite

Staged, compatibility-preserving Rust replacement for the Python/Flask backend
of Stories on Hand. The existing frontend (`assets/`) is reused unchanged.

Status: **Milestone 0 (foundation)** — not yet deployable as the production
backend. See `STATUS.md` for the verified state and the milestone plan.

## Layout

- `crates/soh-core` — shared core: config, SQLite access, Fernet stores,
  Flask-compatible signed session cookies, Werkzeug password hashes.
- `crates/soh-server` — axum HTTP server: router, request guard (trusted host,
  alias redirect, Origin/CSRF, JSON body validation, size limits), security
  headers, health endpoint, static/SPA serving.
- `assets/` — copy of `storiesonhand_web/static` (frontend served as-is).
- `docs/routes.json` — route inventory extracted from the Python app.
- `scripts/smoke.sh` — runs the server against a synthetic DB and curls it.

## Compatibility anchors (do not drift)

| Concern | Python | Rust |
| --- | --- | --- |
| Session cookie | Flask `gather_session`, itsdangerous `URLSafeTimedSerializer` (HMAC-SHA1, `hmac` key derivation, salt `cookie-session`, 7-day max age) | `soh_core::session` — cross-verified against Python-issued cookies and deterministic vectors |
| Password hashes | Werkzeug `scrypt:32768:8:1$salt$hex`, `pbkdf2:sha256:N$salt$hex` | `soh_core::password` — verified against Python-generated hashes |
| Encrypted stores | Fernet with SHA-256-derived per-store keys | `soh_core::crypto` |
| Database | `gather.sqlite3`, WAL, pooled readers + one serialized writer | `soh_core::db` |
| Request guard | trusted hosts, alias 308, Origin + `X-CSRF-Token`, `application/json`, object body, 64 KiB cap | `soh_server::app` |

## Build and test

```sh
cargo test --workspace      # 25 core + 12 HTTP tests
cargo build
bash scripts/smoke.sh       # synthetic DB smoke test on 127.0.0.1:18731
```

## Run

```sh
SOH_CONFIG=/config/settings.json SOH_ASSETS_DIR=assets SOH_BIND=0.0.0.0:8000 ./target/release/soh-server
```

The server refuses to start if the database is missing or has no
`schema_version` row, so it can never silently create a fresh schema over
existing data.
