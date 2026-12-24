# Navigation IA rebuild — acceptance evidence (t_68826c8e)

Date: 2026-12-23 (CST). Scope: navigation and information architecture only;
no restyle of content surfaces, no API/route removals.

## Before (as diagnosed on the live bundle)

- Three nav systems: hidden left `#sidebar` (14 links + 9 media kinds in a
  collapsed `<details>` group), a separate `#primary-nav` row in the top bar
  with a "More" menu holding a *different* set, and `#mobile-nav` with a third
  set. `cinema-views.js` injected Calendar/Wanted/Bulk library/Import
  lists/Backups into the sidebar with a MutationObserver *in addition* to the
  top bar, so labels and locations disagreed.
- Settings had 30 views; the overview rendered 8 legacy groups and the menu
  rendered every view in one flat list under collapsible `<details>`.
- Deep links to `/library/<kind>`, `/browse/<kind>`, `/movie` and `/activity`
  returned 404 from the Rust server (page-route allowlist did not include
  them), so a refresh or a shared link dropped the user to `/`.

## After — one model, one vocabulary

`assets/app.js` now defines a single `NAV_MODEL`:

| group | items |
| --- | --- |
| primary (max 6) | Discover · Library · Requests · Calendar · Wanted · Watchlist |
| more | Free books & films (when a free catalog exists) · Issues |
| admin (capability-gated) | Activity · Bulk library · Import lists · Backups · Settings |
| footer | Help |

- Sidebar (desktop ≥ 901px), top-bar breadcrumb, mobile bottom dock
  (Discover · Library · Requests · Calendar · More) and the mobile More sheet
  are all rendered from `NAV_MODEL` by `navLink()` / `navMobileLink()` /
  `renderBreadcrumb()`. The `#primary-nav` row is deleted from
  `assets/index.html`; the top bar keeps brand, breadcrumb, queue/status,
  search and account only. `cinema-views.js` no longer injects rail links and
  `cinema.js` no longer pins a rail brand in the hybrid shell.
- Media kinds are tabs **inside Library** (`libraryKindTabs()` → `.library-tabs`):
  Movies · TV Shows · Anime · Books · Audiobooks · Manga · Manhwa · Comics ·
  Webtoons, each `href="/library/<kind>"`. No `<details>` navigation anywhere.
- Settings: `settingsSections()` has five sections — **Account** (5),
  **Library** (7), **Downloads & Indexers** (5), **Quality & Profiles** (8),
  **System** (5) = all 30 views, with a `Search settings` box that filters
  both the menu and the overview rows. Non-admins see Account only. The menu
  is a plain list of section headings + links (no `<details>`).
- URLs: `libraryKindTabs` uses `/library/<kind>`; `navigate()` canonicalises
  `/?kind=<kind>` and `/<kind>` to `/browse/<kind>`, `/lists` and `/backups`
  to `/settings/lists|backups`, `/activity` to `/settings/activity`.
  The Rust page-route allowlist in `crates/soh-server/src/app.rs`
  (`is_page_route`) now accepts `/library/*`, `/browse/*`, `/activity` and the
  legacy per-kind paths (`/movie` …), so refresh and shared links work.
- Capability gating preserved: Wanted requires `requests.view`, admin group
  items and `Settings` require `state.user.admin`; non-admin mobile sheet shows
  `Settings` under "Account".

## Verification actually run (isolated probe container, same binary + assets)

Probe: `storiesonhand-rust:nav-probe` on `127.0.0.1:18194`, isolated
`/tmp/soh-nav2/{config,data}` seeded with two Standard Ebooks titles.

- `cargo test --workspace --offline --no-fail-fast` → **749 passed, 0 failed,
  1 ignored**, exit 0. `site_extra_http` page list now includes `/library/movie`,
  `/library/audiobook`, `/browse/anime`, `/movie`, `/activity`.
- `node --check` on `app.js`, `cinema.js`, `cinema-views.js`, `hybrid.js` → OK.
- Scripted nav audit (`docs/evidence-t_68826c8e/nav-audit.json`):
  - primary labels = `Discover, Library, Requests, Calendar, Wanted, Watchlist` (6)
  - sidebar labels unique (0 duplicates), sidebar hrefs unique (0 duplicates)
  - dock labels and More-sheet labels are a strict subset of the sidebar by
    label+href (0 missing)
  - 43 destinations in the model, all reachable in **≤ 2 clicks**
  - `#primary-nav` present: false; `<details>` in any nav surface: 0
  - Settings: 5 groups / 30 views; the union of the five groups equals
    `SETTINGS_VIEWS` exactly
- All 30 Settings views clicked through (`settings-views-render.json`): each
  resolves to `/settings/<view>` with the right active menu item and no
  horizontal overflow.
- Primary click-through at 1440×900 (sidebar links): Library → `/library/movie`,
  Requests → `/requests`, Calendar → `/calendar`, Wanted → `/wanted`,
  Watchlist → `/watchlist`, Discover → `/`; each showed its own
  `aria-current="page"` sidebar item, matching `<h1>` and breadcrumb.
  `history.back()` from `/requests` returned to `/library/movie` with Library
  active again.
- Capability gating: simulating a member (`state.user.admin = false` then
  `renderNavigation()`) removed the whole Admin group from the sidebar, the
  mobile sheet and the search-palette shortcuts, leaving `… Settings, Help`
  under the footer / "Account"; restoring admin brought Activity, Bulk library,
  Import lists, Backups and Settings back.
- Legacy/canonical URLs: `/?kind=movie` → `/browse/movie`,
  `/movie` → `/browse/movie`, `/activity` → `/settings/activity`,
  `/lists` → `/settings/lists`, `/backups` → `/settings/backups`;
  `/library/tv`, `/library/audiobook`, `/browse/anime` render directly and 200.
- Mobile 390×844: `#sidebar` display none, dock = `Discover | Library |
  Requests | Calendar | More`, More sheet lists Wanted, Watchlist, More, Admin,
  Help; Library tabs scroll horizontally; `scrollWidth <= innerWidth` on every
  captured page.
- Screenshots (1440 and 390, every top-level page + Settings + a Settings
  sub-view) in `docs/evidence-t_68826c8e/`.

## Not verified / limits

- The probe has no TMDB key, so Discover shelves show their "TMDB connection
  needed" state and covers are placeholders in the screenshots; the Discover
  layout is unchanged by this task, only the navigation is.
- No production login session was used during this card's browser checks, so
  the authenticated production pages were not clicked through here; production
  was checked by health and asset/version endpoints after deploy.
- Labelled values shown in the Settings overview come from the existing
  `loadSettingsValues` calls and were not re-specified.

## Files

- `assets/app.js` — `NAV_MODEL`, `navEntries`/`navItem`/`navHref`/`navActive`,
  `navLink`, `navMobileLink`, `renderNavigation`, `renderMobileIcons`,
  `renderBreadcrumb`, `libraryKindTabs`, `navPaletteEntries`,
  `settingsSections` (5 groups), `settingsTabs`, `settingsPage`,
  `settingsOverview`, `filterSettingsMenu`.
- `assets/nav.css` (new, loaded last) — fixed sidebar, top-bar breadcrumb,
  Library tabs, Settings groups, mobile dock/sheet.
- `assets/cinema.js` — palette shortcuts come from `navPaletteEntries()`;
  no rail brand/pin in the hybrid shell.
- `assets/cinema-views.js` — `railLinks()` removed.
- `assets/hybrid.js` — dead `#primary-nav` More-menu handlers removed.
- `assets/index.html` — `#primary-nav` → `#nav-breadcrumb`; nav.css linked;
  asset cache-busters bumped (app.js v14, cinema.js v7, cinema-views.js v2,
  hybrid.js v8); mobile sheet title "More".
- `crates/soh-server/src/app.rs` — `is_page_route` accepts `/library/*`,
  `/browse/*`, `/activity`, legacy per-kind paths.
- `crates/soh-server/tests/site_extra_http.rs` — page-route test list extended.
