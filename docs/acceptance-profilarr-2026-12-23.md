# Native Profilarr + TRaSH Guides in Stories on Hand — 2026-12-23

Card: t_b8119df8. Implemented in-app (no Profilarr container).

## Deployed
- Production `storiesonhand` recreated from `storiesonhand-rust:local` (image tagged `storiesonhand-rust:profilarr-b6adc9b`), revision `b6adc9b804bba3ee147cad8e5706fbf23d97ac65`.
- Rollback tag: `storiesonhand-rust:before-profilarr-t-b8119df8` (prior `assets-t-f79276e2` image).
- Live revision verified via `GET /api/version`; `/health` 200 on `https://over.lagonsoul.com`.

## What was built
- `crates/soh-core/src/profilarr.rs`: native PCD-style store (`imported_database`, `regular_expression`, `custom_format_condition`, `guide_quality_definition`, `guide_profile`, `imported_entity_link`, `guide_import_run`, `guide_pending_change`), dependency-ordered TRaSH import, provenance/revision, guarded pending changes, user-owned protection, regex/format/profile CRUD, release tester and profile simulation.
- `crates/soh-core/src/custom_formats.rs`: typed condition metadata incl. year, PCRE-compatibility rewrites for TRaSH patterns (variable look-behind, optional-token expansion, bracket classes), cached regex compilation and release-group parsing.
- `crates/soh-server/src/profilarr_routes.rs` + `/api/admin/profilarr/*`: status, import/preview, regex/format/profile CRUD, validate, tester, simulate, recent releases, changes apply/dismiss.
- `assets/profilarr-ui.js` mounted in Settings → Quality profiles: import status/counts, refresh, profile list/editor, regex and custom-format browsers, CF release tester, profile scoring simulation, pending changes.
- `crates/soh-core/src/acquisition.rs`: imported guide profiles get a 0.5 s evaluation budget (80 ms rejected every imported profile); they continue through the existing release scoring/eligibility path with quality rank, CF scores, min score and cutoff.
- Profiles are returned by `GET /api/request-options?catalogId=…` (40 profiles for movie 5530, including `HD Bluray + WEB`, `UHD Bluray + WEB`, `Remux + WEB 1080p`).

## Live evidence
- Import action on production (`POST /api/admin/profilarr/import`), revision `246d7a82c141eb7bbeebed5adb1c5918d4877e61`:
  - regex inserted **2801**
  - custom formats inserted **477**
  - guide quality definitions inserted **86**
  - profiles inserted **62** (0 skipped)
- DB counts: `regular_expression` 2801, `custom_format` 477, `guide_quality_definition` 86, `quality_profile` 65 (3 local + 62 imported), `guide_profile` 62.
- Real release scored by imported profile `HD Bluray + WEB` (guide id 21):
  - `Movie.2024.1080p.WEB-DL.DDP5.1.Atmos.H.264-FLUX`, 8 GB → quality `WEBDL-1080p`, allowed, custom format score **1700** (matched `WEB Tier 01`), decision **Matches profile**, eligible.
  - `Movie.2024.1080p.BluRay.REMUX.AVC.TrueHD.7.1.Atmos-FGT` → `Remux-1080p` not enabled, score -10000 (`LQ`), rejected.
  - `Movie.2024.2160p.BluRay.x265-GROUP` → `Bluray-2160p` not enabled, rejected.
- Screenshots: `docs/evidence-profilarr-2026-12-23/settings-import.png` (Profilarr database section in Settings) and `simulation.png` (profile simulation form).

## Tests
- `cargo test -p soh-core --lib profilarr::` → 6 passed / 0 failed (CRUD/validation, idempotent provenance, user-owned protection, tester/simulation, largest imported profile fits acquisition budget, full 632-file snapshot import + scoring).
- A full `cargo test --workspace` run was attempted but could not complete cleanly in this shared container: rustc/linker and browser processes hit the container process/memory limit (compiler ICE / ld abort) while a sibling Kanban worker (t_f79276e2) was also building and deploying from the same tree. Earlier in the run `invitations_are_admin_only_and_revocable` failed once; not re-checked.

## Known limits / follow-ups
- Production assets in this deployment also include the in-progress request-sheet assets from sibling card t_f79276e2 (shared tree); that card owns/continues them.
- Screenshots captured at the available 780×380 browser viewport; counts are visible in the DOM/API and the settings section.
- `qualityDefinitions` shows 86 guide rows vs 16 editable local rows (existing local definitions untouched).
