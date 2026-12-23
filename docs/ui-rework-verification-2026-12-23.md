# Stories on Hand — UI rework verification (2026-12-23 04:24 CST)

Card: `t_d1b78187` (FULL UI rework) · Verdict: **UI rework verified on the live build** (remaining
project gates — Arr parity, E2E — belong to `t_5f9b0a39` / `t_0dce8416`).

Live: https://over.lagonsoul.com · `/health` → `200 {"ok":true,"mode":"shared-library-test"}`

Deployed commit: `6a5b6ac` (image `storiesonhand-rust:local`, container `storiesonhand` healthy;
rollback tags `storiesonhand-rust:before-libs-setup-6a5b6ac`, `...:before-ui-rework-c8443a8`, `...:before-ui-v2`).
All UI fixes before `a3a1b0a` were frontend-only; `6a5b6ac` rebuilt the release binary (Rust) for the
library-setup migration and ran `cargo test --release -p soh-server --test library_setup_http` → **7 passed**.

## Design direction (already live since UI v2, commit 7d7377f)

- Neutral charcoal surfaces, single blue accent, no violet/neon/gradient text. `glass.css` is not
  referenced by the deployed `index.html`.
- Grouped Settings: Connections, Downloads, Quality, Subtitles, Library, Backups, System, Account —
  with overview summaries ("8 configured") and one area at a time.
- Shared admin console kit (`console.js` / `console.css`): sortable/filterable tables, dialogs, toasts,
  empty/loading/error states.

## Bugs found in live walkthrough and fixed in this pass (all deployed)

| Commit | Fix |
| --- | --- |
| `c8443a8` | **Settings → Audiobooks crashed** on live (`Cannot read properties of undefined (reading 'length')`) because `/api/admin/audiobookshelf` returns `settings.libraries` but not top-level `libraries`. UI now normalizes the response and renders setup guidance. |
| `c8443a8` | **Block this release…** (release history / candidate picker) failed with "Choose a recent visible release." — the UI sent `{historyId}`/`{jobId, releaseId}` while the API expects `source: ["history", id]` or `["candidate", job_id, release_id]`, and read the wrong preview keys. Fixed; block + unblock verified live. |
| `c8443a8` | **Settings → Inbound webhooks overflowed at 390px** (page widened to 578px) because the notice row's long URL could not wrap. Fixed with flex-wrap/word-break. |
| `c8443a8` | Movie detail admin button label **"Request quality or cut"** renamed to **"Request options"** (Eric's mobile review). |
| `decfeee` | **Charts header rendered "undefined. undefined"** (UI read `period/source/note`; API returns `title/region/limit`). Now "Popular titles · Worldwide". |
| `d19496f` | **Charts cards were dead** (`data-title="undefined"`): chart rows carry no local `catalogId`. `loadChart` now resolves each row via `/api/catalog/lookup` so cards open the detail drawer and Request actions work (20/20 cards clickable, 0 undefined). |
| `571bfba` | **AA failure**: `.cine-scrim-cta` hover pill was light blue on white (1.72:1). Now dark label on white; home contrast scan → 0 failures. |
| `a3a1b0a` | **Settings → Library folders crashed**: the "Set up your library" panel showed the raw JS error `Cannot convert undefined or null to object`. It was written against the old Python API (`roots` as objects, `categories` map, a non-existent `render()`); rebuilt against the Rust contract (`roots:[path]`, `approvedRoots`, preview/apply) and wired to refresh the page after apply. |
| `6a5b6ac` | **Library setup preview/apply returned HTTP 500** on the live DB: the legacy Python table `library_setup_plan(id, actor_id, payload, expires)` made the Rust `INSERT` fail because `CREATE TABLE IF NOT EXISTS` did not migrate it. Added a one-time migration; preview now returns 200 (`/existing` scan finds `books`, new-mode preview lists target folders). |

## Live route status — 48 page routes, all `200 text/html`

`/`, `/backups`, `/calendar`, `/charts`, `/discover`, `/explore`, `/free`, `/issues`, `/library`,
`/library-tools`, `/lists`, `/notifications`, `/requests`, `/search`, `/setup`, `/wanted`, `/watchlist`,
`/settings` and all 30 `/settings/*` pages (account, activity, api-keys, arr-migration, audiobooks,
automation, backups, blocklist, downloads, indexers, instance, libraries, library-maintenance, lists,
metadata-profiles, metadata-tools, migration, notification-settings, notifications-admin, policies,
profiles, recycle-bin, server, setup, subtitle-tools, subtitles, tags, updates, users, webhooks).
Authenticated raw-error scan (30 settings pages + 15 main routes, regex for `Cannot read/convert/destructure/set`,
`is not a function/defined`, `undefined is not`, `NaN`): **0 failures after `a3a1b0a`**; the only hit before it was
Library folders (`verification-mobile-settings.json` covers the 390px sweep).

## CRUD / action evidence performed on the live app

| Surface | Action verified | Result seen |
| --- | --- | --- |
| Tags | create → edit → delete | "Tag saved." / "Tag updated." / "Tag removed from all requests." (data removed) |
| API keys | create → revoke | list shows `revoked`, "API key revoked." |
| Metadata profiles | create / edit / delete (console table, search, sort) | CRUD verified on the UI v2 probe build; live page shows the table, search and New action |
| Webhooks | create + one-time secret + rotate + events + delete | CRUD verified on the UI v2 probe build; live page shows the table, search and New webhook action |
| Indexers | health page 8 indexers (5 healthy, 1 error, 2 disabled), filter/refresh | live data |
| Connections | Prowlarr edit dialog → **Test connection** | "Connection verified. No settings changed." |
| Subtitle processing | language mapping add (rejected invalid language with "Choose a supported subtitle language.") → remove → save | "Language mappings saved." |
| Release history | **Block this release…** → review → confirm → Blocks view → Unblock | "Release blocked…" / "Release block removed…"; empty state restored |
| Recycle bin | retention form submit with confirmation checkbox | "Retention saved…" |
| Backups | schedule form save | "Backup schedule saved." |
| Metadata tools | automatic import metadata save | "Automatic import metadata settings saved. Existing files are not changed." |
| Library maintenance | bulk rename preview with unsafe target | "Preview only. No files were renamed." + conflict row |
| Library folders | "Set up your library": existing-folder scan preview (`/existing`) and new-folder preview (`/library`, Movies/TV Shows) | row list + "Add selected libraries for scanning" button; no apply performed (would create folders) |
| Import lists | add with invalid identifier | "Choose a list source and valid identifier." |
| Seerr migration | submit with unreachable address | error surfaced, no import |
| Arr migration | preview submit with unreachable address | "Connect to an old Radarr or Sonarr server…" validation |
| Instance | general settings save (unchanged values) | "Instance preferences saved. New catalog requests use these preferences." |
| Loop policy | invalid pending limit rejected by native form validation | no invalid state persisted |
| Users | Role & access / Content settings dialogs open | controls present (no user data changed) |
| Notifications admin | Add destination editor opens | fields present (no destination changed) |
| Audiobooks | page renders after fix, settings + library sync controls | guidance/controls shown |

All temporary test data created during verification (tag, API key, language mapping, release block)
was removed/restored.

## Mobile (390×844)

- 30/30 `/settings/*` pages: `innerWidth == documentElement.scrollWidth == 390`, no raw errors
  (`ui-final/verification-mobile-settings.json`).
- `/`, `/settings`, `/settings/downloads`, `/settings/webhooks` → no horizontal overflow.
- Title detail at 390: actions stack full width (`Requested / Request options / Collection / ⋯`),
  no clipping; request sheet is a bottom sheet with Variant + Advanced options + Add request.
- Note: gallery rows and console tables scroll horizontally inside their own containers by design.

## AA contrast

- Home + `/settings`, `/settings/profiles`, `/settings/downloads`, `/settings/webhooks`,
  `/settings/audiobooks`, `/settings/library-maintenance`, `/settings/blocklist`,
  `/settings/automation` at 1440: **0 contrast failures** after `571bfba`.

## Screenshots (deployed build, session user Techfather)

Durable copies (JPEG, 1280px, committed): `docs/ui-rework-evidence-2026-12-23/` (same names with `.jpg`);
originals in `/opt/data/profiles/story-builder/cache/scratch/ui-final/`.

Desktop 1440×900: `desktop-home.png`, `desktop-detail.png`, `desktop-charts-detail.png`,
`desktop-request-options.png`, `desktop-settings.png`, `desktop-settings-profiles.png`,
`desktop-settings-webhooks.png`, `desktop-settings-audiobooks.png`, `desktop-settings-blocklist.png`,
`desktop-settings-libraries.png`, `desktop-downloads-workspace.png`
Mobile 390×844: `mobile-home.png`, `mobile-detail.png`, `mobile-request-options.png`,
`mobile-settings.png`, `mobile-settings-downloads.png`, `mobile-settings-webhooks.png`,
`mobile-settings-audiobooks.png`, `mobile-settings-libraries.png`

## Known non-blocking observations

- `/api/library` takes ~15 s for 755 entries, so `/library` and `/library-tools` show a loading state
  for that long (data loads correctly: "755 entries · 19 pages"). Performance issue, not a UI defect.
- Settings → Updates shows "Update status unavailable" (feed not reachable from this deployment).
- Existing qBittorrent sign-in warning and DrunkenSlug indexer error are pre-existing service-config
  issues, untouched by this UI pass.
- `/api/library/inventory` (non-admin) returns 404 by design; the UI uses `/api/admin/library/inventory`,
  which returns 200.
