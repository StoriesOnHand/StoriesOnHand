# Top bar — independent verification (card t_53c2395a)

Verified live on the production container (`storiesonhand`, image `storiesonhand-rust:local`
= `sha256:248933b1…`, deployed from commit `8eb09cc`) at `http://192.168.50.96:18187` with a
signed-in session on 2026-12-23 18:50–18:59 CST (2026-12-24 UTC). All ten frontend assets
served live were sha256-compared to the working tree and match.

## Defect found and fixed during verification

**The overlay leaked its scroll lock on every close path.** After closing via Esc, backdrop
click or Enter → title detail, `html.soh-search-open` stayed on `<html>` and `overflow:hidden`
stayed on `<html>`/`<body>`, so the page behind the overlay could not be scrolled until the
next overlay open/close cycle. Cause: cleanup lived only in the native `<dialog>` `close`
listener, and that event did not fire in the target Chromium build (proved with a raw
`showModal(); close()` probe → 0 events after 800 ms).

Fix in `assets/cinema.js` (commit `8eb09cc`): explicit `releasePalette()` / `closePalette()`
helpers called by every close path (Esc handler, backdrop click, row activate, request flow,
media-type change, Ctrl+K toggle, account reset) plus `close`/`cancel` listeners as backup.
`index.html` bumps `cinema.js?v=6` so cached copies cannot hide the fix. `SOHSearchOverlay.close()`
goes through the same helper.

Verified live after the fix:

| Close path | dialog.open | lock class | html overflow | focus |
| --- | --- | --- | --- | --- |
| Esc | false | removed | visible | `#topbar-search` |
| backdrop click | false | removed | visible | `#topbar-search` |
| Enter → title detail | false | removed | visible | `#detail-dialog` |

## Measured top bar (live)

Bar: `position:fixed; top:0; inset 0 0 auto 0; height 56px; background rgba(11,12,15,.82);
backdrop-filter blur(18px) saturate(1.4); border-bottom 1px solid rgba(255,255,255,.067); z-index 60`.

| Viewport | bar | brand | nav | tools (queue · search · account) | overflow | bottom dock |
| --- | --- | --- | --- | --- | --- | --- |
| 1440 | 0–1430, h 56 | x 20, w 143 | x 179–1115 (5 links + More) | x 1131–1410, w 279 | 0 | hidden |
| 1024 | 0–1014, h 56 | x 20, w 143 | x 179–699 (5 links + More) | x 715–994, w 279 | 0 | hidden |
| 768 | 0–758, h 54 | x 13, w 30 | hidden | x 626–745, w 119 (queue dot only, avatar only) | 0 | visible (63 px) |
| 390 | 0–380, h 52 | x 12, w 30 | hidden | x 249–368, w 119 | 0 | visible (66 px) |

- Legacy DOM absent live: `#cine-search-trigger`, `.cine-switch`, `#app-release`,
  `#search-form`, `#search-input`, `.global-search` all return null.
- Active section: `.pnav-link.active` gets white ink, translucent fill and the accent
  underline; `aria-current="page"` set. Checked on `/` (Discover), `/library` (Library),
  `/wanted` (Wanted), `/calendar` (Calendar), `/requests` (Requests) — exactly one active each.
- Tab order (measured from the brand): brand → Discover → Library → Wanted → Calendar →
  Requests → More → Queue → Search icon → Account → main content. Closed `.pnav-more-menu`
  items (`checkVisibility() === false`) are skipped, not trapped in the order.
- Queue strip is static in the page flow (`y 352` at 1440, `position:static; z-index:auto`),
  below the 352 px hero, so it never sits under or behind the fixed bar.
- Overlay: `#topbar-search` click, Ctrl/Cmd-K and `/` all open `dialog.cine-palette` with focus
  in `#cine-palette-input`; scroll locked while open; Tab and Shift+Tab loop inside the panel;
  ArrowDown/Up move `aria-selected`; Enter opened the title detail; Esc closes; empty input
  lists recent searches (`RECENT SEARCHES & SHORTCUTS`, stored in `localStorage soh.search.recent`);
  footer shows `↑↓ move · ↵ open · esc close · ctrl k`; "See all results for “dune”" navigated
  to `/search?q=dune&kind=all`. At 390 px the panel is 366 px wide in a 380 px viewport, no
  horizontal overflow.

## Contrast (WCAG 2.x, worst-case composite of the 82 % bar over white / mid / black content)

| Text | over white | over mid | over black | min required |
| --- | --- | --- | --- | --- |
| nav link `rgb(233,235,241)` | 9.85 | 13.52 | 16.62 | 4.5 |
| nav link active (white on +9 % fill) | 8.87 | — | 16.30 | 4.5 |
| queue label `rgb(182,173,159)` | 5.29 | 7.26 | 8.93 | 4.5 |
| queue label on its pill (+4.3 % fill) | 4.61 | — | 8.24 | 4.5 |
| account name / search icon | 9.85 | 13.52 | 16.62 | 4.5 |
| overlay result title | 10.40 | — | 17.38 | 4.5 |
| overlay result meta | 5.18 | — | 8.67 | 4.5 |
| overlay footer | 7.71 | — | 12.88 | 4.5 |
| overlay input text | 17.29 (own field bg) | — | — | 4.5 |
| overlay placeholder | 6.01 (own field bg) | — | — | 4.5 |

Full numbers: `contrast.json`. Sampled rendered overlay background pixels are `rgb(13,15,22)`;
the smallest overlay label (`11px`, `rgb(124,132,148)`) measures 5.0:1 on that surface. The
worst-case table above assumes a pure-white page behind the 56 % panel; on the real dimmed
backdrop (scrim `rgba(6,7,12,.62)` + blur) the label stays above 4.5:1.

## Honest limits

- `assets/hybrid.css` still contains 87 `!important` declarations outside the top-bar /
  overlay section (page shell padding, Discover hero, card and dialog chrome fighting the
  pre-hybrid stylesheets). The top-bar component block (`hybrid.css` lines 59–251) and the
  shared search surfaces block contain **zero** `!important`. The remaining ones are a
  separate cleanup that was not part of this pass.
- Overlay catalog results paint about 1.2 s after the first keystroke on this TrueNAS host
  (220 ms debounce + `/api/search` progressive first page; "More sources loading…" resolves
  after). That latency is the search backend/query card (t_bc943f85), not this card.
- Screenshots are headless Chromium at the deployed build; the hero shows its loading
  skeleton in some frames because captures ran 1–2 s after navigation.

## Files in this evidence set

`bar-1440.png`, `bar-1024.png`, `bar-768.png`, `bar-390.png`, `overlay-results-1440.png`,
`overlay-recents-1440.png`, `overlay-390.png`, `contrast.json`
(plus the earlier `01…13` set and `EVIDENCE.json` from the first pass).
