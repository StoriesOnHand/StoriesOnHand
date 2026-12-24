# Deploying the Rust server in place of the Python service

The Rust binary (`soh-server`) is a drop-in replacement for the Python
container on the same `/data`, `/config/settings.json`, library mounts and
network. Sessions, Fernet-encrypted stores (`*.enc`), password hashes and
SQLite ids are compatible; no data conversion is required.

## Image

`Dockerfile.rust` builds `storiesonhand-rust:local` from a pre-built release
binary:

```
cargo build --release -p soh-server
# staging dir: target/release/soh-server, assets/, Dockerfile.rust
docker build -f Dockerfile.rust -t storiesonhand-rust:local .
```

Runtime matches the Python compose hardening: uid 1000, read-only root with
`/tmp` tmpfs, `no-new-privileges`, `cap_drop: ALL`, 512 MB, 1 CPU, 128 pids.
Healthcheck uses `soh-server --healthcheck` (raw TCP GET /health).

## Environment

| variable | default | note |
| --- | --- | --- |
| `STORIESONHAND_CONFIG` / `SOH_CONFIG` | `/config/settings.json` | same file the Python image reads |
| `SOH_BIND` | `0.0.0.0:8080` | compose maps `<nas-host>:18187:8080` |
| `SOH_ASSETS_DIR` | `/app/assets` if present, else `assets` | SPA built from the existing frontend |
| `STORIESONHAND_VERSION`, `STORIESONHAND_REVISION` | `development`, `unknown` | surfaced in version endpoints |
| `MALLOC_ARENA_MAX` | `2` (baked into the image; also set in `compose.yaml`) | glibc otherwise keeps a 64 MiB-aligned malloc arena per blocking thread and retains it in RSS |
| `SOH_WORKER_MAX_CONCURRENT` | `2` | maximum worker ticks executing at once; each worker runs on one persistent blocking thread and a std condvar gate bounds simultaneous ticks |
| `SOH_WORKER_TICK_SECONDS` | `15` | base cadence; acquisition runs at this interval and other workers run at multiples of it (notifications/subtitles 30 s, reader/Plex 60 s, release-feed/backups 5 min, list-sync 10 min, inventory 15 min, metadata-refresh/updates 1 h) |
| `SOH_<WORKER>_TICK_SECONDS` | per-worker default | explicit override for one worker, upper-case with dashes replaced by underscores (e.g. `SOH_RELEASE_FEED_TICK_SECONDS`, `SOH_METADATA_REFRESH_TICK_SECONDS`) |
| `SOH_METADATA_REFRESH_EXPIRE_HOURS` | `24` | only titles whose last refresh is older than this are due; never-checked/least-recently-checked titles rotate first |
| `SOH_METADATA_REFRESH_BATCH` | `25` | maximum titles fetched per metadata-refresh tick |

Workers that return `skipped: ...` (disabled backups, unconfigured update
service, no reader service, etc.) back off by doubling up to the base interval
times 16 and never more than 15 minutes; a productive tick resets the backoff.
First ticks are staggered across one base interval.

## Runtime memory notes

- Set `MALLOC_ARENA_MAX=2` for glibc builds. The measured OOM/soak profile
  showed ~33 malloc arenas holding ~309 MiB RSS of a ~382 MiB process; arenas,
  not file cache, were the bulk of the growth. Limiting arenas plus persistent
  per-worker threads (no per-tick thread churn) and the tick gate keeps the
  thread and arena counts small.
- A jemalloc/mimalloc global allocator was reviewed and not adopted here: it
  adds a non-default allocator dependency and needs its own soak validation.
  If RSS still creeps after this change, periodic `malloc_trim(0)` after heavy
  ticks (release-feed, inventory, metadata-refresh) is the next low-risk step
  rather than changing allocator.

## Verification sequence

0. Commit first. The image must be built from a clean committed tree:
   `git status --porcelain --untracked-files=no` must be empty. `/api/version`
   reports `revision` (the compiled `HEAD`) and `dirty`; a binary built while
   tracked files are modified reports `"dirty": true` and must not be
   deployed. Pass `--build-arg GIT_REVISION=$(git rev-parse HEAD)` and
   `--build-arg BUILD_DIRTY=<0 unless the tree is dirty>` so the reported
   revision and dirty flag describe exactly what was built.
1. Build the image on the NAS and tag it separately (`storiesonhand-rust:local`).
2. Start a candidate container on a spare port (`<nas-host>:18188:8080`)
   with the production `/config` read-only and a **temporary copy** of `/data`,
   same library mounts.
3. Check `/health` 200, `/` serves the SPA, `/api/session` returns the expected
   anonymous shape with `instance`, login with an existing session cookie or
   owner login works, and admin pages load.
4. Stop and remove the candidate container.
5. Edit the compose service image to `storiesonhand-rust:local` (or the new
   registry tag), `docker compose up -d`, then verify `/health`, login, a
   library browse, and the logs.
6. Rollback: restore the previous image line and `docker compose up -d`; the
   Python image and data are unchanged.

## Known runtime dependencies

- `ffmpeg`/`ffprobe` are installed in the image for embedded subtitle
  discovery/extraction and timing adjustment.
- Optional tools/providers (Whisper speech-to-text, Plex/Jellyfin/Emby
  connections, SMTP, Web Push subscriptions, TMDB/Trakt/Hardcover/IMDb/LLM
  keys) are configured through the existing admin settings; when missing the
  API returns typed 501/503 errors rather than fabricating results.
