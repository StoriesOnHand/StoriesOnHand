# *arr parity matrix — Stories on Hand

Snapshot: **2026-12-22** (CST), after the release-matching, upgrade-worker,
subtitle-provider-config, backup-restore, per-profile-delay, custom-format and
downloader-control passes, plus user-facing tags.

Scope (owner decision): **Radarr (movies), Sonarr (TV/anime), Seerr
(requests/discovery), Bazarr (subtitles)**, run from one Rust server
(`crates/soh-core` + `crates/soh-server`) with the existing SQLite data.
**Prowlarr stays external** — Stories on Hand integrates with it and does not
rebuild indexer management (native Prowlarr rebuild closed). Music (Lidarr) is
out of scope. Downloaders are integrations only: the app submits and observes,
it never downloads or seeds.

Legend: **I** implemented and covered by tests · **P** partial · **B** blocked
on an external key/credential · **N** not applicable by the scope decision.

## Radarr — movies

| Feature | State | Evidence |
|---|---|---|
| Library + availability | **I** | `library_routes`, `library_action_routes`, `inventory` worker; `library_http`, `library_action_http` |
| Requests + per-title watch/auto acquisition | **I** | request routes/service; `requests_http`, `storybuilder_regressions`; monitored titles follow the acquisition engine |
| Quality profiles | **I** | `profiles.rs`, `quality_policy.rs`; `/api/admin/profiles*`; `integration_http` |
| Custom formats + scoring | **I** | `custom_formats.rs` store CRUD (`/api/admin/custom-formats`), per-profile scores (`/api/admin/profiles/{id}/formats`), 10 condition types incl. SizeSpecification; `custom_formats::tests`, `acquisition::tests`, `integration_http` |
| Automatic + manual search | **I** | `/api/wanted/search`, `/api/admin/jobs/{id}/{op}`, `/api/requests/{id}/releases`; `engine_runtime_http`, `requests_http`; smart backoff/cool-down |
| Upgrade-until-score | **I** | scheduled worker: `scheduled_upgrade_finds_better_copy_replaces_owned_file_and_settles`, `scheduled_upgrade_respects_profile_cutoff` (`engine_runtime_http`); `quality_policy::better/can_improve`; `/api/wanted/cutoff` |
| Per-quality size caps | **I** | `quality_policy::validate/limits`; used in `acquisition.rs`; unit tests |
| Release waiting periods / delays | **I** | global (`/api/admin/release-delays`) + per-profile override (`POST /api/admin/profiles/{id}/delays`, `{clear:true}` reverts); consulted by `acquisition::assess`; `release_timing::tests`, `integration_http` |
| Rename / organise + templates | **I** | `naming.rs`, `/api/admin/naming`, `/preview`, `/api/admin/library/move`; naming tests |
| Import existing files | **I** | `/api/admin/manual-import`, bulk preview/execute/match; `manual_import.rs` |
| RSS / release feed | **I** | `release_feed.rs`, `/api/admin/release-feed`, release-feed worker |
| Release matching (title/year/edition/quality/language) | **I** | `arr_identity.rs`, `acquisition.rs`; `release_matching_regressions` (7 tests: anime absolute numbering, season packs, daily air-date, multi-episode ranges, apostrophes/numeric titles `Bob's Burgers` / `The 100` / `9-1-1`, wrong-episode rejection) |
| Release rejection reasons / blocklist / history | **I** | `acquisition::assess` reasons, release history/blocklist routes; tests + UI |
| Collections | **I** | `collections.rs`, `collection_routes`; `collections_http` |
| Calendar | **I** | `/api/calendar`, UI; `discover_http` |
| Notifications | **I** | `notifications.rs`, `notification_settings.rs`; `notifications_http` |
| Tags (user-facing labels) | **I** | `user_tags.rs` (tables `user_tag`, `request_tag`), `/api/tags`, `/api/admin/tags` CRUD, `POST /api/requests/{id}/tags`, `GET /api/requests?tag=` filter; Settings → Tags panel, request Tags dialog, chip display; `user_tags::tests`, `requests_http::tags_crud_assignment_and_request_filter_round_trip` |
| Indexer management | **N** | Prowlarr stays the external indexer service (scope decision) |
| Backups / restore | **I** | `backup::restore` (safety backup, archive validation, SQLite integrity/identity check, online Backup API replace, atomic `.enc` swap, restart-required); `POST /api/admin/backups/{name}/restore`; `admin_service_http` (9 tests) |

## Sonarr — TV & anime

| Feature | State | Evidence |
|---|---|---|
| Series + season/episode monitoring | **I** | episode expansion, `/api/catalog/{id}/seasons`, `/episodes/unmonitor`; `storybuilder_regressions`, `requests_http`; monitoring worker |
| Per-episode requests and jobs | **I** | `requests_http`, `engine_runtime_http` |
| Season packs | **P** | `season_packs.rs` assessment/summary; matching unit + regression tests; no live pack download/import proof in production yet |
| Anime absolute numbering | **I** | `episode_numbering.rs`, `series_identity.rs`; `release_matching_regressions` (with and without reviewed mapping) |
| Daily / air-date handling | **I** | `release_timing.rs`, daily naming templates; `release_matching_regressions` daily air-date case |
| Quality / language profiles | **I** | `profiles.rs`, `languages.rs`; tests |
| Custom formats + scoring | **I** | same store as movies (`application: sonarr`) |
| Rename / organise | **I** | `naming.rs` standard/daily/anime/special templates + preview |
| Upgrade-until-score | **I** | same scheduled upgrade worker (per-profile cutoff) |
| Import | **I** | same import pipeline |
| RSS / release feed | **I** | `release_feed` worker |
| Manual + automatic search | **I** | same engine routes |
| Calendar | **I** | `/api/calendar` + UI |
| Tags | **I** | same tag store and filter |
| Delays | **I** | global + per-profile waiting periods |
| TVDB metadata refresh | **P** | imported metadata + series refresh jobs exist; no dedicated TVDB change-feed poller |

## Seerr — requests & discovery

| Feature | State | Evidence |
|---|---|---|
| User requests | **I** | request routes/service; `requests_http`, `storybuilder_regressions` |
| Approval workflow | **I** | `request_policy.rs`; tests |
| Quotas / budgets / limits | **I** | `request_policy.rs` weekly/pending limits, `imported_video_policy.rs`; tests |
| Per-user permissions & content policy | **I** | roles/permissions/content policy/reading access; `account_http`, `auth_extra_http` |
| Discovery via TMDB | **I** | `discover.rs`, `discover_routes`, Explore; `discover_http` |
| Request notifications | **I** | notification channels + worker; tests |
| Availability status | **I** | unified `acquisition_jobs::summary`; `storybuilder_regressions` |
| Seerr migration importer | **I** | `seerr_migration.rs`, `/settings/migration`; migration tests |
| Tags | **I** | per-request tags + filter |

## Bazarr — subtitles

| Feature | State | Evidence |
|---|---|---|
| Language profiles / preferences | **I** | `subtitles.rs`, `/api/admin/subtitles/settings`, per-title preferences; `subtitles_http` |
| Provider configuration | **I** | encrypted `POST /api/admin/subtitles/providers/{key}` (OpenSubtitles, SubDL) in Subtitles settings; Connections cards remain exactly 6; `subtitle_provider_keys_stay_encrypted_and_off_the_connections_cards` |
| Manual subtitle search / download | **B** | scan/search/choose/preview/confirm/upload in `subtitle_routes.rs` + `subtitles.rs`, fixture-tested (`subtitles_http` 8 tests, including processing/output settings and wanted/upload); **live provider verification blocked — no OpenSubtitles/SubDL key configured in production** |
| Wanted / missing lists | **I** | `GET /api/admin/subtitles/wanted` plus subtitle jobs, worker and Subtitle activity list in `subtitles-ui.js` (status filter including `missing`, "Search again", release comparison, skip release); worker reports 0 due in production because no provider key is configured |
| Embedded vs external subtitles | **I** (fixture) | embedded ffprobe probe/extract/local routes; `audio_subtitle_web`, `catalog_actions_http` |
| File layout / encoding / cleanup | **I** | `SubtitleOutputSettings` + `/api/admin/subtitles/processing`: `.hi/.sdh/.cc` suffix, UTF-8/UTF-16/CP1252 normalization, chmod, HI/style/casing cleanup, applied on worker download, confirm and upload |
| Language mappings / profiles | **P** | `subtitle_language_mapping` + `/api/admin/subtitles/language-mappings`; ordered language lists and tag/folder/title profiles; aliases not yet applied to live provider search parsing |
| Subtitle upgrade searches | **I** | `subtitle_upgrade_run` + `queue_due_upgrades` days-back window once per day, worker alternate-candidate review without overwriting; core + `workers_runtime` tests |
| Whisper / AI generation | **P** | speech route supports configured HTTP service URL and validated executable `command`; no automatic fallback when providers miss `minScore` |
| Audio synchronisation | **P** | optional configured `ffsubsync`/ffmpeg hook after save skips when missing; manual offset/FPS/caption-layout adjust + tests; no LAPSE/automatic detection |
| Anti-captcha passthrough | **P** | validated provider/endpoint/env-key settings exposed sanitized via `/api/admin/subtitles/anti-captcha`; solvers are not invoked by provider requests yet |
| Media-server subtitle refresh | **P** | optional Plex/Jellyfin/Emby refresh after subtitle save; no per-subtitle library picker or webhook search |
| Auto-translate | **P** | `/api/admin/subtitles/translation` (LibreTranslate); live provider unverified |

## Downloaders (SABnzbd, qBittorrent)

| Feature | State | Evidence |
|---|---|---|
| Submit with routing controls | **I** | `/api/admin/download-controls` (SAB category, SAB priority −100/0/1/2, qB category) applied at submit; `engine_clients::control_tests` |
| Queue listing + pause/resume/remove | **I** | `/api/admin/downloads/queue`, `/api/admin/downloads/queue/action`, owned jobs only (`Stories on Hand-` prefix / `gather-<n>` tag); `engine_runtime_http::sab_queue_lists_owned_jobs_and_actions_reach_client` |
| Blackhole watch-folder client | **I** | `engine_clients.rs` writes safe magnet/NZB watch files, lists owned pending files, detects completed files in `save_path`, removes entries and rejects pause/resume; `connections.rs` validation/card; `blackhole_drops_watch_file_and_reports_completed_move` |
| Post-processing / import hooks | **I** | `engine_runtime` poll/import/publish, path validation; `engine_runtime_http` |
| Retry / failure surfacing | **I** | failed copy → retrying with backoff; blocked missing-client diagnostics; tests |
| Repair / unpack | **N** | delegated to the downloader (scope: integration only) |

## Ops, data, security

| Feature | State | Evidence |
|---|---|---|
| Guard / security headers / JSON 404 / health / static / SPA | **I** | `misc_http`, `smoke.sh` |
| Auth: owner, local accounts, invitations, media-server login, rate limits, CSRF, admin guards | **I** | `m1_auth`, `m2_invitations`, `auth_extra_http`, `account_http` |
| Encrypted stores (connections, notifications, webpush, instance, subtitle providers) | **I** | Python-compatible Fernet; round-trip tests |
| Backups / restore / recycle bin / diagnostics / activity / blocklist / import lists / bulk move / scanner | **I** | `backup::restore`, recycle bin routes + tests, diagnostics/admin tools suites |
| Scheduler | **I** | DB-leased workers: acquisition, notifications, release feed, subtitles, inventory, upgrades, backups, updates, reader accounts, list sync |
| Route parity vs Python reference (408 rules) | **I** | `parity_surface` — `missing=0`, allowlist 3 documented dynamic dispatches |
| Frontend | **I** | `assets/app.js` + `redesign.css`; Settings → Tags, Requests tag filter/dialog/chips |

## Remaining gaps / blocked

1. **Live subtitle provider verification (B)** — enter an OpenSubtitles or SubDL
   key in Settings → Subtitles, then run a live scan → search → preview →
   confirm against real providers.
2. **Season-pack live proof (P)** — assessment is tested; needs a real pack
   download → import in production to confirm.
3. **Subtitle auto-sync/translate live proof (P)** — manual offset/FPS/anchors
   and LibreTranslate routes are tested; provider-dependent paths unverified
   until a key exists.
4. **TVDB change feed (P)** — no dedicated poller; metadata refresh is on demand.
5. **Legacy bad *Sweetpea* import** — one wrong file remains from before the
   matching fix; removal/replacement awaits owner approval.
6. **Prowlarr** — external by decision; native indexer management is closed.

## Verification snapshot (2026-12-22)

- `cargo test --workspace`: green (see STATUS.md for the latest counts).
- Production: `https://over.lagonsoul.com` `/` 200, `/health` 200 `ok:true`,
  container `storiesonhand` healthy on the image built in this pass.
- `--verify-connections`: Prowlarr, SABnzbd, qBittorrent, Plex, Emby, Jellyfin
  configured and connected.
