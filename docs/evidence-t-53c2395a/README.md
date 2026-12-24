# Evidence — top bar (t_53c2395a) and the filterable search page (t_bc943f85)

Verified live against the production container on TrueNAS (over.lagonsoul.com), 2026-12-24T00:38:26+00:00.

## What was checked

**Top bar** — logo · nav · queue/status · search icon · account, nothing else.
- 1440: bar spans 0–1430, groups brand(143) / nav(955) / tools(260), last tool ends at 1410 — no clipping, no horizontal overflow.
- 1024 / 768 / 390: no crowding; below 900px the nav moves to the bottom dock, the account collapses to its avatar and the queue to a count dot.
- Legacy DOM gone: no `.cine-switch`, `#cine-search-trigger`, `.app-release`, `.global-search` and no inline search field.
- The retired left-rail offsets were deleted at their source (cinema.css, refresh.css) instead of being overridden; the `!important` that forced the queue label back on phones was removed from ui-v2.css.

**Overlay** (icon, Ctrl/Cmd-K, `/`) — focus lands in the input, results debounce and group by kind with poster/year/type/rating and a status pill, arrows move, Enter opens the title, Esc closes, Tab never leaves the palette, the page behind does not scroll, the footer lists the shortcuts, "See all results →" carries the query to `/search`, and recent searches appear when empty.

**Search page** — filter rail (Type/Genre/Decade/Rating/Availability + Sort) driven by the URL, live result counts, one-click chips with Clear all, poster grid and list view, hover action, and a zero-result state that explains why and offers Try all types / Clear filters. The overlay and the page share one implementation (`search-core.js`).

## Files

| Screenshot | Shows |
| --- | --- |
| 01-topbar-1440.png | top bar at 1440 |
| 02-overlay-results-1440.png | overlay results, grouped |
| 03-overlay-arrow-select-1440.png | selection after ArrowDown |
| 04-overlay-empty-recents-1440.png | empty state with recent searches |
| 05-search-page-1440.png | /search grid at 1440 |
| 06-search-filter-movie-1440.png | Type=Movie applied — chip, count, URL |
| 07-search-list-view-1440.png | list view |
| 08-search-zero-results-1440.png | zero-result recovery |
| 09-search-page-390.png | /search at 390 |
| 10-overlay-390.png | overlay at 390 |
| 11-bar-390.png | phone bar (bottom dock carries navigation) |
| 12-bar-768.png | tablet bar |
| 13-bar-1024.png | small-desktop bar |

EVIDENCE.json holds the measured numbers and the deployed asset hashes.
