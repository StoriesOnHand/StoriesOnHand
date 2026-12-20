# Architecture — Stories on Hand (Rust)

## Decision: Rust, not Go

Chosen: **Rust**, single static binary, `axum` + `tokio`, `rusqlite` (SQLite,
no ORM), `serde_json`, reuse the existing `assets/` frontend unchanged.

Why Rust here, specifically:

1. **The hard compatibility work is already done and verified in Rust.** The
   signed `gather_session` cookie (HMAC-SHA1, `hmac` key derivation, Flask key
   order), Werkzeug scrypt/PBKDF2 verification, Fernet per-store key
   derivation, and the SQLite layout all have Rust implementations that were
   checked byte-for-byte against the live Python container. Going to Go means
   redoing that work with new crypto-dependency choices.
2. **Resource floor.** Go's GC runtime costs memory and latency at idle; the
   Python/Gunicorn app already sits at ~340 MB of a 512 MB limit. A Rust axum
   binary serving SQLite is a few MB resident, so the replacement leaves room
   for the media servers that now live in the same box.
3. **"Any AI can fix it"** — achieved through conventions, not the language:
   - One concern per file, each file under ~600 lines; no macro-heavy DSLs, no
     ORM codegen, no hidden DI. A reader can open a file and see SQL, routing,
     and validation in plain text.
   - Explicit SQL against named tables (same names as Python, no renaming), so
     an agent can diff Python query ↔ Rust query 1:1.
   - Every route handler ≤ 60 lines; business rules live in `soh-*` service
     modules with unit tests next to them.
   - Deterministic error surface: handlers return `AppError` → the exact JSON
     `{message}` and status the Python app returned, so UI code keeps working
     and an agent can grep one message.
   - `docs/routes.json` remains the route inventory; `docs/PARITY.md` is the
     authoritative checklist. Tests are named after the Python behaviour they
     protect.

Go would also work; it is not worth discarding verified crypto/session
compatibility to switch.

## Crate plan (workspace)

| Crate | Responsibility |
| --- | --- |
| `soh-core` | config, db, crypto (Fernet), password hashes, session codec, time/ids, error types, naming tokens, release parsing/scoring, language prefs |
| `soh-store` (new) | typed access to each table group: accounts, catalog, requests, profiles, library, subtitles, notifications, diagnostics — one module per table group, plain SQL |
| `soh-jobs` (new) | in-process scheduler + durable SQLite job queue (acquisition, scans, subtitle search, RSS sync, backups, cleanup); no external broker |
| `soh-clients` (new) | HTTP adapters: TMDB/TVDB metadata, Prowlarr/Newznab/Torznab indexers, SABnzbd/qBittorrent/NZBGet/Transmission/Deluge (connection-only), Plex/Jellyfin/Emby/Kavita/Grimmory/Audiobookshelf connectors, notification targets |
| `soh-server` | axum app: guard, headers, auth, all `/api/*` routes, static/SPA, background task startup, migrations runner |
| `soh-cli` (new) | migrate/import, backup, reset-owner, diagnostics, parity-diff |

Frontend: `assets/` served unchanged. Templates that Python rendered server-side
(`/license`, `/disclaimer`, `/ai-disclosure`, `/help`) become static HTML files
copied from the Python templates, not a template engine.

## Security model (kept identical, then tightened where invisible to clients)

- Trusted host allowlist, alias-host 308 redirect to `public_url`.
- All non-GET/HEAD/OPTIONS require `Origin` (when present) in allowed origins
  **and** `X-CSRF-Token` == session `csrf`, `Content-Type: application/json`,
  JSON object body, 64 KiB cap.
- Session: signed `gather_session` cookie (HttpOnly, Secure, SameSite=Lax,
  7 days), `owner_session` / `local_session` / `media_session` proof tokens
  hashed in SQLite so logout and admin revoke work across restarts.
- Login rate limits: 10/15 min per address+username, 30/15 min per address.
- Passwords: Werkzeug-compatible hashes; never re-hash on login unless the
  format is unknown.
- Secrets (connection credentials, notification targets, webpush, instance
  settings) stay Fernet-encrypted at rest with the same per-store keys as
  Python. Never logged, never returned to the browser.
- Server refuses to start on missing DB / unknown schema version; migrations
  are additive and run only forward on an explicit version gate.

## Job engine

Tokio tasks + SQLite queue table with `state, attempts, run_after, lease_until`.
Single writer connection serialises state changes; workers run outside the
request path. Every job is idempotent and resumable after crash; a job row is
the source of truth for the UI. This replaces Gunicorn background threads and
the diagnostics lock contention ("Recent problem history could not be saved").

## Performance targets

- Idle RSS < 60 MB; 1 000-request `/api/session` loop p95 < 10 ms locally.
- All list endpoints served from indexed SQL; no N+1 across catalog/requests.
- Startup < 500 ms on an existing 120-table database.

## Test strategy (how "100%" is proven)

1. **Golden fixtures from Python** — dump request/response pairs for every route
   from the live container into `tests/golden/`, replay against Rust, diff.
2. **Ported unit tests** — the 143 Python test files (19.8k lines) port by
   module; each Rust module lands with its ported cases.
3. **Refusal tests** — every guard condition (host, CSRF, JSON, size, auth,
   admin, rate limit) has an HTTP test.
4. **No-mutation tests** — run against a scratch copy of a real SQLite file and
   assert byte-identical tables after read requests.
5. **Browser e2e** — existing Playwright-style UI checks run against the Rust
   server before any cutover.
