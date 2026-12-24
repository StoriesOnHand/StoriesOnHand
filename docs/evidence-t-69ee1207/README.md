# Worker hot-loop, cadence and memory fix — evidence (t_69ee1207)

Date: 2026-12-23/24 (CST / UTC). Deployed commit `8f251eb` (master), image
`storiesonhand-rust:t-69ee1207-final` sha256:`d618574d…`, rollback tag
`storiesonhand-rust:rollback-before-t-69ee1207-final` (revision `02dc4f1`).

## Measured before

- Live worker_status: `metadata-refresh` ticked every 15 s, result
  `metadata refresh: 5 titles checked, 5 changed, 0 collection title(s) auto-added`
  (tick 7,169 at 02:19 UTC; all other workers ~15k–16k ticks on the same 15 s base).
- `metadata_change`: 27,405 rows at 01:33 UTC, 28,295 at 02:19 UTC (~20/min),
  every recent row for catalog ids 1–5 (Black Mirror, Strike Back, Eureka,
  Shetland, New Girl) and changed fields only `["routingCheckedAt","usRatingCheckedAt"]`.
- Catalog had 2,783 TMDB video rows; only 30 had ever been checked.
- Stack-operator smaps: 33 glibc malloc-arena mappings = ~309 MiB RSS of a
  ~382 MiB process (VmHWM 700 MB), OOM-killed 6x under the old 512 MiB limit.

## Fix

- `crates/soh-core/src/metadata_refresh.rs`
  - digest ignores local hydration timestamps `routingCheckedAt`,
    `usRatingCheckedAt`, `releaseDatesCheckedAt` (these were the volatile fields
    making every tick report a change);
  - reconcile skips catalog writes and `metadata_change` inserts when
    `changed_fields` is empty (still updates the digest/check timestamp);
  - `due_candidates(conn, before, limit)` selects expiry-eligible TMDB
    movie/tv/anime rows ordered never-checked first then oldest `checked_at`;
  - tests: timestamp-only change is not a change, real upstream change still
    recorded, empty diff writes no row, candidate rotation/expiry.
- `crates/soh-server/src/workers.rs`
  - per-worker cadence over the 15 s base: acquisition 15 s;
    notifications/subtitles 30 s; reader-accounts/plex-watchlist 60 s;
    release-feed/backups 300 s; list-sync 600 s; inventory 900 s;
    metadata-refresh/updates 3600 s. `SOH_<WORKER>_TICK_SECONDS` overrides;
  - first ticks staggered across one base interval;
  - skipped/unconfigured workers double their wait up to 900 s; productive tick
    resets;
  - persistent blocking worker thread per worker (from `d23b881`) plus a std
    `TickGate` (condvar, `SOH_WORKER_MAX_CONCURRENT=2`) bounding simultaneous
    ticks; lease renewed during long waits;
  - metadata refresh uses `SOH_METADATA_REFRESH_EXPIRE_HOURS` (default 24) and
    `SOH_METADATA_REFRESH_BATCH` (default 25), falling back to collection
    auto-add when nothing is due.
- `Dockerfile.rust` / `compose.yaml` / deployed stack: `MALLOC_ARENA_MAX=2`.
- `docs/DEPLOY-RUST.md`: env var and runtime-memory notes.

## Verification (real output)

- `cargo test --workspace --offline --no-fail-fast` on `8f251eb`: **737 passed,
  0 failed, 1 ignored**.
- Release build `cargo build --release -p soh-server --offline`: exit 0.
- Deployed container `storiesonhand`: running/healthy, restarts 0, oom false,
  image sha `d618574d…`, env `STORIESONHAND_REVISION=8f251eb…`,
  `STORIESONHAND_DIRTY=0`, `MALLOC_ARENA_MAX=2`, memory limit 512 MiB (lowered
  by sibling card t_740df7f3).
- Startup logs 02:29:51–02:30:05Z: workers start **1.36 s apart** (staggered);
  backups starts at +120 s as configured.
- First metadata tick (02:30:01Z): `metadata refresh: 25 titles checked, 0 changed,
  0 collection title(s) auto-added`; `metadata_refresh` rows 30 → 55 (new
  never-checked titles checked; ids 49–55 newest), `metadata_change` unchanged.
- Over the next 63 s: metadata-refresh **+0 ticks**, metadata_change stayed
  **28,500** (all remaining growth was from the old container before 02:29:51);
  acquisition +3; notifications +2; subtitles +2; reader-accounts +1;
  plex-watchlist +1; release-feed +0; inventory +0; list-sync +0; updates +0.
- `/health`: 200 `{"ok":true,…, "memory":{"rssMb":83.6,"peakRssMb":83.6,"threads":16}}`
  and process log at 02:33:51Z: `rss_mb=83.6 peak_rss_mb=83.6 threads=16`
  (57 MB at open, 82.1 after first minute, then flat 83.5 → 83.6 → 83.6).

## Notes

- The 28,500 historical `metadata_change` rows were preserved (not deleted);
  new inserts for no-op diffs have stopped.
- A one-hour metadata refresh cadence means the next rotation pass will be
  around 03:30 UTC; each hourly pass checks up to 25 due titles.
