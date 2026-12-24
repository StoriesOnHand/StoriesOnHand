# Overlay fix round 2 — app-qa changes requested (card t_53c2395a)

Verified live at `https://over.lagonsoul.com` (container `storiesonhand`, image
`storiesonhand-rust:local` = `sha256:3645575a…`, asset-only derived image over binary
revision `bc943f85`; rollback tag `storiesonhand-rust:before-t-53c2395a-4`), 2026-12-23
19:15–19:35 CST. Served assets sha256-match this tree: `index.html` e16c7658…,
`hybrid.css` 834d68a3…, `ui-v2.css` 46496317…, `redesign.css` 93ab323f… (bumped to
`redesign.css?v=4`, `ui-v2.css?v=15`, `hybrid.css?v=23`).

## 1. Backdrop blur now applies (was `none`)

Root cause: `assets/redesign.css` `body.cine dialog::backdrop { backdrop-filter: none !important }`
beat the palette's `blur(9px)`, and `assets/ui-v2.css` set the dialog backdrop background with
`!important` so the palette's `rgba(6,7,12,.62)` never landed.

Changes (all without adding `!important`):
- `redesign.css`: generic `dialog::backdrop` override removed; `backdrop-filter: none !important`
  gone. Only `body.cine dialog.title-view::backdrop` keeps the warm scrim background.
- `ui-v2.css`: removed `!important` from the legacy `body.cine dialog` base chrome, the dialog
  `::backdrop` background, and the `account-menu` / `cine-queue-pop` base chrome.
- The palette component rule (`html body.hybrid .cine-palette::backdrop`, specificity 0,2,2)
  now wins on its own.

Measured live with the palette open:
- `getComputedStyle(#cine-palette,'::backdrop').backdropFilter === "blur(9px)"` (was `none`),
  background `rgba(6, 7, 12, 0.62)` (was `rgba(4,5,7,0.66)`).
- Screenshot: the Discover hero behind the overlay is blurred, not sharp (`overlay-results-1440.png`).

## 2. Palette is one token-based component, no `!important` war

- `hybrid.css` "Popover chrome" group no longer includes `.cine-palette` and has zero
  `!important`; the palette lives only in the "Search surfaces" component block (zero
  `!important`). `.cine-palette` computed on the live build: `background rgba(14, 16, 23, 0.82)`,
  `backdrop-filter blur(26px) saturate(1.4)`, `border 1px rgba(255,255,255,.08)`,
  `border-radius 16px` — the values declared at `hybrid.css` 257–268 are now the live values
  instead of dead code.
- Legacy warm-brown surfaces retired at source (`redesign.css`): `body.cine .cine-palette::backdrop`,
  and `.cine-palette-field` / `.cine-palette-footer` `background: #171512; border-color: #2f2a24`.
  The hybrid component sets them transparent with `--hx-glass-line` borders.
- Measured live: field background `rgba(0,0,0,0)` (was `rgb(23,21,18)`), footer background
  `rgba(0,0,0,0)` (was `rgb(23,21,18)`), borders `rgba(255,255,255,.08)`.
- No visual regression in popovers that shared the old `!important` block: queue popover and
  account menu still compute `rgba(18,22,31,0.56)` + `blur(18px) saturate(1.4)`.

## Re-verified (not regressed)

- 1440: bar 0–1430, h 56, nav 955 px, overflow 0. 1024: bar 0–1014, nav 539, overflow 0.
  768: bar 0–758, h 54, nav hidden (bottom dock). 390: bar 0–390, h 52, overflow 0.
- Overlay at 1440: panel 720×640 at (360, 81); focus lands in `#cine-palette-input`; typing
  "dune" renders 12 grouped rows; Esc (real key event) closes, removes the scroll lock
  (`html` overflow back to `visible`) and returns focus to `#topbar-search`.
- Overlay at 390: panel 366 px wide at x 12, no horizontal overflow, blur(9px) backdrop.
- Detail dialog backdrop still blurs (`blur(4px)`, `rgba(0,0,0,0.7)` from cinema.css); detail
  sheet renders correctly.

## `!important` counts after this pass
- `assets/hybrid.css`: 87 total (top-bar block and the whole "Search surfaces" block: 0).
- Legacy `!important` removed: `ui-v2.css` 10, `redesign.css` 2, `hybrid.css` 6 (popover chrome
  group); none added (the only added line containing the word is a code comment).

## Screenshots (`docs/evidence-t-53c2395a/round2/`)
`overlay-results-1440.png`, `overlay-recents-1440.png`, `overlay-390.png`,
`bar-1440.png`, `bar-1024.png`, `bar-768.png`, `bar-390.png`,
`queue-pop-1440.png`, `account-menu-1440.png`, `detail-1440.png`.
