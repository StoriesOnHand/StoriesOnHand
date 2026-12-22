# *arr parity programme — close-out (2026-12-22 CST)

This folder holds the full *arr parity analysis for Stories on Hand, produced by the
five-task decomposition of card `t_053aac99`.

| File | What it is | Source commit |
|---|---|---|
| `arr-feature-surface.md` | Canonical *arr feature surface: 127 rows across the six apps (Sonarr, Radarr, Lidarr, Readarr, Prowlarr, Bazarr) with 42 cited sources. | `8e163ec` |
| `stories-on-hand-surface.md` | Evidence-backed audit of Stories on Hand: 134 capability rows read from 86 core / 42 server modules plus a green `cargo test --workspace`. | audit `t_f3d19b63` |
| `parity-matrix.md` | 127-row parity verdict matrix (join key `category + feature`), per-category parity table, and the ordered 15-item gap closure plan. | `8092020`, frozen `24df931` |
| `verification-report.md` | Live end-to-end verification of the two gaps closed by the gap plan (rows 108 API key management, 111 API authentication): 45/45 HTTP checks + at-rest hash check. | `24df931` |

## Parity position (verified 2026-12-22 06:22 CST)

- 127 matrix rows: **39 full · 42 partial · 22 none · 24 N-A** (17 media-specific + 7 scope-excluded).
- 103 scored rows → **58% weighted parity** (full = 1, partial = 0.5), **38% full-only**.
- All 66 gap rows map to exactly one of 15 gap-plan items; item 1's API-key/authentication core
  was delivered (`b9622a1`) and verified live against `https://over.lagonsoul.com`.
- Earlier passes closed: release-matching regressions (`a134770` lineage), scheduled
  upgrade-until-score worker, encrypted subtitle provider config, backup restore, per-profile
  release waiting periods, custom-format CRUD + scoring, downloader routing/queue controls,
  and user-facing request tags (`ad0bea7`) — all reflected in the matrix verdicts.

## Remaining gaps

Items 2–15 of the gap closure plan in `parity-matrix.md` (automation hooks, monitoring model,
tag-scoped behaviour, add flow/metadata profiles, library scale, decisioning completion,
calendar/iCal, downloader completion, metadata freshness, auth modes, search/lists, subtitle
extras, file/rename polish, ops/UI polish) are not implemented. Each is scoped with done
criteria, modules, effort (S/M/L) and a rough test in the plan; all are multi-day items.

## Owner-blocked verification (not code gaps)

1. Live subtitle provider scan → search → preview → confirm: production has no OpenSubtitles or
   SubDL key. Enter one in Settings → Subtitles (or the private credential store), then re-run.
2. Optional live proofs: a real season-pack download/import and a TVDB change feed poller.

Prowlarr stays external by owner decision; native indexer management is out of scope.
