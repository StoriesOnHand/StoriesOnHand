# Hybrid UI implementation + before/after evidence — 2026-12-23

Card: `t_eeecfe19` · Deployed commit `fea239c752ef149f10630565780bc098c1da871d`
(merged to `master`; rollback image tag `storiesonhand-rust:before-eeecfe19`).

Approved design: `ui-directions/hybrid.html` (Eric approved 2026-12-23 13:09 CST).

## What changed in real markup (not a CSS skin)

| Screen | Structural change | File(s) |
| --- | --- | --- |
| Shell | `#primary-nav` (Discover · Library · Wanted · Calendar · Requests · More) added to the topbar; the 230px `#sidebar` is removed from the layout; `body.hybrid` boots from the static HTML | `assets/index.html`, `assets/app.js` (`renderNavigation`), `assets/hybrid.css`, `assets/hybrid.js` |
| Discover | Full-bleed `#cine-hero` capped at 352px (264px phone) so the first shelf starts at y≈394; one-line `#queue-strip` injected after the hero from the same `/api/requests` payload; poster grid 6-up; hover-only `.hx-tile-request` control added to every requestable tile and wired to `POST /api/requests` | `assets/hybrid.js`, `assets/cinema.js` (`soh-queue` event), `assets/hybrid.css` |
| Library | New `renderLibrary` markup: `.hx-page-head` (count, Table↔Poster toggle, New request), `.hx-library` two-column grid with `.hx-rail` 6-facet filter rail (Availability incl. **Not yet released**, Type, Genre, Decade, Runtime, **Quality** = quality profile), `.hx-table` ledger with sortable headers (`aria-sort`), status chips, hover-only `.hx-row-actions`, single `⋯` overflow menu on phone. Server-side filter keys `genre`, `decade`, `runtimeMin`, `runtimeMax` added to `saved_filters`/`library_routes`; `profileId`/`quality` now resolve the effective quality profile (saved or per-kind default) in `library_item` | `assets/app.js`, `assets/hybrid.css`, `crates/soh-core/src/saved_filters.rs`, `crates/soh-server/src/library_routes.rs` |
| Movie detail | `showDetails` markup rebuilt: `.hx-masthead` (art + gradient scrim) → `.hx-detail-grid` with overlapping `.hx-detail-cover`, `.hx-detail-head` (eyebrow, title, facts, meta, primary actions), `.hx-detail-story`, and ONE `.hx-facts` metadata column (Status, Released, Destination, Language, Sources); footer keeps sources/destination/tag details | `assets/app.js`, `assets/hybrid.css` |
| Settings | `settingsOverview` rebuilt: every group is a `.hx-sgroup` section with `.hx-srow` read-line rows (label + description, current value, **Edit**) and a `.hx-adv` **Advanced** disclosure for the remaining sections of each group | `assets/app.js`, `assets/hybrid.css` |

Glass is chrome-only (`--hx-glass` + `backdrop-filter`) on the topbar, search, queue strip,
status pills, filter rail and popovers; hero uses a gradient scrim; poster tiles/cards are
solid `--hx-surface`; `@supports not (backdrop-filter)` falls back to a 0.92 solid surface.
Tokens: spacing 4/8/12/16/24/32, single accent `#6b5cf0`, two typefaces, no emoji icons,
no glow/gradient text, 160ms ease-out transitions.

## Verification (live, 2026-12-23 ~13:40 CST)

- `cargo test --workspace --offline --no-fail-fast` on the branch: **716 passed / 1 ignored**,
  plus one timing-sensitive `workers::lease_prevents_a_second_supervisor_from_ticking` failure
  under parallel load that passes in isolation (`cargo test -p soh-server --test workers lease_prevents`
  → 1 passed) and is unrelated to UI changes.
- `/api/version` revision = `fea239c752ef149f10630565780bc098c1da871d`; `/health` 200;
  live `hybrid.css`, `hybrid.js`, `app.js`, `index.html` sha256 match `master`.
- 1440×900: top nav text `Discover | Library | Wanted | Calendar | Requests | More`,
  `#sidebar` display none, hero height 352px at top 0, queue strip present, first shelf top 394px,
  40 cards (6-up grid); hover moves `.hx-tile-request` opacity 0 → 1.
- Library 1440: 6 facets `Availability, Type, Genre, Decade, Runtime, Quality`; 40 rows / 755 titles;
  `Not yet released` filter → 3 titles all chipped “Not yet released”; `720p Balanced` quality filter →
  92 titles; Year sort toggles `aria-sort="ascending"`; row actions opacity 0 until hover.
- Detail 1440: dialog 900px, grid columns `156px 405px 216px`, masthead present, facts column keys
  `Status, Released, Destination, Language`; `#detail-more-toggle` sits in `.hx-detail-head` and opens
  17 items.
- Settings 1440: 8 groups, 30 rows, 2 Advanced disclosures (open → rows visible), filter input narrows
  to “Subtitles”; `/settings/server` renders Connections.
- 390×844: Discover hero 264px, 0 horizontal overflow, bottom nav visible; Library rail becomes a
  horizontal chip row (6 facets), actions visible, `⋯` is the only row action, 0 overflow;
  detail 0 overflow; Settings 0 overflow.

## Before / after

`before-*` screenshots were captured from the live app at commit `b40851b` before deploy;
`after-*` from commit `fea239c` after deploy. Each at 1440×900 and 390×844 for Discover,
Library, movie detail and Settings. Stored alongside this card (`evidence/before`, `evidence/after`).

## Review round 2 — 2026-12-23 13:53 CST

Deployed commit `be88d02c900951437bbca79b4532c90d0cac15b3` (assets-only; Rust binary unchanged
from `fea239c`). Image `storiesonhand-rust:local` = `storiesonhand-rust:eeecfe19-r5`,
rollback tag `storiesonhand-rust:r4-eeecfe19`. Round 2 commits: `e3e402c`, `32cb012`, `1a7aa45`,
`be88d02`.

Changes made in response to review round 1 + app-qa:

1. **Library view preference restored** (`assets/app.js`, `renderLibrary`): after the
   `Promise.all` the stored `/api/library/view` mode is applied — `poster`/`banner` map to
   Poster, `table` to Table, Table remains the default only when nothing is stored.
   Live proof on `be88d02`: click Poster → `GET /api/library/view` = `{"viewMode":"poster"}` →
   reload → renders Poster (grid true, 40 cards); `banner` also renders Poster; restoring Table
   persists `{"viewMode":"table"}` and reload renders `.hx-table`.
2. **Filter rail is exactly the approved 5 facets** (`assets/app.js`): dropped `Type`;
   rail legends are `Availability, Genre, Decade, Runtime, Quality`.
3. **`@supports` fallback completed** (`assets/hybrid.css`): the `not (backdrop-filter)` block
   now also covers `#queue-strip`/`.queue-strip`, `.hx-rail`, `.hx-chip`, `.hx-row-menu`,
   `.cine-palette`, `#cine-queue-pop`, `.account-menu`, `#detail-more-menu` (all → 0.92 solid).
   Verified in the live CSSOM: the rule lists every selector.
4. **Two typefaces max** (`assets/hybrid.css`): hybrid shell pins Geist (operational) and
   Outfit (display) with `!important` on shell elements, buttons, inputs, tables, links and the
   hidden `#sidebar`. Live Library scan of every element in `body`: zero families besides
   `Geist`/`Outfit`.
5. **Detail status consistency** (`assets/app.js`, `showDetails`): a requested title in the
   saved state now reports `Status: Requested` in `.hx-facts`, matching the header chip.
   Live check on a Requested title: eyebrow `Movies Requested`, facts `Status Requested`.
6. **390 row actions** stay overflow-only (`⋯`); `.hx-link` (Details) is hidden at ≤760px
   (verified computed `display: none`, only `⋯` visible).
7. **Tablet overflow fixed**: `.hx-col-year/runtime/rating` hide at ≤900px so the ledger no
   longer overflows between 761–900px (live: 780px viewport horizontal overflow 0; 1440 → 0;
   390 → 0).

Live verification on `be88d02` (https://over.lagonsoul.com, owner session):
`/health` 200; `/api/version` revision = `be88d02c…`; served `app.js`/`hybrid.css`/`index.html`
sha256 == repo master; Library 1440: 5 facets, 755 titles, 40 rows, Table default, fonts
Geist/Outfit only; Discover 1440: hero 352px, queue strip present, overflow 0; Settings 1440:
8 groups / 30 rows / 2 Advanced; 390: hero 264px, 0 horizontal overflow on Discover, Library,
detail, Settings. Fresh screenshots: `docs/ui-hybrid-evidence-2026-12-23/round2/`
(`discover|library|detail|settings` at 1440 and 390).

Not changed (recorded as scope notes): `#cine-hero` and `.cine-palette` reuse the pre-existing
containers (behaviour driven by `hybrid.js`/`cinema.js`); Genre facet matches across kinds
with the Type facet removed; Rust test suite not re-run for an assets-only change (green at
`fea239c`: 717 passed / 0 failed / 1 ignored).
