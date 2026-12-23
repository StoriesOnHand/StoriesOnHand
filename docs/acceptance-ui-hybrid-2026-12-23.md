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
