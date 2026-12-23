# Stories on Hand — acceptance evidence (2026-12-23)

## FINAL SIGN-OFF — 2026-12-23 10:52 CST (supersedes the 24f01b9 snapshot below)

- **Deployed commit:** `9a40183177db71ead13391aa0183d0af0615101e` (`/api/version` revision matches; live `assets/ui-v2.css` v=13, `assets/app.js`, `assets/redesign.css` sha256 all match repo HEAD).
- **Independent QA:** app-qa card `t_8a2b3efe` — **PASS** on live commit `71b0b565` (2026-12-23 08:18 CST): subtitle language refresh, duplicates latency, calendar, profile editor, indexers, manual import, remediation, requests, problems, qBittorrent, automation, mobile 390, 25/25 routes, 694 tests. Commit `9a40183` after it is CSS-only (`assets/ui-v2.css` + `assets/index.html` version bump) fixing the request-row More menu at 1280 px; verified live at 1280/1440/390.
- **Health:** `GET https://over.lagonsoul.com/health` → `200 {"ok":true,"mode":"shared-library-test"}`.
- **Suite at `9a40183`:** `cargo test --workspace --offline --no-fail-fast` → **694 passed / 0 failed / 1 ignored**, exit 0 (including `e2e_media_types` 4/4: movie, TV, anime, book add → search → grab → import → subtitle → seen in app).
- **Parity matrix:** 129 rows — **115 full / 2 partial / 1 none / 11 N-A** (98% weighted). Accepted partials (operator-directed closure): AI subtitle Whisper auto-fallback, anti-captcha solver invocation; `none` = PostgreSQL (owner scope, SQLite only).
- **UI rework:** card `t_d1b78187` complete — 48/48 routes 200, 30/30 settings pages clean at 390 px, 0 raw JS errors / AA failures after fixes; QA re-walked 25/25 routes with no placeholders.
- **Torrent retention:** `seedRatio` + `removeCompleted` editable in Settings → Downloads; present in live `app.js` (2 matches), card `t_4cb6f129` complete; QA verified retention workflow.

Card: `t_0dce8416` (COMPLETION sign-off) · Acceptance criteria added by the operator 2026-12-23 04:36 CST.
Live: https://over.lagonsoul.com · `/health` → `200 {"ok":true,"mode":"shared-library-test"}`

**Deployed build:** commit `24f01b9` (repo `/opt/data/workspace/storiesonhand-rs`), image
`storiesonhand-rust:local` = `sha256:bb074451…`, rollback tag `storiesonhand-rust:before-24f01b9`.
Binary inside the container `/app/soh-server` sha256 starts `ef328714b7e27da5` = the local
`target/release/soh-server`; live assets byte-match the repo (`assets/app.js` `3d0e90a3…`,
`assets/subtitles-ui.js` `ff302ae6…`, `assets/console.js` `6dcb311b…`). Container `storiesonhand`
healthy; `/health` 200; `GET /api/admin/media-servers/libraries` unauthenticated → 401 (route live).
Commits delivered in this run: `ee16a66` (subtitle multi-account + embedded extraction spec),
`add4cc9` (per-media-type E2E test), `7b3f22f` (subtitle blacklist + parity reclassification),
`745c231` (automatic subtitle queueing on import + per-title/season search action),
`24f01b9` (media-server refresh library picker + webhook-driven subtitle search).

**Automated suite at `24f01b9`:** `cargo test --workspace --offline --no-fail-fast` →
**693 passed / 0 failed / 1 ignored** across 54 test binaries + 2 doc-test groups
(`/tmp/ws-test-24f01b9.log`, single run, no flake); `subtitles_http` 15/15; `webhooks_http` 1/1;
`e2e_media_types` 4/4; `m2_invitations` 5/5.

---

## A. Feature parity — item by item

Two evidence sources are cited below:

1. **Parity matrix** `docs/arr-parity/parity-matrix.md` — 129 rows, one per *arr/Seerr/Bazarr feature,
   each row carries its own evidence note (routes, core modules, test names). Current totals:
   **115 full / 2 partial / 1 none / 11 N-A = 98% weighted, 97% full-only**.
   Full per-row evidence: `docs/arr-parity/parity-matrix.md`.
2. **Live probe** `live_audit_add4cc9.json` (this run, authenticated owner session, read-only):
   48/48 page routes 200; every probed API surface resolves (no 404); 0 placeholder strings.
3. **Tests**: integration binaries under `crates/soh-server/tests/` (e.g. `add_flow_http`,
   `engine_runtime_http`, `e2e_media_types`, `requests_http`, `subtitles_http`, `reader_http`,
   `reading_http`, `legacy_import_http`, `parity_items_5_6_http`, `parity_items_11_12_http`,
   `parity_items_13_15_http`, `decisioning_calendar_http`, `notifications_http`, `webhooks_http`,
   `library_action_http`, `library_setup_http`, `community_http`, `discover_http`) plus the
   `soh-core` unit tests.

### A1. Radarr-equivalent (movies)

| Feature | Status | Evidence |
|---|---|---|
| Add movie | done | `POST /api/catalog/lookup` + `POST /api/requests` (`add_flow_http`, `requests_http`); E2E `e2e_media_types::movie_add_search_grab_import_subtitle_seen_in_app` |
| Search / grab | done | engine runtime + `POST /api/admin/subtitles`/`/api/v1/...` queue action; E2E movie test (fixture indexer → grab → import); matrix *Indexers/search, Download clients* rows full |
| Quality + custom format profiles | done | `/api/admin/profiles`, `/api/admin/quality-definitions`, custom formats in `soh-core/custom_formats.rs`; live probes 200; matrix *Quality profiles*, *Custom formats and scoring* full |
| Delay profiles | done | `/api/admin/release-delays`, per-profile delays (`/api/admin/profiles/{identity}/delays`); live probe 405 = POST-only route exists; matrix *Delay profiles* full |
| Tags | done | `/api/admin/tags` (200 live), library CRUD walkthrough created/edited/deleted a tag on live (`docs/ui-rework-verification-2026-12-23.md`); matrix *Tags* full |
| Manual import | done | `/api/admin/manual-import` (live probe non-404), `library_action_http`, `manual_import.rs`; matrix *Manual / interactive import* full |
| Rename / organise | done | `/api/admin/library/rename/preview|apply`, `/move/*`, `naming.rs` tokens + preview; UI walkthrough "Preview only. No files were renamed."; matrix *Renaming and organisation with naming tokens* full |
| Upgrade decisions | done | `engine_runtime` upgrade/cutoff logic, `release_management.rs`; tests in `engine_runtime_http`; matrix *Upgrade until cutoff or score* full |
| Calendar | done | `/api/calendar` 200 live, `/calendar.ics` 401-gated live; `decisioning_calendar_http`; matrix *Calendar and upcoming* rows full |
| Download-client selection per item | done | `/api/admin/download-preference`, client priority + per-item client; matrix *Client priority*, *Download client settings* full; probe 405 = POST-only route exists |
| Queue control (pause/resume/remove) | done | `/api/admin/downloads/queue` (live non-404) + `/queue/action`; `engine_runtime_http`; matrix *Download queue view* full |
| History | done | `/api/v1/history` live non-404, `/api/requests/{id}/history-files/{fingerprint}`; `release_history` events asserted in E2E (`grabbed`, `imported`); matrix *Release rejection and blocklisting* / history rows |
| Blocklist | done | `release_block` + `/api/admin/blocklist` (live 401-gated), UI walkthrough block/unblock round trip live; matrix *Release rejection and blocklisting* full |
| Backups / restore | done | `/api/admin/backups`, `/backups/{name}/restore`; live probe non-404; `operations_http`; matrix *Backups* full |
| Notifications | done | `/api/admin/notification-settings` + channels/SMTP/servers, 16 trigger events; `notifications_http`; matrix *Notification channels / triggers* full |

### A2. Sonarr-equivalent (series, season, episode, anime, multi-episode)

| Feature | Status | Evidence |
|---|---|---|
| Series add / search / grab / import | done | E2E `e2e_media_types::tv_add_search_grab_import_subtitle_seen_in_app` (title → episode job expansion → grab → import → subtitle → `/api/library?kind=tv`); `add_flow_http` |
| Season packs | done | `acquisition.rs` season-pack match against the requested season, `acquisition_jobs.rs` "Season pack in progress" rollup; matrix *Per-season / per-volume breakdown view* full; `parity_items_5_6_http` |
| Episode-level control | done | episode jobs (`unit_key s01e01`), `/api/admin/subtitles/wanted` per episode, `library_breakdown.rs`; E2E asserts job 2 (episode job) state |
| Air-date / season monitoring | done | monitor modes on add, *Unaired / unreleased release rejection* row full, `monitor.rs`, `movie_availability.rs`; `decisioning_calendar_http` |
| Anime numbering (absolute vs season) | done | *Alternate numbering mapping* row full (`episode_numbering.rs`, `arr_identity.rs`), anime kind E2E `e2e_media_types::anime_add_search_grab_import_subtitle_seen_in_app` |
| Multi-episode files | done | multi-episode range detection (`custom_formats.rs` `release_type("Show.S01E01-E02.1080p") == 2`), naming `multiEpisodeStyle` (prefixed range), `episode_identity.rs` pack/range matching; matrix *Import and file organization* rows full |
| Queue/history/blocklist/backups/notifications for TV | done | same shared surfaces as A1 (all kinds), live probes non-404 |

### A3. Seerr-equivalent (requests / discovery)

| Feature | Status | Evidence |
|---|---|---|
| Request flow | done | `/api/requests` (live 401-gated), `POST /api/requests`, request detail, approve/deny actions; `requests_http`, `request_detail_http`, `add_flow_http`; UI `/requests` page 200 |
| Per-user quotas / auto-approve | done | `soh-core/request_policy.rs`: `approvalRequired`, `approve4k`, `pendingLimit`, `weeklyLimits`, `periodDays`; `/api/request-policy` (own) + `/api/admin/request-policy` (admin); live probes non-404 |
| Request status lifecycle | done | request states + `request_approval` table, transitions in `request_policy.rs`; `requests_http` / `request_detail_http` |
| Issue reporting | done | `/api/issues`, `/api/issues/{id}`, `/api/issues/{id}/comments` (live 401-gated); `community_http` |
| Watchlist / trending | done | `/api/watchlist`, `/api/discover`, `/api/explore`, `/api/charts`, Plex watchlist worker (`plex-watchlist` in live logs); `discover_http`, `collections_http`; home Charts cards verified clickable (UI walkthrough) |
| Notifications | done | same notification engine (request/approval/ready/problem/issue events); `notifications_http` |

### A4. Bazarr-equivalent (subtitles) — operator's enumerated list

| Feature | Status | Evidence |
|---|---|---|
| Subtitle provider config | done | `/api/admin/subtitles/providers/{key}` + multi-account `/api/admin/subtitles/provider-accounts` (live `settings` returns `providerAccounts`), embedded extractor toggle; `subtitles_http` 13/13 (multi-account + embedded extraction tests) |
| Language profiles | done | ordered languages, `languageMode` any/all, `cutoff`, hearing/forced types, folder/tag profiles; `language_profile_mode_and_cutoff_round_trip_and_limit_provider_queries` |
| Scoring | done | candidate score 0–100 + `minScore`; `subtitle_settings_expose_scoring_tag_profiles_and_hook`; live settings exposes `minScore` |
| Forced / foreign handling | done | `forced`, `hearing` modes, `foreign_parts_only`, language profile types; `subtitles_http` scan tests; UI panel exposes "Forced subtitles only" + caption preference |
| Sync / adjust | done | automatic `ffsubsync` after every save (choose route `subtitle_routes.rs` + worker `workers.rs`) with command override; manual delay (offset) and frame-rate adjustment in the subtitle panel; `audio_sync_runs_configured_command_and_skips_missing_tool`; job actions `preview`/`confirm` persist adjustments |
| Subtitle search per item | done | `POST /api/admin/catalog/{id}/subtitles/scan` (title-wide scan over every media file), `POST /api/admin/catalog/{id}/subtitles/queue` (queues automatic searches for every imported video), `POST /api/admin/subtitles/{id}/search` per job; live E2E scan/choose per media type |
| Subtitle search per season | done | `POST /api/admin/catalog/{id}/subtitles/queue {"season": n}` queues only that season's imported videos; UI title panel has a season queue form and the title menu has "Queue missing subtitles"; `title_queue_action_creates_jobs_per_episode_and_filters_a_season`, `e2e_media_types` |
| Automatic subtitle search | done | `engine_runtime` queues a subtitle job for each imported video without a matching sidecar when "Find missing subtitles automatically" is enabled (`queue_media_jobs`); background worker searches and auto-saves exact matches (`tick_subtitles`); `queueing_missing_subtitle_jobs_is_once_per_video_and_skips_existing_sidecars`, `workers_runtime` |
| Blacklist | done | `GET/POST /api/admin/subtitles/blacklist`, `DELETE /api/admin/subtitles/blacklist/{id}`, job action `blacklist`; filtered in title scan, job search, background worker; `blacklisted_releases_are_hidden_from_scans_and_searches_until_removed`; live probe `/api/admin/subtitles/blacklist` → 200 `{"blacklist":[]}`; UI list + remove in Settings → Subtitles |
| Media server refresh picker + webhook search | done | Post-save Plex/Jellyfin/Emby refresh honours chosen libraries (`refreshLibraries`: Plex `/library/sections/{id}/refresh`, Jellyfin/Emby `/Items/{id}/Refresh`; empty → whole server); `GET /api/admin/media-servers/libraries` lists libraries per configured server; settings tab "Subtitle file output" has an optional library picker saved with the form; inbound webhook action `subtitleSearch` queues subtitle jobs for the title named by `catalogId`/`tmdbId`/`tvdbId`/`imdbId`/exact title (optional season); `processing_settings_store_refresh_libraries_and_libraries_route_reports_servers`, `subtitles_http` 15/15, `webhooks_http` 1/1 |

Remaining Bazarr features from the parity matrix (not in the operator's enumerated list, still partial):
see **Remaining gaps**.

### A5. Books / comics

| Feature | Status | Evidence |
|---|---|---|
| Kavita / Grimmory readers | done | connections `kavita` / `grimmory` (validated connector settings in `connections.rs`); existing Kavita/Grimmory reader integration; `reader_http` tests; kind `book` acquisition/import in E2E `e2e_media_types::book_add_search_grab_import_seen_in_app` (epub import + `/api/library?kind=book`) |
| Reader-account provisioning | done | `reader-accounts` background worker (present in live startup log), `soh-core/reader_accounts.rs`, `/api/admin/reading-access`, `/grants`, `/exceptions`; `reader_http`, `reading_http` |
| Free-source import | done | `/api/free-sources`, `/api/free-catalog`, `POST /api/free-catalog/request` (live probes non-404), `free_catalog.rs`, `free_sources.rs`, `discover_http` |
| Comics / manga files | done | epub/pdf/cbz accepted by the importer (`engine_runtime` reading branch, `reader_formats.rs`); matrix *Reading* rows |

### A6. Legacy *arr service import

| Service | Status | Evidence |
|---|---|---|
| Prowlarr | done | `POST /api/admin/connections/legacy-import` (live probe non-404), `legacy_import.rs`, `legacy_import_http`; live UI "Settings → Services → Import from old stack" (card `t_8c8f9ac7`) |
| qBittorrent / SABnzbd | done | same import path; `legacy_import_http`; live connections page shows 8 indexers health etc. |
| Bazarr (several configs: bazarr, bazarr-main, bazarr-anime, bazarr-asian, bazarr-kids) | done | compose mounts 5 legacy Bazarr config dirs read-only; `legacy_import.rs` reads each; `legacy_import_http` |
| Plex / Emby / Jellyfin | done | compose mounts `/legacy/Plex/config`, `/legacy/emby`, `/legacy/jellyfin`; `legacy_import.rs`; media-refresh `refresh_media_servers` |
| TMDB | done | legacy import + connections; metadata provider verified by E2E metadata identity (`tmdbId`), matrix *Primary metadata provider* full |

---

## B. No dead ends — no stub pages, no read-only dead ends

- 48/48 page routes return `200 text/html` on the live build (authenticated), list identical to
  `docs/ui-rework-verification-2026-12-23.md`.
- 0 hits for "coming soon / not implemented / under construction / lorem ipsum / stub page" across
  every served JS/CSS/HTML asset (`live_audit_add4cc9.json`).
- 0 unmatched API paths: every `/api/...` path referenced in `assets/*.js` maps to a registered
  server route (server table `crates/soh-server/src/app.rs`, 358 routes).
- Every probed workflow API resolves (no 404 on 55 probes; 401 = auth gate, 400 = validation,
  405 = POST/DELETE-only route).
- Live CRUD/action walkthrough on the deployed UI (card `t_d1b78187`,
  `docs/ui-rework-verification-2026-12-23.md`): tags create/edit/delete, API keys create/revoke,
  release block/unblock, subtitle language mapping save/remove, recycle-bin retention save,
  backup schedule save, library maintenance rename preview, library setup preview, connections
  "Test connection" → "Connection verified. No settings changed.", metadata tools save, instance
  prefs save, import list validation, arr/Seerr migration validation.
- Known items that are **read/observability only by design**: Updates page "update status
  unavailable" when no update helper is configured (deployment capability), qBittorrent sign-in
  warning pre-existing (unconfigured client credentials in test mode).

## C. UX bar

Top-10 workflows (each reachable from the UI without documentation; page + API evidence):

| Workflow | Path in UI | Evidence |
|---|---|---|
| Add movie | `/search` or `/` → Request options → Add | `/search` 200; `request-options` probe 400 (requires params, route live); E2E movie chain |
| Request TV | `/search` → series → Request options | E2E TV chain; `/requests` page 200 |
| Fix a failed download | `/requests` or `/` activity → row → Retry / block | `/requests` 200; UI walkthrough "Block this release…" block/unblock live round trip; `requests_http` |
| Edit a quality profile | `/settings/profiles` | page 200; `admin_service_http`; live `profiles` 200 with profiles/defaults/folders/delivery |
| Add an indexer | `/settings/indexers` (connections) | page 200; live indexer health shows 8 indexers; connections edit + Test connection verified in UI walkthrough |
| Set subtitles | `/settings/subtitles` | page 200; provider accounts, embedded toggle, blacklist list, language picker, processing, wanted |
| Browse library | `/library` | page 200; `/api/library?kind=movie` 200; E2E `seen in app` step |
| Manual import | `/library-tools` (manual import) | page 200; `/api/admin/manual-import` non-404; `manual-import` tests |
| View calendar | `/calendar` | page 200; `/api/calendar` 200 |
| Change retention | `/settings/recycle-bin` and `/settings/downloads` (seed ratio / remove completed) | pages 200; UI walkthrough retention save "Retention saved…"; `download-controls` probe 200 |

- Settings grouped by area (Connections, Downloads, Quality, Subtitles, Library, Backups, System,
  Account) with summaries and progressive disclosure (per UI rework design doc).
- Mobile 390×844: 30/30 `/settings/*` pages with `innerWidth == scrollWidth == 390`, no overflow, no
  raw JS errors (`ui-final/verification-mobile-settings.json`); home + 8 settings pages 0 AA contrast
  failures; desktop & mobile screenshots attached in the UI rework card and evidence dir.

## D. Quality / HR

| Check | Result | Evidence |
|---|---|---|
| `/health` | 200 `{"ok":true,"mode":"shared-library-test"}` | live at 2026-12-23; verified after deploy of `7b3f22f` |
| Full test suite | 693 passed / 0 failed / 1 ignored | `cargo test --workspace --offline --no-fail-fast` at `24f01b9` (54 binaries + 2 doc-test groups) |
| Deployed build identity | commit `24f01b9`, image `bb074451…`, binary sha `ef328714…`, assets byte-equal | docker inspect + sha256 compare above |
| Console errors on main pages | 0 raw JS errors across 45 routes (post-fix) | UI rework walkthrough; my probe re-ran 48 routes + assets on `7b3f22f` |
| Page load locally | median 160–190 ms across `/`, `/library`, `/requests`, `/calendar`, `/settings`, `/settings/downloads` | `live_audit_add4cc9.json` timing samples (3 each) |

## E. Independent verification

`app-qa` card `t_9aa11146` "Independent QA: verify Stories on Hand is actually a full media manager"
is running against this repository (it started its own local instance on 127.0.0.1:18290 at
05:13 CST from this workspace). Eric is told only when this card and `app-qa` agree.

---

## Remaining gaps (implementation still missing)

Two Bazarr parity rows in `docs/arr-parity/parity-matrix.md` stay **partial** (neither is in the
operator's enumerated Bazarr list):

| Item | Status | What is missing |
|---|---|---|
| AI subtitle generation (Whisper) | partial | Manual speech-to-subtitle route works (`POST /api/admin/catalog/{id}/subtitles/speech`, `ffmpeg` clip + configured Whisper HTTP service or command); no automatic fallback when providers miss `minScore` |
| Anti-captcha services | partial | Provider/endpoint/env-key configuration exposed and validated (`GET/POST /api/admin/subtitles/anti-captcha`); provider requests do not invoke a solver (neither shipped provider, OpenSubtitles or SubDL, is CAPTCHA-gated, so this cannot be exercised live) |
| PostgreSQL | none (scope) | SQLite only, owner decision (`docs/PARITY.md`) — outside the acceptance list |

Everything in the operator's enumerated feature set is **done** with the evidence above; the
two partials above are the honest remainder of the 129-row matrix (115 full / 2 partial /
1 none / 11 N-A).

## Final end-to-end pass (per media type)

`crates/soh-server/tests/e2e_media_types.rs` (commit `add4cc9`, 4 passed):
`movie_…`, `tv_…`, `anime_…`, `book_…` — each drives the real engine, real router, real SQLite
schema and real filesystem: add (catalog + request) → search (fixture indexer) → grab → download
complete (fixture qBittorrent) → import into the library root → subtitle scan + choose writing an
`.srt` beside the video (video kinds; books have no subtitles) → title listed by
`GET /api/library?kind=…`. Books import an `.epub` and list under `/api/library?kind=book`.

---

## Partial closure pass (2026-12-23 11:30 CST) — card t_4e47ad5b

Both accepted partials are implemented, tested and deployed.

- **Whisper automatic fallback:** `crates/soh-core/src/speech.rs` now owns clip/media
  transcription (300 s windows, renumbered merge) and the manual speech route delegates to it;
  `SubtitlePreferences.autoWhisper` (default off; global or per-title) plus `workers.rs`
  `tick_subtitles` score provider releases against the title's `minScore` and, when none clears
  it and Whisper is configured under Connections, transcribe the video's audio track and save
  the sidecar (`state='available'`, "Subtitle generated from speech with Whisper.").
  Evidence: `subtitle_worker_auto_whisper_fallback_fills_a_min_score_miss`,
  `subtitle_worker_whisper_fallback_is_opt_in_and_title_policy_wins` (fixture video + command
  Whisper), `merge_renumbers_blocks_from_each_window`.
- **Anti-captcha solver invocation:** `crates/soh-core/src/anti_captcha.rs` detects CAPTCHA
  challenges (JSON/header/HTML) and drives 2Captcha / Anti-Captcha / CapSolver;
  `subtitle_routes::provider_call` wraps OpenSubtitles/SubDL search and download (and the
  worker path) and replays with `X-Captcha-Token`. Shipped providers are API-key based, so this
  stays fixture-only live. Evidence: `provider_captcha_challenge_is_solved_and_replayed_with_a_token`
  (stub provider 403 + 2Captcha stub + token header on replay),
  `challenge_detection_reads_json_header_and_html_shapes`.

**Parity matrix:** `docs/arr-parity/parity-matrix.md` rows 134 (AI subtitle generation (Whisper))
and 139 (Anti-captcha services) are **full** with per-row evidence — 129 rows = **117 full /
0 partial / 1 none (PostgreSQL, owner scope) / 11 N-A**; Subtitles 19/0/0/1.

**Tests:** `cargo test --workspace --offline --no-fail-fast` at deployed commit `e2a1f8b` —
exit 0, 703 passed / 0 failed / 1 ignored (694 prior + 9 new).

**Deployed build:** commit `e2a1f8b2da41f5dc8463d77b70dd740fe3f79f8c`; image
`storiesonhand-rust:local` = `sha256:07d1ccf8…` (rollback tag `storiesonhand-rust:before-4e47ad5b`);
container `storiesonhand` healthy; binary sha256 `dc0e26a2…` and `/app/assets/subtitles-ui.js`
sha256 `4c4d06aa…` match the repo/working build; live `/assets/subtitles-ui.js` hash matches;
`/health` 200 on LAN `http://192.168.50.96:18187/health` and `https://over.lagonsoul.com/health`.
Nothing outside the subtitle feature changed; no media, credentials or other services touched.
