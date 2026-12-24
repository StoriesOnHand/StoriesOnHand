# Folder placement, version naming and extras import (t_8925a4c7)

Date: 2026-12-23 CST. Scope: Stories on Hand Rust placement logic only; the
existing `The Odyssey (2026)` files on disk are owned by stack-operator card
`t_cfb7f934` and were not touched.

## What changed

- `crates/soh-core/src/media_placement.rs` (new): one placement module used by
  both the acquisition import and manual import.
  - stable item folders (`stable_folder` / `stable_child`) reuse an existing
    folder for the same title (exact, case-insensitive, same IMDb id, or same
    title+year key ignoring `{imdb-…}` / `[quality]` decorations);
  - Emby/Jellyfin/Plex multi-version naming (`video_destination`): base stem
    from the existing main file when present, suffix ` - <label>` before the
    extension. Labels: `2160p` (4K variant), edition display name (`Extended
    Edition`, `Director's Cut`, …), `2160p` + edition combined, or the quality
    resolution for a second HD copy. A `.soh-*` suffix is never produced;
  - extras classification and destination (`classify_extra`,
    `extra_destination`), never at the library root or item folder root;
  - repair plan (`repair_plan`, `apply_repair`): proposes renames/moves for
    `.soh-4k`-style duplicate versions and misplaced extras; apply never
    deletes and never overwrites.
- `crates/soh-core/src/engine_runtime.rs`: import resolves the configured
  library root through `profiles::library_folder` (request `folderId`, routing
  tags, destination name) so movies / movies-kids / movies-asian / tv / anime /
  asian-tv roots each receive their own items; splits downloads into main
  videos + extras before the multi-video check; imports extras into recognised
  subfolders; attaches release quality so `{Quality Full}` renders.
- `crates/soh-core/src/manual_import.rs`: uses configured naming, routed
  library root, season folders, stable folders, version naming, extras
  subfolders and idempotent re-import (same-size existing target is kept).
- `crates/soh-core/src/naming.rs`: default `movieFile` is now
  `{Movie Title} ({Release Year}) {imdb-{ImdbId}} [{Quality Full}]`.
- `crates/soh-server/src/admin_routes.rs` + `app.rs`:
  `GET /api/admin/library/placement/repair` (preview) and
  `POST /api/admin/library/placement/repair` (requires
  `{"apply": true, "approve": true}`).

## Sample resulting paths

- movie: `movies/The Odyssey (2026)/The Odyssey (2026) {imdb-tt33764258} [WEBDL-1080p].mkv`
- 4K version: `movies/The Odyssey (2026)/The Odyssey (2026) {imdb-tt33764258} [WEBDL-1080p] - 2160p.mkv`
- edition: `movies/The Odyssey (2026)/… - Extended Edition.mkv`
- tv: `tv/Example Show (2010)/Season 03/Example Show (2010) - S03E07 - The Long Road.mkv`
- anime: `anime/Example Show (2010)/Season 02/Example Show (2010) - S02E03 - Next Chapter.mkv`
- kids / asian roots: `movies-kids/…`, `movies-asian/…`, `asian-tv/…`
- extras: `<item folder>/featurettes/Making the Wave.mkv`,
  `<item folder>/behind the scenes/Set visit.mkv`, `…/trailers/…`,
  `…/other/…`, `…/deleted scenes/…`, `…/interviews/…`, `…/shorts/…`,
  `…/samples/…`, `…/extras/…`

## Version rule

`base_stem` = existing main movie file stem when one exists (or rendered
template stem), plus ` - <label>` before the extension:
`2160p` for a 4K request variant; the edition label for an edition request;
both when combined; the quality resolution when a second HD copy is added and
no plain main file exists. Selecting an existing version/upgrading targets the
same path deterministically.

## Extras classification table

| Source evidence | Folder |
| --- | --- |
| `behind the scenes` / `behind-the-scenes` / `bts`, filename BTS marker | `behind the scenes/` |
| `featurettes` / `featurette`, filename featurette | `featurettes/` |
| `deleted scenes` / `deleted scene` | `deleted scenes/` |
| `interviews` / `interview` | `interviews/` |
| `trailers` / `trailer` | `trailers/` |
| `shorts` / `short` / `short film` | `shorts/` |
| `samples` / `sample` | `samples/` |
| `extras` / `extra` / `bonus features` | `extras/` |
| `other` / `misc`, filename `clip`/`other` | `other/` |

## Test results

`cargo test --workspace --offline --no-fail-fast` → **749 passed, 0 failed, 1 ignored** (exit 0).

New tests:
- `media_placement::tests` (9): `extra_classification_table_matches_servers`,
  `splits_main_feature_from_extras`, `version_labels_follow_variant_and_edition`,
  `second_version_uses_emby_suffix_and_never_soh_suffix`,
  `folder_with_main_version_and_extras_is_one_movie_for_servers`,
  `reimport_is_idempotent_and_folder_is_stable`,
  `sample_paths_per_media_type_match_required_shapes`,
  `repair_plan_fixes_soh_version_suffix_without_deleting`,
  `repair_detects_library_root_extras_and_never_overwrites`.
- `engine_runtime::tests::placement_uses_configured_root_per_media_type`.
- `engine_runtime_http::import_places_extras_in_subfolders_and_reimport_is_idempotent`
  (main + featurettes/behind the scenes/other/trailers → one movie folder,
  re-import idempotent, 4K variant → ` - 2160p` version in same folder).
- `parity_items_13_15_http::placement_repair_previews_and_applies_only_with_approval`.
- `naming::tests::defaults_validate_and_preview` updated for the new default shape.

## Provenance of `.soh-4k`

No code path in the current Rust or legacy Python source emits `.soh-4k`;
the file was not produced by an existing SOH naming template. The new
placement rules make a 4K request variant import as an Emby version
(` - 2160p`), and the repair endpoint proposes the same correction for
already-misplaced files.

## Deployment and live verification

- Code commit: `a49fc60` (placement, version naming, extras, repair endpoint).
- Deployed image: `storiesonhand-rust:t-8925a4c7` = `storiesonhand-rust:local`
  sha256 `d80645b068f7f52f47f974596be1efd62c909be0d92a7617b10311532105ef5f`,
  built from clean worktree at `e6c5e0b3e5dca53b98f2d3e36754f63ad516c34e`
  (which contains `a49fc60`). Rollback tag: `storiesonhand-rust:rollback-before-t_8925a4c7`
  (previous revision `8f251eb`).
- Container `storiesonhand`: recreated, status `Up (healthy)`, env
  `STORIESONHAND_REVISION=e6c5e0b3…`, `STORIESONHAND_DIRTY=0`,
  `STORIESONHAND_IMAGE` running `storiesonhand-rust:local`.
- `/health` via `Host: over.lagonsoul.com`: 200 `{"ok":true,"mode":"shared-library-test",…}`.
- New route live: `GET /api/admin/library/placement/repair` → 401 and
  `POST` → 403 unauthenticated (registered, admin-gated; not 404).
- Workers started after recreation (acquisition, notifications, release-feed,
  subtitles, list-sync logged within the first 6 s).
- No existing library file was renamed or deleted by this card; the
  `The Odyssey (2026)` repair remains a proposal via the new endpoint for
  Eric's approval, coordinated with stack-operator card `t_cfb7f934`.
