# P1-06 verify — Free books & films covers and fallback placeholders

Card t_a61b917b · deployed 2026-12-23 23:20 CST · code commits `447982c`, `aa1f66f`, `a4316b8` (image `storiesonhand-rust:t-a61b917b-3` → `storiesonhand-rust:local`; rollback `storiesonhand-rust:before-t_a61b917b`).

## Root cause

- The /free cards pointed `<img>` straight at `https://standardebooks.org/images/covers/…`. Standard Ebooks hotlink-blocks browser image requests: the same URL returns **200** to a plain server fetch but **403** with `Sec-Fetch-Site: cross-site` / `Sec-Fetch-Dest: image` / `Referer: https://over.lagonsoul.com/`. So every Standard Ebooks cover failed to load and the poster was an empty dark box; the 8 capture-phase resource errors at 390 were those failed cover requests.
- `.free-cover-fallback` / `.poster-fallback` markup existed in the template but was only emitted when `item.cover` was missing; a present-but-403 cover rendered no fallback. The shared poster error handler removes a failed image, so the poster was left with nothing.

## Changes

- `crates/soh-core/src/free_catalog.rs`: `cover_proxy_path`, `proxy_covers`, `fetch_cover` — allow only `https://standardebooks.org/images/covers/<slug>/<sha40>/cover(@2x).jpg` and `https://archive.org/services/img/<id>`; server fetches with a 3 s connect / 10 s timeout, ≤3 MB, image/* content types only. Unit test `cover_proxy_only_allows_source_origins_and_rewrites_items`.
- `crates/soh-server/src/discover_routes.rs`: `GET /api/free-cover?u=…` (signed-in, same-origin image response, `nosniff`; disallowed URL → 400, upstream failure → 404, anonymous → 401); `free_catalog` rewrites every item cover to its proxy path and nulls non-allowed covers.
- `assets/app.js` (index `app.js?v=22`): free cards accept `/api/free-cover?` cover paths; the standard `.poster-fallback.free-cover-fallback` (icon + title) is always rendered under the cover, so a failed/missing image leaves the placeholder visible exactly like Discover; the free title sheet swaps a failed cover for a fallback icon.

## Live verification (`https://over.lagonsoul.com`, signed-in, `app.js?v=22`)

| Check | Result |
|---|---|
| 1440 `/free` (Standard Ebooks) | 12 cards, 12 `<img class="free-cover-img">`, **12 naturalWidth > 0**, 0 capture-phase error events, `overflow = 0` (`m-1440-covers.json`, `free-1440-covers.png`) |
| 390 `/free` | 12 cards, 12 images, 12 loaded after scroll, 0 error events, `overflow = 0` (`m-390-covers.json`, `free-390-covers.png`) |
| 390 `/free` with `/api/free-cover` blocked (failure simulation) | 0 broken images left, **12 visible `.poster-fallback.free-cover-fallback`** with icon + title (`m-390-fallback.json`, `free-390-fallback.png`) |
| `GET /api/free-cover?u=<standardebooks cover>` | `200 image/jpeg`, 42,420 bytes, `x-content-type-options: nosniff` |
| `GET /api/free-cover?u=https://evil.example/x.jpg` | `400` |
| `GET /api/free-cover?u=<allowed>` anonymous | `401` |
| Internet Archive source | `archive.org/services/img/…` covers proxied and return `200 image/jpeg` (6/6 sampled) |
| Gutenberg source | `cover: null` → fallback placeholder; upstream catalog was unavailable during this check (unchanged external state) |

Notes: Project Gutenberg (Gutendex) returned "This catalog is unavailable right now" during verification — an upstream outage unrelated to this change; null covers take the fallback path.

## Tests

- `cargo test -p soh-core --offline --lib free_catalog` → 5 passed / 0 failed.
- `cargo test --workspace --offline --no-fail-fast` (via `/opt/data/workspace/soh-build-tools/cargo-locked`) → 56 suites, **753 passed / 0 failed / 1 ignored**; run after the final code commit (`447982c`); later commits only touch `assets/app.js`, `assets/index.html` and evidence docs.
- `node --check assets/app.js` → ok.

## Not verified

- Real phone browser; 390 checks ran in Chromium device emulation (headless image painting is slow there, so counts were read after images finished).
- No Rust change after the workspace test run; the final two commits are asset-only.
