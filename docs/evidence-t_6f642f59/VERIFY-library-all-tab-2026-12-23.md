# P1-03 verify — Library opens all kinds, has an All tab, reveals the active tab

Card t_6f642f59 · deployed 2026-12-23 22:50 CST · code commit `6a01ef4` (asset-only derived image over binary rev e40eee5, `storiesonhand-rust:t-6f642f59` → `storiesonhand-rust:local`; rollback `storiesonhand-rust:before-t_6f642f59`).

## Changes (`assets/app.js`, `assets/index.html` bumped app.js?v=18)

- `readLocation()` resolves `/library` to kind `all`; it no longer reads `localStorage['soh-library-kind']`.
- `navigate('library')` defaults to kind `all`; `rememberLibraryKind()` only stores/clears the value when a kind tab is explicitly selected and is never used to choose `/library`'s view.
- `libraryKindTabs()` renders an **All** tab first (`href="/library"`, `data-library-kind="all"`), followed by the visible media kinds.
- `revealActiveLibraryTab()` centers the active tab in the horizontal strip after Library renders, so the selected tab stays visible at 390/320.
- Breadcrumb omits the kind segment for `all`.

## Live verification (`https://over.lagonsoul.com`, signed in, `metrics.json` + PNGs)

| Viewport | Step | Result |
|---|---|---|
| 1440 | `/library/movie` | URL `/library/movie`, 608 titles, Movies active, tabs start with All |
| 1440 | click sidebar **Library** | URL `/library`, **760 titles**, **All active**, `soh-library-kind` removed |
| 1440 | `/library` reload | still `/library`, 760 titles, All active |
| 390 | direct `/library/webtoon` | 2 titles, Webtoons active, active tab visible (strip scrollLeft 482) |
| 390 | click **Library** | URL `/library`, 760 titles, All active and visible (scrollLeft 0) |
| 320 | `/library/webtoon` | Webtoons active and visible (scrollLeft 552) |
| 320 | click **Library** | URL `/library`, All active and visible (scrollLeft 0) |

No horizontal page overflow at 1440/390/320 (`overflow` ≤ 0). Screenshots: `1440-*.png`, `390-*.png`, `320-*.png`.

## Not verified

- The all-kinds count read 760 titles live (the QA report cited 608, which now matches the Movies tab count); the combined view loads more than any single kind and renders mixed Movies/TV rows.
- No Rust code changed; full Rust test suite not rerun for an asset-only change. `node --check assets/app.js` passes.
