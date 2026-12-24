# P1-07 — mobile tap targets below 44 px: fix and live verification (t_c9b1b57b)

Date: 2026-12-23 (CST) · app: Stories on Hand (`https://over.lagonsoul.com`) · layout under test: hybrid mobile (≤760 px, plus the ≤900 px calendar chip mode)

## Defect (QA sweep t_43dd9d4b, live e40eee5)
Controls under 44×44 on touch widths: top-bar queue pill `.cine-pillbtn` 36×36, `.topbar-icon` 36×36, account button 43×36, every `.chip` 32 px high (Requests type tabs, Library kind tabs, Search facets), Discover hero Request 82×38 / Details 74×38 / watchlist 38×38, plus 48–272 sub-44 controls per page on Discover / Requests / Library / Wanted / Calendar / Settings.

## What changed
Commits on `master` (branch `fix/t-c9b1b57b`):
- `0cea039` — base P1-07 rules in `assets/fixes.css` (pre-existing ancestor): 44 px top-bar brand/queue/search/account, chips, primary/secondary/text buttons, Library tabs and view controls, selects and text inputs, row titles / row menus / summaries, settings toggles, breadcrumbs, checkbox and radio labels.
- `edfec25` — coverage for dialogs, watchlist save button, calendar chips, Search and Free details; `assets/index.html` cache-busts `cinema-views.js?v=4`.
- `1116e71` — dialog selector specificity for the detail "More" menu and the palette search field.
- `0e1f9fc` — detail-more links are flex so min-height applies; palette field 46 px so it measures ≥44 even while the palette's `0.18 s scale(.98)` open animation is frozen in headless captures.
- `4353e05` — library row actions column 52 px (padding 0/4) so the 44 px `⋯` button stays inside the cell at 320 px.

Key rules (all inside `@media (max-width: 760px)` unless noted):
- top bar: `.brand`, `#cine-queue`/`.cine-pillbtn`, `#topbar-search`/`.topbar-icon`, `#account-button` all `min-width/min-height: 44px` (bar stays 56 px).
- `html body.hybrid .chip, .text-button, .secondary, .primary, .cine-btn { min-height: 44px; display: inline-flex; align-items: center; }` — padding, not glyph size, does the work.
- `dialog[open]` descendants `min-height: 44px`; `.detail-more-menu > button/a` flex 44; `.cine-palette-field input` 46 px.
- Library rows: `.hx-row-title`, `.hx-row-more > summary`, `.hx-col-actions button`, checkbox label hit area ≥44; actions cell 52 px at ≤760.
- Calendar: grid chips rendered as non-interactive `<span class="cal-chip">` at ≤900 px (the day cell and agenda rows are the tap targets); agenda rows 44 px high.
- Hide-rule: the Library table's hidden thumbnail (0×0) is unchanged.

## Verification (live, 2026-12-23 23:30–23:40 CST)
Script: for every visible `button, a[href], select, input:not([type=hidden]), summary` in `#main`, top bar, `nav`, open `dialog[open]`, queue popover and account menu, `getBoundingClientRect()` height or width < 44 is a failure. A control whose enclosing `label` is ≥44×44 is counted via the label. `document.documentElement.scrollWidth - innerWidth` checked for overflow.

Result: **0 failures at 390×844 and at 320×640 on every route measured**, 0 px horizontal overflow.

| Route | 390 px controls / below 44 | 320 px controls / below 44 |
|---|---|---|
| `/` Discover (tab visible) | 53 / **0** | 53 / **0** |
| `/library` | 147 / **0** | 147 / **0** |
| `/requests` | 48 / **0** | 48 / **0** |
| `/wanted` | 94 / **0** | 94 / **0** |
| `/calendar` | 14 / **0** | 14 / **0** |
| `/settings` | 41 / **0** | 41 / **0** |
| `/free` | 25 / **0** | 25 / **0** |
| `/settings/activity` | 28 / **0** | 28 / **0** |
| `/watchlist` | 12 / **0** | 12 / **0** |
| `/search?q=the` | 13 / **0** | 13 / **0** |

Specifics measured live at 390 and 320:
- Discover hero: Request 82×44, Details 74×44, Save to watchlist 44×44, View status 115×44. Hero renders only when the tab is visible (IntersectionObserver) — headless background tabs stay at the skeleton.
- Title detail (`#detail-dialog`) at 390: save 44×44, close 44×44, primary 115×44, secondary 86×44, More 44×44, trailer 124×44, "More" menu items 233×44, where-to-watch tiles 98×108.
- Request sheet ("Request Avengers: Doomsday"): 6 controls, minimum dimension 44.0.
- Search overlay (`.cine-palette`): palette field 46 px computed (measures 45.1 under the frozen 0.98 start-scale), 0 below 44.
- Queue popover and account menu: 0 below 44.
- Calendar at 390/320: 0 `button.cal-chip` (7 `span.cal-chip` dots), 8 toolbar controls all ≥44; tapping a day cell updates the agenda.

## Before → after (QA sweep numbers at 390, rev e40eee5 → now)
- Discover 48 → 0 below 44 (of 53)
- Requests 115 → 0 (of 48 controls visible on page 1 at 390)
- Library 272 → 0 (of 147)
- Wanted 63 → 0 (of 94)
- Calendar 16 → 0 (of 14; grid chips are indicators)
- Settings 6 → 0 (of 41)

## Screenshots
`shots/390-discover.png`, `390-library.png`, `390-requests.png`, `390-wanted.png`, `390-calendar.png`, `390-detail.png`, `390-detail-more.png`, `390-search-overlay.png`, `390-request-sheet.png`; `320-discover.png`, `320-library.png`, `320-requests.png`, `320-wanted.png`, `320-calendar.png`, `320-detail.png`. QA baseline: `/opt/data/kanban/workspaces/t_43dd9d4b/shots/sheet-m1.png`, `sheet-m2.png`, `sheet-320.png`.

## Deployment notes / incidents
- Deployed as an asset-only derived image over the live binary (`storiesonhand-rust:t-c9b1b57b-5` → `:local`), tags `before-t_c9b1b57b`, `t-c9b1b57b` … `t-c9b1b57b-5` retained for rollback.
- **Concurrent deploy overwrite:** at ~23:22 CST a sibling card rebuilt `:local` from its own tree and the live `assets/fixes.css` reverted to the earlier `b7aff2ee` copy (dialog fixes missing) until this card rebuilt at 23:30 (`15b9f218`). Deployments that copy `assets/fixes.css` / `assets/index.html` need to be serialized or always taken from `master` HEAD, otherwise a stale snapshot silently reverts another card's asset fix.
- Live `/api/version` at verification time: binary revision `a4316b8` with `dirty:true` (the binary was built by a sibling card from a dirty tree). The served assets match `master` HEAD (`fixes.css 15b9f218…`, `cinema-views.js 7c9e4677…`, `index.html 7f526628…`, `app.js 9469019b…`); only the binary's dirty flag is off-nominal and is not caused by these asset commits.
