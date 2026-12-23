# Release-date awareness + release calendar — 2026-12-23

Deployed commit `cf98ae2` (feature commit `2c5d785`) on image `storiesonhand-rust:local`
sha256 `9fe319ce…` (built 2026-12-23 12:57 CST; rollback tag
`storiesonhand-rust:before-6ba04f8a` = previous `07d1ccf8…`). Production
`storiesonhand` recreated 13:05 CST; `/health` 200; container healthy.

## What changed

- **Release gate in the acquisition path.** New jobs for a title that is not
  released (future date) or has no confirmed release date are created in the new
  `unreleased` state. `release_dates::reclassify` (startup + every acquisition
  tick) parks `queued`/`retrying`/`waiting` jobs whose title is gated and
  promotes `unreleased` jobs to `queued` once the date passes. `search_submit`
  re-checks the gate immediately before any provider call, so no search, grab
  or import can run for a gated title. States: `unreleased` is distinct from
  `available`, `retrying`, `waiting` and `monitoring`.
- **Radarr-style rules.** Movie dates parsed from TMDB `regionalReleaseDates`
  (cinema / digital / physical / home) and flat date fields; TV/anime use
  episode air dates; books/manga use publication dates. Minimum availability
  window (`announced` default, or `home` digital/physical) stored in
  `engine_setting` and editable from admin settings (`/api/admin/movie-window`).
  Per-title overrides in `catalog_release_override` with
  `POST /api/admin/catalog/{id}/release-override` (`window`, `date`, `note`,
  `clear`), which re-evaluates the title's jobs immediately.
- **Queryable schema.** Idempotent migration adds `catalog.release_date`,
  `release_state`, `release_kind`, `release_country`, override table and release
  indexes (schema_version 15). Metadata JSON remains the source payload.
- **Promotion on release.** Startup log: `release-date awareness applied
  release_rows_refreshed=4278 jobs_parked_unreleased=5`. On the first tick,
  TMDB hydration supplied real dates for `Dune: Part Three` (2026-12-15), and
  the job was promoted from `unreleased` to the normal queue and searched as
  expected.
- **UI.** Title detail shows a RELEASE panel (state pill, "Releases in N days
  (date)" / "Released <date>", each known theatrical/digital/physical date,
  minimum availability + country, override). Wanted/missing rows and request
  rows show the release line. New `/calendar` view: month/week grids, today
  default range today..+13, prev/today/next navigation in month or week steps,
  type filter, Requested & monitored / Requested / Monitored / All titles,
  My requests / Everyone; each day lists items with state label and the agenda
  panel shows release details. API: `GET /api/calendar` (range max 62 days,
  `filter=tracked|requested|monitored|all`), admin `POST /api/admin/releases/sync`,
  `GET /api/admin/releases/audit`.

## Evidence

- **No search/grab for a future title (log proof):** test
  `engine_runtime_http::future_release_is_never_searched_until_the_date_passes`
  with a fake Prowlarr counts provider search requests:
  - tick 1 with release date 2027-02-01 → `1 jobs parked for release date;
    prowlarr search requests = 0`, job state `unreleased`, no grabs.
  - tick 2 with release date 2026-12-22 → `1 jobs released to the queue;
    search waiting for job 1; prowlarr search requests = 2`, job left the gate.
  Output saved as `release-gate-test.log`.
- **Live audit (2026-12-23 13:07 CST, read-only snapshot of production):**
  - Active jobs: `available 468`, `blocked 20`, `expanded 4`, `unreleased 4`,
    `monitoring 3`, `waiting 1` (+ 7 detached `available` = 475 total).
  - Parked as `unreleased`: job 281 `Star Wars: Starfighter` (2027-05-26),
    job 483 `Voltron` (2027-05-05), job 276 `Mad Max: The Wasteland`
    (no confirmed date), job 491 `I Thought My Husband's Wife Was Dead`
    (no confirmed date). Startup parked 5; `Dune: Part Three` was promoted the
    same tick after TMDB returned 2026-12-15.
  - **475 `available` jobs audited:** 343 released or not date-gated, 13 with a
    confirmed future date (all 13 are `Einstein` episode jobs already marked
    ready in the library, release 2027-02-12), 119 with no TMDB date (legacy
    rows). `available` means "Ready in library" — already imported — so none
    were reclassified; the audit reports the 13 confirmed-future ones and the
    119 date-unknown ones separately (`/api/admin/releases/audit`).
- **UI screenshots (1440×1000, probe copy of the production database):**
  - `release-calendar-month-2027-05.png` — May 2027 month grid with Voltron
    (May 5) and Star Wars: Starfighter (May 28), day agenda below.
  - `release-calendar-week.png` — week of May 23–29 2027.
  - `title-detail-release-dates.png` — RELEASE panel for Star Wars: Starfighter:
    Unreleased, "Releases in 154 days (2027-05-26)", Theatrical release
    2027-05-28, minimum availability Announced · US.
  - `requests-release-dates.png` — request rows with "Releases in 51 days
    (2027-02-12)" / "Released 2024-10-10" / "Release date unknown".
  - `wanted-unreleased-parked.png` — wanted/missing rows for parked titles:
    "Not released yet — releases in 133 days (2027-05-05)" etc.

## Verification

- `cargo test --workspace --no-fail-fast`: 716 passed / 0 failed / 1 ignored
  across 55 test binaries at `2c5d785`; after the hydration fix `cf98ae2` the
  affected suites (`release_dates` lib, `engine_runtime_http`,
  `release_dates_http`) were re-run green.
- Production logs after `cf98ae2`: startup `release_rows_refreshed=0` (already
  migrated), no repeated TMDB fetches, acquisition ticks idle except normal work.
- Rollback: `docker tag storiesonhand-rust:before-6ba04f8a
  storiesonhand-rust:local` and `docker compose -f
  /mnt/Apps/Deployments/storiesonhand/compose.yaml up -d --force-recreate`.
