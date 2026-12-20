# Parity matrix — definition of "100%"

Scope: the full media suite the owner runs, **minus music** (no Lidarr).
Downloaders are integrations only: Stories on Hand never downloads, seeds, or
manages torrent/usenet clients; it submits and observes.

Live inventory (2026-12-20, TrueNAS): Radarr + Sonarr + Seerr + Shelfmark
stopped (kept for rollback), Bazarr + Prowlarr + SABnzbd + qBittorrent still
running, readers Kavita + Grimmory + Audiobookshelf running, Plex/Jellyfin/Emby
running. Python app = 28.8k lines, 408 routes, 120 tables, 143 test files.

Legend: [x] verified in Rust now · [ ] not yet ported · (P) exists in Python and
must be carried over, not reinvented.

## Movies — Radarr-equivalent

- [ ] (P) Movie catalog, TMDB metadata, collection/editions, quality & custom
      profiles, TRaSH import
- [ ] (P) Folder/file naming tokens, previews, standard/daily/anime/specials
- [ ] (P) Indexer search via Prowlarr/Newznab/Torznab, release scoring,
      retention/upgrade rules, exact season/collection packs
- [ ] (P) Queue, import, hardlinks/rename, recycle bin, blocklist, history
- [ ] (P) Wanted/missing, calendar, upgrades (opt-in), per-minute quality defs
- [ ] (P) Plex watchlist sync, availability, admin delete with history/taste
      retention and reacquisition suppression

## TV — Sonarr-equivalent

- [ ] (P) Series/season/episode identity, specials, daily/anime numbering
- [ ] (P) Episode search, season packs, per-episode import and naming
- [ ] (P) Missing/wanted, calendar, monitoring, episode-level requests
- [ ] (P) Series refresh, TVDB metadata, finale/airing logic

## Subtitles — Bazarr-equivalent

- [ ] (P) Wanted subtitles, per-title and per-folder language policy, provider
      adapters, subtitle search/score/transfer
- [ ] (P) Embedded subtitle detection, OCR fallback (pgsub/pgs_ocr), preview,
      exclusions, sync/upgrade
- [ ] Retire `bazarr-main` after subtitle parity is verified on the real library

## Discovery & requests — Seerr-equivalent

- [ ] (P) Browse/search (TMDB/TVDB/books), trending, charts, discover
- [ ] (P) Request submission, approvals, quotas/budgets (7-day title budgets),
      request states, languages/editions/options, collections, TV scopes
- [ ] (P) Request policy, per-account privileges, content policies/age limits
- [ ] (P) Seerr migration importer, notifications per event
- [ ] (P) Free & legal catalog (Standard Ebooks / Gutenberg / Blender films)
      with rights confirmation and verified publisher imports

## Books & audiobooks — Readarr / book-app equivalent

- [ ] (P) Catalog, bibliographies, metadata providers, series/works,
      editions, shelves, collections, annotations
- [ ] (P) Acquisition via book indexers/reading sources, preferred formats
      (epub/cbz/pdf/m4b), import and delivery
- [ ] (P) Native reading: EPUB/PDF/CBZ readers, progress/positions, bundles,
      offline transfer, OPDS feed, audiobook player + offline audio
- [ ] (P) Readers as connections: Kavita, Grimmory, Audiobookshelf — inventory,
      account provisioning, grants, permission sync (least privilege)
- [ ] Native replacement for Suwayomi chapter acquisition if still required

## Indexers, metadata, integrations

- [ ] (P) Prowlarr sync + standalone Newznab/Torznab indexer config
- [ ] (P) TMDB/TVDB/Hardcover/OpenLibrary providers, metadata cache
- [ ] (P) Notifications: webhooks, Discord/email/webpush, events, test,
      per-user reads
- [ ] (P) Media servers: Plex/Jellyfin/Emby library scan triggers, watch
      history, inventory

## Downloaders — connection only (no replacement, no download code)

- [ ] (P) SABnzbd, qBittorrent — connection, queue status, add/pause/remove
- [ ] (P) NZBGet, Transmission, Deluge, rTorrent — connection adapters
- [ ] Explicitly out: any built-in torrent/usenet client, seeding, or direct
      downloading from Stories on Hand

## Ops, data, security

- [ ] (P) SQLite schema compatibility + forward-only migrations; existing
      `gather.sqlite3`, users, requests, prefs, sessions preserved
- [ ] (P) Owner + local accounts + invited members + media-server login
      (Plex PIN flow), rate limits, csrf rotation, admin/delegated privileges
- [ ] (P) Encrypted stores (connections, notifications, webpush, instance
      settings) readable from Python-encrypted data
- [ ] (P) Backups, restore, recycle bin, diagnostics, activity, blocklist,
      import lists, library tools, bulk move, scanner
- [ ] (P) Scheduler: missing-request RSS, upgrades, cleanup, backup jobs
- [ ] [x] Guard/security headers/JSON 404/health/static/SPA (M0, tested)
- [x] `soh-core`: config, DB pool, Fernet, session codec, password hashes (M0)

## Out of scope

- Music (Lidarr) — no music management, no music indexers.
- Any DRM circumvention, paid-source scraping, or automatic commercial
  downloads.
- Replacing Jellyfin/Plex/Emby streamers; they remain media servers.

## Milestones (each ends in a deployed-to-scratch, tested increment)

- M1 Auth & session lifecycle: `/api/session`, `/api/login` (owner), rate
  limits, `/api/logout`, `owner_session` table read/write, authenticated and
  admin guards, 401/403/429 messages byte-identical.
- M2 Local accounts, invitations, privileges, content policies, preferences.
- M3 Settings, instance settings, connections CRUD + Fernet round-trip against
  Python-encrypted fixtures; connection test endpoints.
- M4 Client adapters (Prowlarr/Newznab/Torznab, TMDB/TVDB, SABnzbd, qBittorrent,
  Bazarr providers) with recorded-HTTP tests.
- M5 Catalog + movies/TV discovery, metadata refresh, library inventory.
- M6 Requests & approvals/quota workflows; Seerr import.
- M7 Acquisition engine: search → decision → submit → observe → import →
  rename/hardlink → recycle bin → history; scheduler.
- M8 Subtitles: wanted, providers, transfer, embedded, OCR, policy.
- M9 Books/audiobooks native reading + OPDS + reader connections
  (Kavita/Grimmory/Audiobookshelf) + audiobook player/offline.
- M10 Notifications, backups, diagnostics, activity, migration tools.
- M11 Parity diff vs Python route-by-route, browser e2e, load/security review,
  staged cutover behind the existing container with rollback.
