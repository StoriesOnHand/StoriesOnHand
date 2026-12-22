# Stories on Hand — current feature surface (audit)

Snapshot: **2026-12-22 05:50 CST** · Repo audited: `/opt/data/workspace/storiesonhand-rs` at commit `f7846a7` (branch `master`).
Purpose: factual, evidence-backed inventory of what Stories on Hand does today, to be diffed against the *arr feature surface (`docs/arr-parity/arr-feature-surface.md`).

No application code, configuration or deployment state was changed in this audit.

## Verification log (what was actually run)

| Check | Command / probe | Result |
| --- | --- | --- |
| Test suite | `cargo test --workspace` (repo HEAD `f7846a7`, 05:50 CST) | **42 test binaries, 523 passed, 0 failed, 1 ignored, exit 0** |
| Live root | `GET https://over.lagonsoul.com/` | 200 |
| Live health | `GET https://over.lagonsoul.com/health` | 200 `{"ok":true,"mode":"shared-library-test"}` |
| Live anon session | `GET /api/session` | 200, anonymous shape (`user:null`, providers plex/emby/jellyfin, fresh csrf, `setupRequired:false`) |
| Live public assets | `GET /updates.json`, `/robots.txt` | 200 |
| Live auth guard | `GET /api/version`, `/api/library`, `/api/search`, `/api/calendar`, `/api/wanted/missing`, `/api/admin/connections` | all 401 `{"message":"Please sign in to Stories on Hand."}` |
| Route inventory | route literals in `crates/soh-server/src/app.rs` | 254 `/api/...` route strings; `docs/routes.json` holds the 408 Python reference rules |
| Source read | `crates/soh-core/src/*.rs` (86 modules, ~65k lines), `crates/soh-server/src/*.rs`, `assets/`, `docs/` | see rows below |
| Docker | `docker ps` from this worker shell | **unverified** — daemon not reachable from this shell; container health and deployed commit not checked |

**Legend — evidence tags**
- `[code]` read directly in the named source file.
- `[test]` an integration/unit test with that name exists and **all 523 tests passed** in the 05:50 run (test files live in `crates/soh-server/tests/` or module `#[cfg(test)]` blocks).
- `[live]` anonymous HTTP probe against the deployed instance at 05:47 CST.
- `[live-auth]` behaviour against the **signed-in** production instance — **unverified in this audit** (no credentials used; read-only policy). Code/test coverage is cited instead.
- *unverified* in a row means the cited layer is the only evidence; the live production path was not exercised here.

**Status values**: `implemented` · `partial` · `missing` · `not-applicable`.

## Domain model (so the comparison is like-for-like)

- **A "story" is a `catalog` row.** `catalog(id, provider, provider_id, kind, title, metadata JSON)` — one row per title/edition. `crates/soh-core/src/catalog.rs` defines 9 kinds in `ALL_KINDS`:
  - video: `movie`, `tv`, `anime`
  - reading: `book`, `audiobook`, `comic`, `manga`, `manhwa`, `webtoon`
- **Providers**: `tmdb` (movie/tv/anime), `openlibrary` (book/audiobook/comic), `hardcover` (collections/lists/import lists), `anilist` + `suwayomi` (manga/manhwa/webtoon), `native-reading` (mangadex/webtoon/toonily chapter sources), plus the free/legal catalogs (Standard Ebooks, Blender, archive.org, Gutendex). Evidence: `catalog.rs`, `library.rs`, `free_catalog.rs`, `native_reading.rs`, `import_lists.rs`.
- **Request** = a user's ask for a catalog title (`library.rs::request`), owned by a user, subject to `request_policy` (approval, weekly/pending quotas). TV/anime requests expand into per-episode **units**; season/range scope in `seasons.rs`; chapters for reading sources.
- **Acquisition job** (`acquisition_job`) = one unit's download/import lifecycle; candidates in `acquisition_release`; history/blocklist in `release_history` / `release_block`. Per-unit controls in `acquisition_jobs.rs`, `engine.rs`.
- **"Library" (Radarr root folder analogue)** = `library_folder` rows (mounted paths + kind) plus the `inventory` of files found per title. Multi-folder, per-client path mappings (`paths.rs`, `library_setup.rs`, `bulk_library.rs`).
- **Series / collections**: TV series are a `tv`/`anime` catalog row with seasons/episodes from TMDB; book series/author collections are `collection_request` groups (`collections.rs`, Hardcover-backed); user-curated lists are **reading shelves** (`reading_shelves.rs`).
- **Users**: one owner/administrator, local reader accounts and invitations (`local_accounts.rs`), media-server identities from Plex/Emby/Jellyfin (`auth_extra_routes.rs`), and optionally linked external reader accounts (Kavita, Grimmory, Audiobookshelf — `reader_accounts.rs`).
- **Downloads** are submitted to external clients (SABnzbd, qBittorrent) and indexed via external Prowlarr — Stories on Hand is the orchestrator, not a downloader/indexer (scope decision recorded in `docs/PARITY.md`).

## Capability matrix

| category | capability | status | evidence (path/route/probe) | notes |
| --- | --- | --- | --- | --- |
| library/collection | Unified library list with availability + filters | implemented | `crates/soh-core/src/library.rs`; `GET /api/library`; `[test] library_lists_owned_titles_with_availability_and_filters` | `[live]` 401 without session; `[live-auth]` unverified |
| library/collection | Nine media kinds (movie, tv, anime, book, audiobook, comic, manga, manhwa, webtoon) | implemented | `catalog.rs` `ALL_KINDS`/`VIDEO_KINDS`/`READING_KINDS` | kinds drive content policy, visible media types, discovery |
| library/collection | Root/library folders + guided setup (discover existing / create new, preview→apply) | implemented | `library_setup.rs`; `/api/admin/library/setup`, `/setup/preview`, `/setup/apply`; `[test] setup_apply_creates_selected_folder_and_move_execute_is_journaled` | |
| library/collection | Folder inventory / filesystem scan + refresh | implemented | `inventory.rs`, `library.rs`; `/api/admin/library/inventory`, `/inventory/refresh`; `[test] inventory_and_recycle_routes_match_admin_shapes` | read-only scan of mounted folders |
| library/collection | Per-client path mappings / library mappings | implemented | `/api/admin/library/mappings`; `paths.rs`, `bulk_library.rs` | maps app paths to Plex/Emby/Jellyfin paths |
| library/collection | Duplicate detection | implemented | `/api/admin/library/duplicates`; `[code]` route in `app.rs` | known slow on large libraries (walks filesystem, noted in `Stories-on-Hand-current.md`); `[live-auth]` unverified |
| library/collection | Storage summary | implemented | `/api/admin/library/storage`; `inventory.rs::summary` | |
| library/collection | Recycle bin (policy, plan, recycle, list, restore, purge) | implemented | `recycle_bin.rs`; `/api/admin/library/recycle-bin*`; `[test] removal_preview_and_apply_recycle_verified_file` | fingerprints verified before move/delete |
| library/collection | Whole-title removal preserving history/taste + reacquisition suppression with explicit resume | implemented | `/api/admin/catalog/{id}/removal-preview`, `/remove-library`, `/resume-acquisition`; `video_library_actions.rs`, `library_ops_web.rs`; `[test] removal_preview_and_apply_recycle_verified_file` | |
| library/collection | Bulk library move (preview, journaled execute, per-file journal) | implemented | `bulk_library.rs`, `bulk_files.rs`; `/api/admin/library/move/preview`, `/move/execute`, `/move/{identity}`; `[test] setup_apply_creates_selected_folder_and_move_execute_is_journaled` | |
| library/collection | Reading-folder access grants / per-title exceptions | implemented | `reading_access.rs`; `/api/admin/reading-access`, `/grants`, `/exceptions`; `[test] settings_webpush_and_reading_access_routes_are_wired` | per-user library visibility |
| library/collection | Collections / collection requests (series, author, TMDB collections) | implemented | `collections.rs`; `/api/catalog/{id}/collections`, `/collections/preview`, `/collections/request`, `/api/collection-requests/{id}`; `[test] collection_browse_and_request_validation_match_python_shapes` | Hardcover-backed for books; TMDB for video |
| library/collection | Reading shelves (user lists, CBL import/export, source matching) | implemented | `reading_shelves.rs`; `/api/reading-shelves`, `/{id}/cbl`, `/{id}/export`, `/{id}/import`, `/{id}/source-matches` | |
| library/collection | Existing-file manual import (browse, match, preview→copy) | implemented | `manual_import.rs`; `/api/admin/manual-import`; `[test] manual_import_post_validates_and_copies_to_named_library_path`, `manual_import_browse_is_read_only` | |
| library/collection | Bulk import of existing files (preview, per-item match/choices, execute) | implemented | `bulk_library.rs`, `bulk_files.rs`; `/api/admin/library/bulk-import/preview`, `/execute`, `/{batch}/{ordinal}/match`, `/choices`; `[test] bulk_import_preview_persists_read_only_batch` | |
| acquisition/import | Request intake (movie, per-episode TV/anime, season/range, chapter scope) | implemented | `library.rs`, `seasons.rs`, `request_options.rs`; `/api/requests`, `/{id}/options`, `/{id}/start`; `[test] advanced_request_accepts_seasons_episodes_and_chapter_ranges` | |
| acquisition/import | Approval workflow, weekly/pending quotas, budgets, per-user policy | implemented | `request_policy.rs`, `imported_video_policy.rs`; `/api/admin/request-policy`, `/api/admin/requests/{id}/decision`; `[code]` `decide`, `reserve`, `usage` | |
| acquisition/import | Automatic acquisition engine (search → assess → grab → poll → import) | implemented | `engine.rs`, `engine_runtime.rs`, `acquisition.rs`, `acquisition_jobs.rs`, `engine_clients.rs`; `[test] search_submit_poll_and_completed_import_are_end_to_end` | runs as leased worker `acquisition` (`workers.rs`) |
| acquisition/import | Manual/interactive release search and selection | implemented | `/api/wanted/search`, `/api/requests/{id}/releases`, `/api/admin/jobs/{id}/{operation}`; `[test] job_search_lists_local_releases_and_recovery_requeues_job` | Prowlarr live search per commit `45c89c6` |
| acquisition/import | Release matching (title/alias/year/edition/episode/series number/language) | implemented | `arr_identity.rs`, `acquisition.rs`, `reading_identity.rs`, `episode_identity.rs`, `episode_numbering.rs`; `[test] release_matching_regressions` suite | anime absolute numbering, daily air-date, multi-episode, season packs, apostrophe/numeric titles |
| acquisition/import | Release feed / RSS monitoring (optional, off by default) | implemented | `release_feed.rs`; `/api/admin/release-feed`; worker `release-feed`; `[code]` Prowlarr RSS discovery | inbound releases from Prowlarr indexers; starts disabled by setting |
| acquisition/import | Indexer access | implemented (via external Prowlarr only) | `release_feed.rs` (Prowlarr API/RSS), `connections.rs` `prowlarr` item | no native Newznab/Torznab client; no direct indexer management |
| acquisition/import | Native indexer management (Prowlarr replacement) | not-applicable | owner scope decision in `docs/PARITY.md` ("Prowlarr stays external") | |
| acquisition/import | Download clients: SABnzbd + qBittorrent (submit, poll, import) | implemented | `engine_clients.rs`, `engine_runtime.rs`; `[test] sab_queue_lists_owned_jobs_and_actions_reach_client` | |
| acquisition/import | Download routing controls (SAB category/priority, qB category) | implemented | `/api/admin/download-controls`; `[test]` `engine_clients::control_tests`; UI in Connections page | |
| acquisition/import | Downloader queue listing + pause/resume/remove (owned jobs only) | implemented | `/api/admin/downloads/queue`, `/queue/action`; `[test] sab_queue_lists_owned_jobs_and_actions_reach_client` | ownership filter: `Stories on Hand-` prefix / `gather-<n>` tag |
| acquisition/import | Other download clients (NZBGet, Transmission, Deluge, rTorrent) | missing | `grep` across `crates/` finds only `sabnzbd` and `qbittorrent` clients in `engine_clients.rs` | |
| acquisition/import | Downloader internals (repair, unpack, seeding) | not-applicable | `docs/PARITY.md` — integration only | delegated to SAB/qB |
| acquisition/import | Import pipeline into library (path validation, publish, history hook) | implemented | `engine_runtime.rs`, `history.rs`; `[test] search_submit_poll_and_completed_import_are_end_to_end` | |
| acquisition/import | Upgrade-until-score (scheduled worker, per-profile cutoff) | implemented | `[test] scheduled_upgrade_finds_better_copy_replaces_owned_file_and_settles`, `scheduled_upgrade_respects_profile_cutoff`; `operations.rs::cutoff` | |
| acquisition/import | Wanted / missing / cutoff lists | implemented | `operations.rs`; `/api/wanted/missing`, `/api/wanted/cutoff`, `/api/wanted/search`; `[test] wanted_routes_list_and_queue_missing_jobs` | `[live]` 401 anon |
| acquisition/import | Job controls (retry, cancel, remove, requeue, search-missing/upgrades) | implemented | `engine.rs` (`retry`, `cancel`, `remove`), `operations.rs`; `/api/admin/jobs/{id}/{op}`; `[test] wanted_routes_list_and_queue_missing_jobs` | |
| acquisition/import | Per-episode TV/anime jobs and summaries | implemented | `[test] tv_title_job_expands_into_episode_jobs_and_summarizes` (in `requests_http`/`engine_runtime_http`) | |
| acquisition/import | Season packs (assessment + summary) | partial | `season_packs.rs`; `[test] request_summary_reports_season_pack_progress_without_inflating_unit_counts` | **no live pack download→import proof in production** (recorded gap in `docs/PARITY.md`) |
| acquisition/import | Blocklist + release history | implemented | `release_management.rs`; `/api/admin/releases`, `/releases/block`, `/blocklist`; `[test] watchlist_and_blocklist_routes_match_python_shapes` | |
| acquisition/import | Free/legal direct imports (Standard Ebooks EPUB, Blender open-film MP4, archive.org) | implemented | `free_catalog.rs`, `free_sources.rs`; `/api/free-catalog`, `/free-catalog/request`; `[code]` bounded download + sha1/expected-size checks | Rights/licence attribution shown; no DRM/borrow/subscription sources |
| acquisition/import | Native chapter-source acquisition (MangaDex, WEBTOON, Toonily) | implemented (operator-enabled) | `native_reading.rs`; `/api/reading-source/resolve`, `/api/admin/native-reading*`, `/api/reading-shelves/{id}/source-matches`; `[test] native_reading_settings_round_trip` | bounded JPEG chapter archives, rate limits, no-overwrite; `[live]` provider fetch **unverified** in this audit |
| acquisition/import | Existing-library adoption + organise (preview/apply) | implemented | `/api/admin/catalog/{id}/adoption-preview`, `/adoption-apply`, `/organize-preview`, `/organize-apply`; `[test] organize_preview_and_apply_rename_without_overwrite` | |
| acquisition/import | Radarr/Sonarr migration (read-only comparison + transactional settings transfer) | implemented | `arr_migration.rs`; `/api/admin/migration/arr`, `/preview`, `/{plan}/{action}` | fixture-tested; no live Arr instance probed |
| acquisition/import | Seerr migration (list import + history plan) | implemented | `seerr_migration.rs`, `migration.rs`; `/api/admin/migration/seerr*`; `[test] seerr_preview_validates_connection_fields_before_network` | |
| acquisition/import | TRaSH guide import (revision-pinned profile activation) | implemented | `trash_import.rs`; `/api/admin/guides`, `/guides/preview`; `[test] guide_catalog_and_preview_are_wired` | unsupported/unreviewed profiles blocked |
| acquisition/import | Mihon/Suwayomi `.tachibk` backup import | implemented (client-side only) | `assets/mihon-import.js` (loaded by `assets/index.html`); `[code]` parses protobuf-style backup in browser | no server route found for this; server-side import **unverified** |
| acquisition/import | Outbound catalogue/news sync for reading shelves | implemented | `import_lists.rs`; worker `list-sync`; `[test] list_sync_is_queued_with_python_response_shape` | TMDB / IMDb / Hardcover lists |
| metadata | TMDB metadata (search, detail, seasons/episodes, credits, images) | implemented | `catalog.rs` (`tmdb_base`), `discover.rs`, `seasons.rs`; `[test] catalog_provider_route_returns_fixture_metadata_without_network` | needs TMDB key (stored encrypted) |
| metadata | Open Library metadata search/editions (books, audiobooks) | implemented | `catalog.rs` (`OPENLIBRARY_FIELDS`, `openlibrary_base`) | |
| metadata | Hardcover metadata + lists (GraphQL) | implemented | `collections.rs`, `import_lists.rs`; encrypted `hardcover` connection | key required |
| metadata | AniList / Suwayomi manga metadata | implemented | `library.rs` provider queries (`anilist`, `suwayomi`) | |
| metadata | Native reading metadata (MangaDex API, WEBTOON/Toonily HTML extraction) | implemented | `native_reading.rs::extract_series`, `extract_chapter_list`, `extract_image_urls` | |
| metadata | Free/legal catalog metadata (Standard Ebooks, Gutendex, archive.org, Blender) | implemented | `free_catalog.rs`, `free_sources.rs`; `/api/free-sources` | `[live]` `/api/free-sources` 401 anon |
| metadata | TVDB metadata provider / change feed | missing | no TVDB client/base URL in `crates/soh-core/src`; `tvdb` appears only as a naming token, migration identity and metadata-field parser (`naming.rs`, `bulk_files.rs`) | series metadata comes from TMDB; recorded as `P` in `docs/PARITY.md` |
| metadata | ComicVine metadata provider | missing | no `comicvine` reference in `crates/` | western comics come from Open Library filtering (`is_western_comic`) |
| metadata | Audiobook-specific metadata provider (e.g. Audible) | missing | no provider client in `crates/soh-core/src` | Audiobookshelf integration is connector-side (`audiobookshelf.rs`) |
| metadata | People / filmographies | implemented | `/api/people/{identity}`, `/api/catalog/person/{identity}/credits`; `discover.rs` | |
| metadata | Cover/artwork serving + local image cache | implemented | `/api/catalog/{id}/cover`, `/api/catalog/{id}/book/{edition}/image/{asset}`; `media_routes.rs` | |
| metadata | On-demand metadata refresh | partial | catalog/detail routes fetch live provider data (`catalog.rs`); `[code]` no scheduled metadata-change poller found | `docs/PARITY.md` records TVDB change feed as `P` |
| metadata | Manual metadata editing (title/description/year edit in UI) | missing | no catalog metadata-edit route in `app.rs` route table; only `/api/admin/audiobookshelf/books/{identity}/metadata` (external reader metadata) | |
| quality/format | Video quality profiles (CRUD, cutoff, ordering) | implemented | `profiles.rs`; `/api/admin/profiles*`, `/profiles/defaults`, `/profiles/import`; `[test] integration_http` profile coverage | |
| quality/format | Reading profiles (format/preference per kind) | implemented | `/api/admin/profiles/reading`; `profiles.rs` `ReadingProfiles` | |
| quality/format | Custom formats: CRUD + rule validation + scoring + per-profile score assignment | implemented | `custom_formats.rs`; `/api/admin/custom-formats`, `/profiles/{id}/formats`; `[test] custom_formats_crud_and_profile_score_assignment` | includes `SizeSpecification` condition (rule count >5 occurrences) |
| quality/format | Per-quality size limits | implemented | `quality_policy.rs::validate/limits`; consumed by `acquisition.rs`; module unit tests | |
| quality/format | Editable global quality/size definitions (per-minute size table UI/API) | partial | size limits exist per profile (`quality_policy.rs`, `profile_sizes.rs` display estimates); no `/api/admin/quality-definitions` route in route table | recorded open item in older notes ("per-minute quality definitions") |
| quality/format | Language profiles + release language assessment | implemented | `languages.rs`; `assess_language`, `verify_streams`; consumed by `acquisition.rs` | |
| quality/format | Release waiting periods / delays (global + per-profile override) | implemented | `release_timing.rs`; `/api/admin/release-delays`, `POST /api/admin/profiles/{id}/delays`; `[code]` consulted in `acquisition::assess` | `[live-auth]` unverified |
| quality/format | Proper/repack & edition evidence (movie cuts) | implemented | `video_revisions.rs`, `video_editions.rs`, `video_editions.rs` tests | unlabelled copy is not treated as theatrical proof |
| quality/format | Imported-user / imported-video policy (Seerr-style permissions & quotas) | implemented | `imported_video_policy.rs`; module tests | |
| quality/format | Profile size estimation (display-only) | implemented | `profile_sizes.rs::size_estimate` — explicitly "never an acquisition limit" | |
| subtitles | Subtitle language profiles / per-title preferences / folder languages | implemented | `subtitles.rs`; `/api/admin/subtitles/settings`, `/api/admin/subtitles/folders/{id}`; `[test] subtitles_http` suite | |
| subtitles | Provider configuration (OpenSubtitles, SubDL) stored encrypted, off connections cards | implemented | `subtitles.rs` settings; `/api/admin/subtitles/providers/{key}`; `[test] subtitle_provider_keys_save_without_a_connections_card_or_echo` | keys configured in production: **unverified** |
| subtitles | Manual subtitle search → choose → download → verify sidecar | partial | `subtitle_routes.rs`, `subtitles.rs`; `[test] scan_and_title_search_return_real_opensubtitles_and_subdl_candidates`, `subtitle_tick_downloads_verified_sidecar` | fixture-tested; **no live provider key configured** (recorded `B` gap) |
| subtitles | Wanted/missing subtitle jobs + worker | implemented | `/api/admin/subtitles/{id}/{action}`, `/api/admin/subtitles/*`; worker `subtitles` (`workers.rs`); `[test]` in `subtitles_http` | worker reports 0 due without provider key |
| subtitles | Embedded track probe/extract + local sidecar discovery | implemented | `audio_subtitle_web.rs`, `subtitles.rs`; `/api/admin/catalog/{id}/subtitles/embedded`, `/subtitles/local`; `[test] embedded_subtitle_track_is_extracted_to_verified_sidecar`, `local_subtitles_are_discovered_for_verified_media` | |
| subtitles | Timing/offset/FPS adjust (manual, preview+confirm) | partial | `[test] local_subtitle_timing_preview_and_confirmation_match_python_contract`; `assets/subtitles-ui.js` | no automatic audio/video sync detection |
| subtitles | Subtitle translation (LibreTranslate) | partial | `/api/admin/subtitles/translation`; `[test] subtitle_translation_languages_fetches_and_proves_connection`, `subtitle_translation_posts_shaped_request_and_returns_cues` | external service live status **unverified** |
| subtitles | Speech-to-text subtitles (local tool) | partial | `/api/admin/catalog/{id}/subtitles/speech`; `[test] speech_subtitles_name_missing_local_tool` | depends on local Whisper/tool availability; unverified live |
| organization/renaming | Naming templates + tokens + preview (movies, series, season/specials, episode standard/daily/anime, multi-episode style) | implemented | `naming.rs::defaults/validate/render/preview`; `/api/admin/naming`, `/preview`; UI `assets/app.js` (`#naming-form`) | preview create/edit shows fictional examples only |
| organization/renaming | Organise/rename existing files (preview → apply, no overwrite) | implemented | `/api/admin/catalog/{id}/organize-preview`, `/organize-apply`; `[test] organize_preview_and_apply_rename_without_overwrite` | |
| organization/renaming | Journaled file moves with fingerprint verification and rollback journal | implemented | `bulk_library.rs`, `bulk_files.rs`, `recycle_bin.rs`; `[test] setup_apply_creates_selected_folder_and_move_execute_is_journaled` | |
| organization/renaming | New imports follow naming settings (`renameMovies`, `renameEpisodes`, `renameBooks` flags) | implemented | `naming.rs`; `engine_runtime.rs` import path; UI toggle labels in `assets/app.js` | book rename applies to new book imports |
| organization/renaming | Subtitle sidecar naming / target filename | implemented | `subtitles.rs::target_filename`, `parse_sidecar_name`, `sidecar_matches` | |
| organization/renaming | Import-into-category folders (`createMissingFolders`) | implemented | `naming.rs` defaults + `library.rs`/`library_setup.rs` folder creation | |
| notifications | Private in-app inbox + read state | implemented | `notifications.rs`; `/api/notifications`, `/api/notifications/read`; `[test] notification_list_matches_python_shape`, `notification_read_marks_one_event` | |
| notifications | External channels: email(SMTP), Discord, Slack, Telegram, Pushover, Pushbullet, ntfy, Gotify, webhook | implemented | `notification_settings.rs` kind table (9 kinds); `/api/admin/notification-settings*`; `[code]` channel validation | `webhook` kind admin-only |
| notifications | Separate admin destinations vs member channels | implemented | `admin_service_routes.rs` `admin_channel_action` / `user_channel_action`; `/api/admin/notification-settings/servers*` | |
| notifications | Per-channel event subscription (`ready`/`failed`/`request`/`test`) | implemented | `notification_settings.rs` events validation; `notifications.rs` emit hooks | |
| notifications | Web Push (VAPID) subscriptions + test | implemented | `webpush.rs`, `admin_service_routes.rs`; `/api/webpush*`, `/api/webpush/test`; `[test] settings_webpush_and_reading_access_routes_are_wired` | browser-push UI in `assets/browser-push-ui.js` |
| notifications | Notification dispatch worker | implemented | `workers.rs::tick_notifications`; worker `notifications` | `[live-auth]` delivery unverified |
| notifications | Notification channel test send | implemented | `/api/webpush/test`; `/api/admin/notification-settings/channels/{id}/test` route in `app.rs` | delivery to external services **unverified** |
| search/discovery | Unified search (`/api/search`) across TMDB + Open Library with kind filter | implemented | `catalog_routes.rs::search`; `catalog.rs::search`; `[code]` interleaves by kind | `[live]` 401 anon |
| search/discovery | Discover / Explore / recommendations / charts / regions | implemented | `discover.rs`; `/api/discover`, `/api/explore`, `/api/explore/options`, `/api/charts`, `/api/charts/regions`; `[test] explore_options_returns_genres_and_providers_and_rejects_bad_region`, `illustrated_reading_discover_and_search_load_local_catalog` | personal Explore settings stored |
| search/discovery | Calendar (requested titles in date range) | partial | `/api/calendar`; `[test] calendar_returns_requested_titles_in_range` | request-range listing only; no full air-date schedule feed |
| search/discovery | Free/legal catalog browse + request | implemented | `free_catalog.rs`, `free_sources.rs`; `/api/free-catalog`, `/free-catalog/request` | |
| search/discovery | Import lists (TMDB, IMDb, Hardcover) + scheduled sync | implemented | `import_lists.rs`; `/api/admin/lists*`, `/lists/{id}/sync`; worker `list-sync`; `[test] scheduled_list_sync_uses_shared_sync_and_creates_request` | |
| search/discovery | Plex watchlist opt-in sync | implemented | worker `plex-watchlist` (`workers.rs::tick_plex_watchlist`); `/api/plex-watchlist`, `/api/watchlist`; `[test] plex_watchlist_tick_creates_policy_checked_request`, `plex_watchlist_post_validates_mode_and_saves_off` | Plex only — no Trakt/AniList watchlist sync found |
| search/discovery | OPDS catalog feed + reader device credentials (basic auth) | implemented | `media_routes.rs::opds`; `/api/opds`, `/api/opds/{identity}/{file}`, `/api/account/reading-devices`; `[test] dynamic_opds_download_route_matches_edition_extension_shape` | filters to user's accessible reading kinds/editions |
| search/discovery | Catalog detail with policy/request/watchlist state | implemented | `/api/catalog/{id}`, `/api/catalog/{id}/episodes`, `/seasons`, `/providers`, `/readers`; `[test] catalog_detail_reports_policy_request_and_watchlist_state` | |
| search/discovery | Indexer-backed interactive release search | implemented | `/api/requests/{id}/releases`, `/api/wanted/search`; `release_feed.rs` Prowlarr client; commit `45c89c6` "Run live Prowlarr searches for interactive release requests" | |
| api/automation | Internal JSON HTTP API | implemented | `crates/soh-server/src/app.rs` — 254 `/api/...` route strings; guard: trusted host, Origin+`X-CSRF-Token`, JSON object body, 64 KiB cap | session-cookie auth only |
| api/automation | Route parity against the Python reference (408 rules) | implemented | `[test] python_route_inventory_has_rust_surface_parity` (in `parity_surface.rs`); `docs/routes.json` | allowlist of 3 documented dynamic dispatches |
| api/automation | External API keys / token auth / inbound webhooks / OpenAPI (`*arr`-style v3 API) | missing | no `X-Api-Key`/`Authorization: Bearer` inbound handling in `crates/soh-server/src` (only outbound client auth); no `/api/v3` route strings in `app.rs` | third-party *arr clients cannot talk to it today |
| api/automation | Background scheduler — DB-leased workers | implemented | `workers.rs`: `acquisition`, `notifications`, `release-feed`, `subtitles`, `list-sync`, `backups`, `inventory`, `reader-accounts`, `plex-watchlist`, `updates`; `[test]` files `crates/soh-server/tests/workers.rs` and `workers_runtime.rs` | single-writer queue; `SOH_DISABLE_WORKERS` disables |
| api/automation | CLI utilities | implemented | `crates/soh-server/src/main.rs`: `--verify-connections`, `--healthcheck` | no migrate/backup CLI subcommands |
| api/automation | Outbound integrations: Prowlarr, SABnzbd, qBittorrent, Plex/Emby/Jellyfin, Kavita/Grimmory, Audiobookshelf, TMDB, Hardcover, OpenSubtitles/SubDL, SMTP, WebPush | implemented | `connections.rs` (config/test/save/health), `services.rs`, `provider_integrations.rs`, `audiobookshelf.rs`, `reader_accounts.rs`; `[test] integration_http` connection suite | `[live-auth]` connection health unverified this audit |
| api/automation | Update checker + release notes | implemented | `workers.rs::tick_updates`; `/api/updates`, `/updates.json`, `/api/version`; `[live]` `/updates.json` 200 (lists 0.7.0-beta.6) | `/api/version` 401 anon |
| api/automation | Diagnostics + recorded problems + admin review | implemented | `diagnostics.rs`; `/api/admin/diagnostics`, `/api/admin/problems`, `/problems/{ref}/review`; `[test] arr_history_and_problem_listing_are_available` | |
| api/automation | Activity / per-title history | implemented | `activity.rs`, `history.rs`; `/api/admin/activity`, `/activity/{catalog_id}`, `/api/requests/{id}/history-files/{fingerprint}` | |
| auth/multi-user | Owner account + first-run setup code + setup checklist | implemented | `auth.rs`, `auth_extra_routes.rs` (`/api/setup/session`, `/claim`), `first-run.js`; `[test] owner_login_refresh_session_and_logout`, `anonymous_session_mints_csrf_and_public_shape` | `[live]` `/api/session` shows `setupRequired:false` |
| auth/multi-user | Local reader accounts + invitations (accept, revoke, rate-limited) | implemented | `local_accounts.rs`; `/api/admin/local-invitations`, `/revoke`, `/api/auth/local-invitation`; `[test] invitations_are_admin_only_and_revocable`, `signed_in_visitor_cannot_accept_an_invitation`, `local_account_login_creates_digest_backed_session` | |
| auth/multi-user | Media-server sign-in (Plex, Emby, Jellyfin) + account provisioning/merge | implemented | `auth_extra_routes.rs` (`/api/auth/media/{provider}`, `/api/auth/plex/*`); `provider_integrations.rs`; `[test] stale_media_session_is_revalidated...` (media revalidation), `[live]` session lists providers `["plex","emby","jellyfin"]` | hotfix `08f7013` fixed nested transaction on provider login |
| auth/multi-user | Privileges / capabilities per user | implemented | `auth.rs::capabilities` (over `user_privilege`); `/api/admin/privileges`, `/privileges/bulk`, `/users/{id}/privileges` | |
| auth/multi-user | Content policy (age/rating), visible media kinds, per-user restrictions | implemented | `content_policy.rs`; `/api/admin/users/{id}/content-policy`, `/api/admin/media-types`, `/api/media-types`; `[test] content_policy_and_visibility_settings_are_honoured` | |
| auth/multi-user | Account merge + disabled accounts | implemented | `/api/admin/users/merge`; `auth.rs` rejects disabled/merged; `[test]` in `admin_tools_http`/`account_http` | |
| auth/multi-user | Session lifecycle, sign-in list, server-side revocation | implemented | `session.rs`, `auth.rs` (`owner_session`/`local_session`/`media_session` tables); `/api/account/sign-ins`; `[test] owner_login_refresh_session_and_logout` | Flask-compatible `gather_session` cookie |
| auth/multi-user | CSRF / Origin / trusted-host guards, JSON body limits | implemented | `app.rs` guard; `[test] login_requires_csrf_origin_and_json`, `misc_http` | |
| auth/multi-user | Login rate limits (10/user/IP + 30/IP per 15 min) | implemented | `auth_routes.rs::Attempts`; `[test] accept_rate_limits_and_validates_input` | |
| auth/multi-user | Password hashing (Werkzeug scrypt / pbkdf2 compatible) | implemented | `password.rs`; `[test] password::tests`; `docs/ARCHITECTURE.md` | |
| auth/multi-user | Reader-account provisioning (Kavita, Grimmory, Audiobookshelf) — link/create/grant | implemented | `reader_accounts.rs` (`provision`, `link`, `grant`, `sync`, `update_policy`); `/api/account/readers*`, `/api/admin/readers*`, `/api/admin/users/{id}/readers*`; worker `reader-accounts`; `[test] member_link_list_and_credentials_use_injected_reader_transport`, `admin_configuration_and_defaults_use_injected_reader_transport` | `[live-auth]` production provisioning unverified; older notes conflict on completeness |
| auth/multi-user | OIDC / 2FA / passkeys | missing | `grep -iE` for openid / totp / webauthn / passkey / 2fa in `crates/` matches only a fixture hash | |
| auth/multi-user | API keys / personal access tokens for automation | missing | same as API/automation row; only OPDS reader-device basic auth credentials (`/api/account/reading-devices`) | |
| backup/restore | Online SQLite + encrypted-store backups, naming, retention, folder perms 0700/0600 | implemented | `backup.rs::create`; `/api/admin/backups`, `/api/admin/backups/settings`; `[test] creates_online_backup_and_applies_retention` | archive = `gather.sqlite3` + `*.enc`; plain `settings.json` is outside the archive (code read) |
| backup/restore | Scheduled backups (worker, retention) | implemented | `workers.rs::tick_backups`; `[test] scheduled_backup_calls_backup_core_and_records_file` | backups default off per release notes |
| backup/restore | Backup download | implemented | `GET /api/admin/backups/{name}` (`admin_service_routes.rs`) | |
| backup/restore | Verified restore (size limit, archive validation, SQLite integrity, online replace, atomic `.enc` swap, safety backup, restart-required) | implemented | `backup.rs::restore`; `/api/admin/backups/{name}/restore`; `[test] restore_replaces_database_and_encrypted_settings_after_a_safety_backup` (in `backup::tests`) | |
| backup/restore | File-level recycle bin (restore/purge) | implemented | `recycle_bin.rs`; `/api/admin/library/recycle-bin*`; `[test] inventory_and_recycle_routes_match_admin_shapes` | |
| backup/restore | Reading shelf export/import (CBL) | implemented | `/api/reading-shelves/{id}/export`, `/import`, `/cbl` | |
| backup/restore | Import-list / migration snapshots | implemented | `arr_migration.rs` history, `migration.rs` history_plan; `/api/admin/migration/*` | migration plans are transactional and resumable |
| ui/ux | SPA served from `assets/` (index.html, app.js, css, native readers) | implemented | `site_extra_routes.rs`/`media_routes.rs`; `assets/index.html`; `[live]` `/` 200 | |
| ui/ux | Sign-in page and public shell | implemented | `[live]` `/` 200; `assets/providers/{plex,emby,jellyfin}.svg`; `/api/session` providers | authenticated screens `[live-auth]` unverified |
| ui/ux | First-run wizard / setup checklist / onboarding | implemented | `assets/first-run.html`, `first-run.js`, `onboarding-ui.js`; `/api/admin/setup`, `/setup/progress`, `/setup/finish` | |
| ui/ux | Built-in readers: EPUB, PDF, comic (CBZ), text, audio + progress/bookmarks/annotations | implemented | `book_reader.rs`, `text_reader_web.rs`, `reader_formats.rs`, `book_annotations.rs`, `audio_subtitle_web.rs`; `/api/catalog/{id}/book/*`, `/comic/*`, `/pdf/*`, `/api/reading/*`; `[test] reader_http` / `reading_http` suites | `[live-auth]` unverified |
| ui/ux | Offline media downloads (offline audio worker/pages) | implemented | `assets/offline-audio*` (js/css/html); `/api/offline` assets served via `site_extra_routes.rs` | |
| ui/ux | Settings workspace covering admin areas (naming, profiles, formats, delays, tags, subtitles, connections, libraries, users) | implemented | `assets/administration-ui.js`, `settings.css`, `library-tools-ui.js`, `subtitles-ui.js`, `release-management-ui.js`; routes listed above | |
| ui/ux | Responsive / mobile navigation + warm-obsidian refresh | implemented | `assets/refresh.css`, `refresh.js`, `mobile-sections.js`, `redesign.css`; `STATUS.md` records desktop/390px browser sweeps | browser sweeps **unverified** in this audit; no browser run here |
| ui/ux | Requests/detail UI with tags, filters, releases, history | implemented | `assets/app.js`, `assets/release-management-ui.js`; routes `/api/tags`, `/api/requests*`; `[test] tags_crud_assignment_and_request_filter_round_trip` | |
| ui/ux | Help / legal / attribution pages | implemented | `/help`, `/license`, `/disclaimer`, `/ai-disclosure`, `/help.md`, `/api/help`; `assets/HELP.md`, `AI_DISCLOSURE.md` | `[live]` public pages 200 |

## Known gaps and non-evidence worth flagging to the parity pass

1. **No external API surface**: no API-key auth, no inbound webhooks, no Radarr/Sonarr `/api/v3` compatibility layer. Integration is UI-driven or in-process only.
2. **Prowlarr stays external** by owner decision; no native Newznab/Torznab client, no indexer management.
3. **Downloaders**: only SABnzbd and qBittorrent are implemented; NZBGet/Transmission/Deluge/rTorrent absent.
4. **Metadata**: no TVDB client/change feed, no ComicVine, no dedicated audiobook metadata provider, no manual metadata edit route.
5. **Subtitles**: live provider verification blocked (no key configured in production); timing is manual only; speech/translation depend on external tools/services.
6. **Season packs**: assessment/summary tested, no live pack import proof in production.
7. **Auth**: no OIDC, 2FA or passkeys.
8. **Backups**: archive covers the SQLite database and `*.enc` stores; the plain `settings.json` is not included (code read).
9. **This audit could not verify**: container health/deployed commit (docker daemon unreachable from the worker shell), any authenticated live endpoint or UI screen, live external integrations (TMDB/Prowlarr/SAB/qB/Plex/readers/subtitle providers), and the browser sweep claims in `STATUS.md`. Those are marked `[live-auth] unverified` / *unverified* above, not assumed working.

## Sources read

`README.md`, `STATUS.md`, `docs/ARCHITECTURE.md`, `docs/PARITY.md`, `docs/routes.json`, `crates/soh-core/src/*.rs` (86 modules), `crates/soh-server/src/*.rs` and `tests/*.rs`, `assets/` listing and selected UI code, `git log` (HEAD `f7846a7`), `cargo test --workspace` output, live anonymous probes to `https://over.lagonsoul.com`.
