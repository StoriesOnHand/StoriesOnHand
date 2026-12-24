# Memory retention fix — acceptance (t_740df7f3)

Date: 2026-12-23 (CST). Deployed in two steps, both on top of master:

- `d23b881` (this card): persistent worker threads, `MALLOC_ARENA_MAX=2`,
  memory log line, `/health` memory block, soak script.
- `8f251eb` (sibling card t_69ee1207, deployed 20:29 CST): per-worker cadences
  + stagger, 2-permit tick gate, metadata rotation, and it kept the persistent
  worker threads and arena cap. That is the current live revision.

Production container: `storiesonhand`, image `storiesonhand-rust:local` at
revision `8f251eb`, `mem_limit: 2g` (`cpus: 1`), `MALLOC_ARENA_MAX=2`. Rollback
image `storiesonhand-rust:before-t_740df7f3`.

**Memory limit (operator correction 20:47 CST):** the limit was briefly set
back to 512m with this card, and the operator flagged that 512m is the exact
ceiling that OOM-killed `soh-server` 8× earlier on 2026-12-23. The repo
`compose.yaml` and the deployed compose are now both back at `mem_limit: 2g`
(`cpus: 1`) and committed, so a repo deploy cannot revert it. Design target:
steady state **82–88 MB** idle (30-min isolated soak: 62.6 → 83.9 MB, peak 83.9 MB,
16 threads constant), warm-up/regex-compile transient peak **162 MB**, and
**~200–220 MB** during a heavy browser/request burst. 2 GiB gives ~10× headroom
over the worst observed peak and still leaves room for a large scan/import burst.

## Symptom

RSS climbed without plateauing: live container 170 → 520 MB in 11 min after a
restart, then peak 700 MB (VmHWM) at 22 min; earlier the kernel OOM-killed it
at the old 512 MiB limit. `/proc/1/smaps` showed ~10 unnamed anonymous
mappings of 20–22 MB plus one 57 MB mapping (not SQLite or the binary: heap was
only 50 MB, `/app/soh-server` 9 MB).

## Root cause (retention site)

`crates/soh-server/src/workers.rs::worker_loop` ran every worker tick through
`tokio::task::spawn_blocking`. Tokio's blocking pool creates a thread per
concurrent task and retires idle threads (10 s), so every 15 s tick created and
dropped up to eleven OS threads again (thread count observed oscillating
6 → 32; `/proc/1/task` ids passed 560 within minutes).

glibc gives each new thread its own malloc arena (64 MiB mmap reservation) and
keeps the touched pages after the thread exits. The 20–22 MB anonymous
mappings in smaps were those arenas; RSS grew with each tick burst and never
fell. The fix had two parts:

1. **Persistent worker threads** (`workers.rs`): one long-lived blocking
   thread per worker, spawned once, not per tick. Shutdown is checked every
   ≤200 ms; leases, tick order and `tick_once` behaviour are unchanged.
2. **Bounded arenas**: `MALLOC_ARENA_MAX=2` in `Dockerfile.rust`, repo
   `compose.yaml`, and the deployed stack compose, so ephemeral threads from
   requests or anything else cannot multiply arenas either.

Startup/idle baseline with workers disabled is 61 MB, so the 190 MB startup
figure was already mostly arena pages from the first ticks, not TRaSH data
loaded up front.

## Observability added

- `soh_core::memory::stats()` reads `/proc/self/status` (VmRSS, VmHWM,
  Threads).
- A `process memory rss_mb=… peak_rss_mb=… threads=…` INFO log line at
  startup and every 60 s (`crates/soh-server/src/main.rs`).
- `GET /health` now returns
  `"memory":{"rssMb":…,"peakRssMb":…,"threads":…}` alongside `ok`/`mode`.
- `scripts/soak-memory.sh [container] [minutes] [interval] [out.csv]` samples
  VmRSS/VmHWM/threads every 30 s for 30 min, writes CSV, prints
  first/min/max/last MB and the second-half slope (≈0 = plateau). Supports
  `SSH=` / `DOCKER=` prefixes for remote runs.

## Measurements

Soak files are in `docs/evidence-t_740df7f3/`.

| Run | Build / allocator | Window | RSS start → end | Peak | Threads | Half slope |
|---|---|---|---|---|---|---|
| Before, live | old, default arenas | 21.3 min | 158 → 560 MB | 685 MB | 5–32 churning | **+6.0 MB/min** |
| Isolated, old binary, default | old, default | 11.5 min | 138 → 142 MB | 143 MB | ~16 | flat |
| Isolated, old binary, arena cap 2 | old, 2 arenas | 11.5 min | 90 → 94 MB | 94 MB | ~16 | flat |
| Workers disabled | old, default | idle | 61 MB | 61 MB | 5 | — |
| Isolated, d23b881 + arena cap 2 | new, 2 arenas | 11.5 min | 90 → 94 MB | 94 MB | 16 | flat |
| Isolated, d23b881, no arena cap | new, default | 11.5 min | 138 → 142 MB | 142 MB | 16 | flat |
| Live after `d23b881` (running `02dc4f1`) | 2 arenas | 25.2 min | 121 → 126 MB | 162 MB warm-up transient | 16–19 | ~0 (plateau) |
| **Isolated, current image (2326293), 30 min soak** (`soak-isolated-final.csv`) | 2 arenas | 29.7 min | 62.6 → **83.9 MB** | **83.9 MB** | 16 constant | **+0.12 MB/min** (82.0 at min 3, 83.9 at min 30) |
| Live `8f251eb` clean window | 2 arenas | 16.0 min | 85.6 → 88.8 MB | 88.8 MB | 16–18 | flat (+0.2 MB/min) |
| Live during a QA browser burst (`e6c5e0b`, `soak-live-after-redeploy.csv`) | 2 arenas | 30 min across 2 other-card redeploys | 82 → 198 MB | 219 MB under request burst | 16–38 | **+0.02 MB/min** second half, flat 197.8 MB when quiet |

The persistent threads alone removed the climb in isolation; the arena cap
gives ~50 MB more headroom and a hard bound on fragmentation. smaps after the
fix (`smaps-after.txt`): heap 69 MB, one 39.5 MB anonymous mapping, 33 thread
stacks (0.7 MB RSS total) — no 10 × 20 MB arena set.

The `8f251eb` change lowers steady state further (measured ~84 MB, no warm-up
spike above it) because metadata-refresh no longer re-fetches the same five
TMDB titles every 15 s and workers tick on staggered cadences.

## Sibling containers

`stories-on-hand-demo` (192 MiB limit) and `stories-on-hand-project-site`
(128 MiB) run the Python `gunicorn` image, not the Rust binary. Both had been
up 39–48 h at 25 MB RSS (VmHWM 27 MB), 1 thread — flat, no equivalent pattern.

## Regression check

```
SSH="ssh -F /opt/data/.ssh/config truenas" DOCKER="sudo -n docker" \
  scripts/soak-memory.sh storiesonhand 30 30 soak.csv
```

Fail if the second-half slope is positive (> 1 MB/min) or end RSS > 150 MB.
Chart `/health` `memory.rssMb` / `memory.peakRssMb` or the `process memory`
log line.

## Notes

- `t_dfea5737` (metadata-refresh re-checking the same 5 titles every 15 s) was
  filed from this investigation and then implemented by sibling card
  `t_69ee1207`; it is not a memory regression but was wasteful provider load.
- The test suite run for this card's code: `cargo check --workspace --offline`
  clean; `cargo test -p soh-core --lib memory` 1 passed;
  `cargo test -p soh-server --test workers --test http` 4 + 12 passed; release
  build `cargo build --release -p soh-server` exit 0. (Sibling `t_69ee1207`
  ran the full workspace: 737 passed / 0 failed / 1 ignored at `8f251eb`.)
