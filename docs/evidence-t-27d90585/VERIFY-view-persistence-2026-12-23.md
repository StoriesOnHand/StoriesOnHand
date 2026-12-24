# Search Poster/List preference persistence — QA defect D1 (card t_27d90585)

Verified live at `https://over.lagonsoul.com` (container `storiesonhand`, asset-only
derived image `storiesonhand-rust:t-27d90585` = `sha256:98449a7f…` over binary
revision `bc943f85`; `storiesonhand-rust:local` retagged to it; rollback tag
`storiesonhand-rust:before-t_27d90585` = `3645575a…`), 2026-12-23 19:33–19:35 CST.
Repo commit `a85f749` (assets only). Served `search-page.js` sha256 `7940506c…`
matches the tree; `/` references `search-page.js?v=6`; `/health` 200.

## Root cause

`assets/search-page.js` persisted `localStorage['soh-search-view']` only in `mount()`
when the URL already carried `view=`. The Poster/List buttons call
`setFilter('view', …)` → `writeUrl()` + `paint()` only, so a toggle never wrote the
preference, and Poster (which clears `view`) could never store a non-list preference.

## Change

- Added `persistView()` in `assets/search-page.js`: stores `'list'` when
  `pg.filters.view === 'list'`, otherwise `'grid'`.
- `setFilter()` calls `persistView()` whenever `key === 'view'`, covering the
  Poster/List toggle and any chip removal of `view`.
- `mount()` keeps reading the stored preference when the URL has no `view=` and now
  uses `persistView()` when the URL does carry `view=` (so `view=grid`/other also
  stores `'grid'`).
- `assets/index.html`: `search-page.js?v=5` → `?v=6`.
- No other search filters, URL handling, results markup, or overlay code changed.

## Live assertions (headless Chromium, signed in as owner, 127 results for `q=spid`)

| Step | localStorage | URL | Poster `aria-pressed` | List `aria-pressed` | DOM |
| --- | --- | --- | --- | --- | --- |
| 1440 fresh `/search?q=spid` (cleared) | null | `/search?q=spid` | true | false | `.sx-grid` |
| 1440 click List | `list` | `/search?q=spid&view=list` | false | true | `.sx-list` |
| 1440 fresh `/search?q=spid` | `list` | `/search?q=spid` | false | true | `.sx-list` |
| 1440 click Poster | `grid` | `/search?q=spid` | true | false | `.sx-grid` |
| 1440 fresh `/search?q=spid` | `grid` | `/search?q=spid` | true | false | `.sx-grid` |
| 1440 `/search?q=spid&view=list` + reload | `list` | `/search?q=spid&view=list` | false | true | `.sx-list` |
| 1440 Poster from `view=list` → fresh `/search?q=spid` | `grid` | `/search?q=spid` | true | false | `.sx-grid` |
| 390 fresh `/search?q=spid` (cleared) | null | `/search?q=spid` | true | false | `.sx-grid` |
| 390 click List → fresh `/search?q=spid` | `list` | `/search?q=spid` | false | true | `.sx-list` |
| 390 click Poster → fresh `/search?q=spid` | `grid` | `/search?q=spid` | true | false | `.sx-grid` |
| 390 `/search?q=spid&view=list` + reload | `list` | `/search?q=spid&view=list` | false | true | `.sx-list` |

Horizontal overflow: 0 at 390, −10 at 1440 (unchanged). Result count 127 throughout.

## Screenshots

- `01-1440-list-fresh-paramless.png` — list view restored on a parameter-less `/search?q=spid`
- `02-1440-poster-after-click.png` — Poster after click
- `03-1440-poster-fresh-paramless.png` — poster restored on a parameter-less `/search?q=spid`
- `04-1440-view-list-reload.png` — `view=list` after reload
- `05-390-list-after-click.png`, `06-390-list-fresh-paramless.png`,
  `07-390-poster-fresh-paramless.png`, `08-390-view-list-reload.png`

Note: `05/06/08` at 390 are visually identical list screenshots (same list state);
`07` shows the poster grid.
