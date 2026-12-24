# Search fixes + redesigned Search page — 2026-12-23 (card t_bc943f85)

Live: https://over.lagonsoul.com · deployed binary revision `bc943f85` (new release binary with local-first ranked/progressive `/api/search`), assets tag `storiesonhand-rust:t-bc943f85-assets5`, rollback `storiesonhand-rust:before-t-bc943f85-v2`.

Shared surface note: the top-bar card (`t_53c2395a`) owns the header, the search icon/overlay and the shared result component (`assets/search-core.js`). This card owns `/search` (`assets/search-page.js` + `search.css`), the query path and the backend ranking. Small shared-file changes in `search-core.js`: release-state aware `isUpcoming`, TMDB `genreIds` mapped to genre names, `matchesAvailability('missing')`, status wording (`In library`, `Not yet released`).

## Before / after

| # | Item | Before (measured 18:10 CST, old binary) | After (measured 18:50–18:56 CST, `bc943f85`) |
|---|------|-----------------------------------------|-----------------------------------------------|
| 1 | Matching | `spid` → 48 hits, top `Spid`, `Spidey and His Amazing Friends`, `Spid`; only sync provider search | `spid` → 107 hits, top `Spider-Man` (TV 1994), `Spider-Noir`, `Spider-Man` (TV 1967); `aveng` → `Avengers: Endgame` first; `dune part two` and `DUNE: PART TWO` both → `Dune: Part Two` first; `spidrman` (typo) → `Spider-Man` first; case/punctuation/diacritics normalized |
| 2 | Ranking | Exact short titles (`Spid`) ahead of real matches; arbitrary order otherwise | Title-prefix band competes with exact matches; popularity/rating/year break ties; dedupe by kind+title+year; status annotated (`inLibrary`, `requestedGlobally`, `releaseState`) |
| 3 | Latency | `spid` 957 ms (before-api.json) and 1.2–1.8 s in live probes; fully synchronous, blocked on TMDB/OpenLibrary | Local-first progressive: first frame TTFB 254–334 ms over public URL (`aveng` 254 ms, `dune` 285 ms, `spid` 334 ms), provider results merged ~1 s later; debounce 160 ms (overlay) / 220 ms (page) |
| 4 | Keyboard | `/` and Ctrl/Cmd-K opened the old palette | Overlay: Ctrl/Cmd-K and `/` open, focus lands in input, ↑/↓ move, Enter opens the highlighted title, Esc closes (verified live: `dune` Enter → Dune detail dialog; Esc → closed) |
| 5 | Results surface | Search page was a text list / stuck "Searching for spid…" with 0 cards (18:10 probe) | Poster-led grid + List toggle; each tile shows poster, title, `year · type · rating`, status pill (`In library` / `Requested` / `Not yet released`); hover/focus reveals one primary action (Open / Request) |
| 6 | Search page | No filters at all | 5-facet rail (Type, Genre, Decade, Rating, Availability) + Sort (Relevance, Popularity, Year, Rating, Recently added); URL reflects filters (`?q=dune&kind=movie&availability=library`), active chips with × and Clear all, count `4 results for "dune" · 2 filters`; back button restores previous filter state (verified `?q=dune&kind=movie&availability=library` → back → `?q=dune&kind=movie`, library unchecked) |
| 7 | Zero state | Blank/spinner | `No results for "zzzzqqq" in Movie` + `Try all types`; with 2 filters → explains filters and offers `Try all types` + `Clear filters`; clearing returns live results |
| 8 | Direct request | Not available from search | Request action on a missing result opens the shared request sheet with defaults pre-filled (`Request Spid` — quality profile, version, cut, destination, Confirm request); no detail page needed |
| 9 | Mobile | Old page | Same code path: 390 px filtered grid, no horizontal overflow (`scrollWidth <= innerWidth`); overlay at 390 = 366 px panel, scrolls, 13 options for `spid`, no overflow |

## Evidence
- `docs/evidence-t-bc943f85/before-api.json` — pre-change API timings/order.
- `docs/evidence-t-bc943f85/1440-search-spid.png` — desktop results, 1440.
- `docs/evidence-t-bc943f85/1440-search-dune-filtered.png` — 2 filters, chips, count, URL state.
- `docs/evidence-t-bc943f85/1440-search-list.png` — List view.
- `docs/evidence-t-bc943f85/1440-zero-result.png` — zero-result state with action.
- `docs/evidence-t-bc943f85/390-search-filtered.png` — 390 filtered grid.
- `docs/evidence-t-bc943f85/390-overlay-spid.png` — 390 overlay (shared result rows).
- `docs/evidence-t-bc943f85/ui-log.json` — DOM assertions captured with the screenshots.

## Verification commands
- `cargo test -p soh-core --lib --offline search` → 13 passed / 0 failed.
- `cargo test -p soh-server --lib --offline search` → 1 passed / 0 failed.
- `node --check assets/search-core.js assets/search-page.js assets/app.js assets/cinema.js` → clean.
- Live API (`/api/search?q=…&progressive=1&flow=…`): first frame returns local hits with `pending:true`, poll with `since` returns merged items at `revision:2`; annotations (`inLibrary`, `requestedGlobally`, `releaseState`) present.

## Not verified / limits
- Full `cargo test --workspace` not re-run (shared memory-tight container; known unrelated rustdoc failure in `subtitles.rs` from prior QA).
- Typo queries that hit many exact-title book records (`avngers`) still rank books before the movie; the correct title group is present in the first 5.
- `Dune` exact matches across kinds list the 1965 book/audiobook before the 2021 movie (same exact-title band, difference is data popularity/rating).
- Diacritic folding verified by unit test (`Amélie` → `amelie`), no live catalog item with diacritics in the sample.
