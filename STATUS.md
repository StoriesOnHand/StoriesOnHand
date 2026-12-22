# Status — 2026-12-20

> **Update 2026-12-21 (later):** catalog discovery/search results are now
> persisted to the `catalog` table with `catalogId` attached so hero and card
> actions open the right detail/request flow. The interface received a full
> visual refresh (`assets/refresh.css`, `assets/refresh.js`): warm-obsidian
> palette, persistent full-width sidebar with expanded media navigation, real
> search field, editorial hero with ambient backdrop, refined cards, forms,
> settings workspace, dialogs, tables, and responsive mobile navigation.
> Verified: `cargo test --workspace` passes (348 core tests, 1 ignored; all
> server integration suites green), parity `missing=0 allowlist=3`, desktop and
> 390px mobile browser sweeps across home/requests/library/watchlist/
> notifications/issues/settings/account/calendar/wanted/library-tools with no
> overflow, and live `https://over.lagonsoul.com` serves the refreshed sign-in
> screen. Deployed as `storiesonhand-rust:local`; commit `10abfc1`.
>
> **Update 2026-12-21:** the Rust server is now live in production on TrueNAS.
> Compose service `storiesonhand` runs local image `storiesonhand-rust:local`
> (built from `Dockerfile.rust`); rollback file is
> `/mnt/Apps/Deployments/storiesonhand/compose.python.yaml`. Verified:
> `cargo test --workspace` 474 passed / 0 failed / 1 ignored; route-parity test
> covers all 408 Python rules with zero missing; container verified against a
> copy of production data (login, session, 74-route admin GET sweep, SPA);
> live health/session/UI verified on `https://over.lagonsoul.com`. Background
> workers (acquisition engine, notifications, release feed, subtitles,
> inventory, reader accounts, Plex watchlist, list sync, backups, updates) run
> with DB leases. Sections below are the historical milestone log.

Scope locked by owner: full suite minus music; Rust (see `docs/ARCHITECTURE.md`);
downloaders connection-only; parity checklist and milestones M1–M11 in
`docs/PARITY.md`. Python reference: 28.8k lines, 408 routes, 120 tables,
143 test files. M0 below is complete; current milestone is **M1 (auth &
session lifecycle)**.

## Verified now

- `cargo test --workspace`: 25 core unit tests + 12 HTTP integration tests +
  7 M1 auth integration tests (`tests/m1_auth.rs`) pass — 44 total.
- `scripts/smoke.sh`: server starts against a synthetic DB; `/health` 200 JSON
  with CSP/nosniff/DENY/same-origin/permissions headers and `no-store`;
  `/settings` serves `index.html`; unknown `/api/*` returns the exact Python
  JSON 404 message; `/assets/app.js` 286 225 bytes; CSRF-less POST → 403;
  untrusted Host → 400; graceful SIGTERM shutdown.
- Compatibility vectors confirmed against the live Python runtime
  (`docker exec storiesonhand python`): derived session key
  `c05b25fe…cee8d2c`, deterministic cookie at ts 1700000000 ending
  `.ZVPxAA.fPwCK-T3GI3-YVwOlT6flczy_H8`, Flask-issued cookie decodes, Python
  scrypt/pbkdf2 hashes verify, Werkzeug implicit PBKDF2 default is 1 000 000.
- Fernet crate switched to pure-Rust `rustcrypto` feature (no OpenSSL system
  dependency).
- `serde_json` built with `preserve_order` so session JSON key order matches
  Flask's insertion order (needed for byte-identical cookies).

## M1 auth + session lifecycle — implemented (2026-12-20)

- `soh-core/src/auth.rs`: the compatibility layer ported from the Python
  reference. `load_user()` reproduces `session.clear()` semantics (invalid
  identity → None), owner sessions (`sha256("storiesonhand-owner-session\0"+t)`,
  7-day expiry), local reader sessions (43-char tokens, SHA-256 digests,
  `BEGIN IMMEDIATE` login recheck, expired/disabled/merged users rejected),
  Werkzeug hash verification, `capabilities()` over the 6 `user_privilege`
  keys, `content_policy` defaults/visibleKinds, `visible-media-types`,
  `onboarding-complete`, `Jobs.enabled()` (`engine_setting['enabled']=='true'`),
  public reader URL validation, and redacted `instance.enc` public settings
  (`name`, `welcome` only).
- `soh-server/src/auth_routes.rs`: `GET /api/session`, `POST /api/login`,
  `POST /api/logout` matching the Flask contract (anonymous shape, provider
  list, fresh CSRF on cleared sessions, `downloadsEnabled`, `setupRequired`,
  `sharedLibrary`, `readingLibraries`, `nativeReadingSources`,
  `contentPolicy`, `visibleMediaKinds`, `instance`). Login accepts the owner
  account (case-insensitive username) or a local reader; 15-minute sliding
  limits of 10/user/IP and 30/IP; proxy-hop-aware client IP from
  `proxyHops`/`trustedProxyCidrs`; logout deletes owner/local/media sessions
  rows and clears the cookie.
- Logout revokes rows server-side, so replaying an old cookie returns 401.

## Not done (current scope boundary)

- No routes yet for Arr integrations, discovery/requests, libraries,
  downloads, settings/connections, subtitles, jobs, or migrations.
- Live Python app untouched: no restart, no container swap, no data written.
- Rust server is not packaged into the Docker image yet.

## Next milestones

- M1 auth + session lifecycle: `/api/session`, login/logout, owner + reader
  accounts, first-run setup, `/api/config`, account settings, session rotation —
  reusing `password.rs` and `session.rs`, with cookie `Set-Cookie` on login.
- M2 settings/connections: instance settings store, connections CRUD with
  Fernet round-trip tests against Python-encrypted fixtures, service connection
  tests, notification test endpoints.
- M3 Arr replacement core: Radarr/Sonarr/Prowlarr clients, discovery/search,
  request submission, queue/history, wanted/missing, calendar.
- M4 libraries + reader: book/audiobook/comic catalogue, reader session,
  progress, offline downloads.
- M5 admin/ops: backups, recycle bin, diagnostics, scheduler/background jobs,
  webpush, migration of existing `gather.sqlite3`.
- M6 hardening + UI polish pass, browser tests, parallel run alongside Flask,
  then cutover with rollback path.

## Test gaps to close

- Fernet store fixtures encrypted by Python and decrypted in Rust (only key
  derivation is covered so far).
- Full HTTP behavior diff against the live Flask app route-by-route
  (`docs/routes.json`, 332 routes, 1487 Python test functions).
- Browser/e2e tests of the reused frontend against the Rust API.

## Progress 2026-12-20 (later)

- Verified Python Fernet connections.enc compatibility both directions:
  Rust loads a Python-encrypted store (unit test) and Python decrypts a
  Rust-encrypted store (`roundtrip_probe::rust_encrypted_roundtrip`, ignored
  diagnostic; temp fixture removed). `cargo test -p soh-core`: 41 passed.
- Added `soh-core/src/services.rs` — port of `Services.health` targets/probes
  (SABnzbd, qBittorrent, Prowlarr, library services) using ureq, with
  Python-matching row order and default messages.
- Added `GET /api/admin/connections` (admin-only, 20s cache in `AppState`)
  and aligned `POST /api/admin/connections/<key>` responses:
  `{ok, message:"Connection saved and verified.", items}`; error mapping
  ValueError→400 message, PermissionError→403 generic, ServiceError→422 message.
- `Error::Service` added (`service.failed` code); connections verify failures use it.
- `cargo check -p soh-core -p soh-server` clean except unused `api_not_found`.

Still unported: discovery/search/catalog, requests, acquisition engine
(`storiesonhand_core/acquisition.py` Jobs/assess), notifications/issues,
Arr migration, readers/audiobookshelf/comics, static UI rewiring, packaging.
Python remains the live deployment; Rust is not deployed or live-verified.

## Policy core batch — 2026-12-20 12:38 CST

Pure-logic parity modules ported into `soh-core` (each with unit tests):

- `quality_policy.rs` — profile validation/policy, `limits`, `better`,
  `can_improve`, `baseline`.
- `video_revisions.rs` — corrected-release (`PROPER`/`REPACK`) evidence.
- `languages.rs` — language normalisation, browser `Accept-Language`,
  release language evidence, `assess_language`, `verify_streams`.
- `indexer_flags.rs` — Prowlarr names → Radarr/Sonarr flag masks.
- `release_timing.rs` — delay validation, per-protocol age hold/evaluate,
  `acquisition_timing_wait` hold/wake.
- `release_management.rs` — fingerprints, blocks, history record/prune,
  `review_block`.
- `custom_formats.rs` — rule validation, quality resolution, custom format
  scoring/evaluation with backtrack limits and an 80 ms deadline.

Verified: `cargo test --workspace` → 64 core + 12 HTTP + 7 M1 + 5 M2 = 88
passing tests (1 ignored). No live service or data touched. Next ports:
`acquisition.rs` (`normalize`, `assess`, `Jobs`), `reading_identity.rs`,
`season_packs.py`/`request_options.py` helpers, then Prowlarr feed adapter
(`release_feed.py`).

## Acquisition core batch — 2026-12-20 13:03 CST

Ported into `soh-core` (unit-tested):

- `reading_identity.rs` — `person_matches`/`person_parts`, `author_in_release`
  (Chebyshev token-window candidates), EPUB/audiobook `assess_reading` with
  series, language, safety and score evidence. Fixed candidate window to match
  Python slice `tokens[i-length:i+1]`.
- `acquisition.rs` — `now`, `normalize` (NFKD ASCII casefold), `assess`:
  strict title/alias/year/edition/episode/series-number identity before
  preference; chapters protocol; custom-format profile path with `arrOrder`,
  size cap and 80 ms evaluation deadline; legacy movie/episode fallbacks;
  quality size `limits`; corrected-release evidence; release timing hold;
  language assessment; book/audiobook reading evidence. Early video identity
  rejection returns the narrow Python payload. Integral scores serialise as
  integers like Python `round()`.
- `acquisition_jobs.rs` — `Jobs` DB-backed methods: download preference,
  engine enabled, release feed flag, `reject` with failure recording,
  `record_release`/`releases` (fingerprint upsert), `choices` (eligible /
  selectable / protocol-first vs `arrOrder` ranking, failed/blocked flags,
  `decision` with basis), `summary` (pack-aware state/progress/message),
  `transfers` (episode/chapter/season-pack labels, percent clamp, fresh ETA),
  `detach`, `update_in_transaction` (grabbed/imported history hooks and
  transfer estimate). Notification hooks (`notifications.job_event`) and
  `enqueue` remain unported.

Verified: `cargo test --workspace` → 77 core + 12 HTTP + 7 M1 + 5 M2 = 101
passing (1 ignored). Python remains live; nothing deployed or restarted.

Next: `season_packs.py`/`request_options.py`/`request_policy.py` then
`Jobs.enqueue` + notification job events, Prowlarr/Newznab/Torznab feed
adapter (`release_feed.py`), discovery/search/catalog, requests, migration,
UI and live verification.


## *arr parity close-out — 2026-12-22 05:50 CST

- Release waiting periods are now enforced during assessment and can be
  overridden per video profile (`definition.releaseDelays`,
  `POST /api/admin/profiles/{id}/delays`, profile dialog form). Previously the
  global setting was saved but never consulted by `acquisition::assess`.
- Custom formats: user-created formats with CRUD (`/api/admin/custom-formats`),
  validated rule conditions, per-profile score assignment
  (`/api/admin/profiles/{id}/formats`), and scoring on both guide and native
  video profiles. Settings > Quality profiles gains the Custom formats panel
  and score editor.
- Downloader controls: categories and Usenet priority saved via
  `/api/admin/download-controls` and applied at submission for SABnzbd and
  qBittorrent; owned queue listing (`/api/admin/downloads/queue`) with
  pause/resume/remove (`/api/admin/downloads/queue/action`) restricted to jobs
  this app submitted. Connections page shows routing fields and the queue.
- Tests: full `cargo test --workspace` green (exit 0, 42 binaries), including
  new release-timing, custom-format store/evaluation, SAB queue fixture and
  HTTP round-trip tests.
- Still open: live subtitle provider verification (no OpenSubtitles/SubDL key
  configured), legacy bad Sweetpea import replacement, Prowlarr stays external.

## User-facing tags + parity matrix refresh — 2026-12-22 06:00 CST

- Tags: new `soh_core::user_tags` module (`user_tag`, `request_tag` tables,
  created on first use) with CRUD and per-request assignment. Routes:
  `GET /api/tags` (any signed-in account, with request counts),
  `GET/POST /api/admin/tags`, `PUT/DELETE /api/admin/tags/{id}`,
  `POST /api/requests/{id}/tags` (admin or request owner; `{"tags":[...]}`,
  unknown names are created, up to 10 per request, empty list clears).
  `GET /api/requests?tag=<name>` filters case-insensitively; request list and
  detail payloads now carry `tags`. UI: Settings → Tags panel (create, rename,
  optional colour, delete), Requests toolbar "Tag" filter, per-request
  More → Tags dialog, tag chips on request rows.
- Tests: `user_tags::tests::tag_crud_and_request_assignment` (core) and
  `requests_http::tags_crud_assignment_and_request_filter_round_trip` (HTTP).
- `docs/PARITY.md` rewritten as the real 2026-12-22 *arr parity matrix
  (Radarr / Sonarr / Seerr / Bazarr / downloaders / ops) with evidence and the
  remaining blocked items; Prowlarr recorded as external by decision.
- Still open: live subtitle provider verification (needs key), season-pack live
  proof, TVDB change feed, legacy bad Sweetpea import replacement.

## API keys + versioned `/api/v1` — 2026-12-22

- `soh_core::api_keys` (`api_key` table, created on first use): named keys with
  `admin` or `read` scope, SHA-256 hash at rest, token (`soh_…`) returned once,
  last-used timestamp, rotate (same record, new token, clears revocation),
  revoke (immediate).
- Routes: `GET/POST /api/admin/api-keys`, `POST /api/admin/api-keys/{id}/rotate`,
  `DELETE /api/admin/api-keys/{id}` (administrators only).
- Guard (`app.rs`): `X-Api-Key` header or `?apikey=` on any `/api/*` path turns a
  valid key into its owning administrator's identity; bad/revoked key → 401
  (never falls back to a cookie); read-scope key on a mutating method → 403;
  key writes skip Origin/CSRF but still require a JSON object body.
  `auth::load_user_inner` honours the guard-set `api_key_id`.
- Versioned routes (`/api/v1`): library, requests list/create/detail/cancel,
  wanted missing/cutoff/search, calendar, tags, queue + action, job actions,
  backups list/create. Each reuses the session handler.
- UI: Settings → API keys panel (create with scope, one-time token display,
  rotate, revoke). Docs: `docs/API.md`.
- Tests: `api_keys::tests::*` (2), `api_keys_http::api_key_lifecycle_and_v1_access`
  (1); full `cargo test --workspace` = 43 binaries, 526 passed, 0 failed.
- Gap plan: matrix rows 108 and 111 closed (full); rows 110/112 narrowed.

## OIDC sign-in + reverse-proxy delegation (item 11) — 2026-12-22

- `soh_core::oidc`: discovery, authorization-code + PKCE (`S256`) with
  one-time state and nonce, token exchange, and RS256/ES256 ID-token
  verification against provider JWKS (`ring`). Identifier tables
  `oidc_identity` / `proxy_identity` are created idempotently at startup and
  on first use; existing users and sessions are untouched.
- Account policy: existing accounts are linked by `(issuer, subject)` or by a
  single unambiguous username/email match; new accounts require `autoCreate`
  and are always ordinary members (never administrators). Optional
  `allowedEmails` / `allowedDomains` gate new links/provisioning.
- Routes: `GET /api/auth/oidc/start` (redirect with PKCE) and
  `GET /api/auth/oidc/callback` (state consumed once, ID token verified,
  normal local session minted). `GET /api/session` now reports
  `authMethods.singleSignOn` / `reverseProxy`.
- Reverse-proxy delegation: `proxyAuth` instance setting (`enabled`, `header`,
  `autoCreate`, `trustedProxies`). The header is ignored unless enabled and
  the immediate peer is in the explicit allowlist; unknown identities stay
  anonymous unless `autoCreate` is on. The per-request bypass is never stored
  in the cookie and CSRF still applies. Disabled by default.
- Instance settings validate both sections, redact/preserve the OIDC client
  secret, and keep them when an older client saves without them. UI: Instance
  settings SSO and reverse-proxy fieldsets; login page single sign-on button.
- Tests: `auth_oidc_proxy_http` (5) and `oidc::tests` (4). Full
  `cargo test --workspace` exit 0: 51 suites, 617 passed, 0 failed, 1 ignored
  (`m2_invitations` passed under full load; one earlier run flaked as known).
- Omitted: `client_secret_basic` / provider-specific token endpoint quirks,
  RP-initiated logout redirect, 2FA/passkeys.
