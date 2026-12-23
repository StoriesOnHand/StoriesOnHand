# t_f79276e2 addendum — ledger column fix, sr-only fix, request-sheet defaults

Commit `fbb76d1` on master (deployed to https://over.lagonsoul.com, container `storiesonhand`).
Live assets verified after deploy: `/assets/request-sheet.css?v=3`, `/assets/request-sheet.js?v=1`,
`/assets/hybrid.js?v=7`, `/assets/index.html` listing request-sheet css/js.

## What was found in the earlier pass that is now fixed

The first pass reported "0 spilling labels", but the Library ledger still collapsed on narrow
screens: the `overflow-wrap:anywhere` containment rule let the browser shrink the TITLE column
to one character (title button **18 px** wide at 320 px), and the `Actions` header was rendered
as visible text ("ACTIONS") without a `.sr-only` rule, spilling out of its 42 px column.

## Ledger measurements after `fbb76d1` (live, `/library`)

| viewport | table | title col | status col | actions col | title button (short / long) |
| --- | --- | --- | --- | --- | --- |
| 1440 | 1132 | 632 | 140 | 132 | 112 / 191 (fits) |
| 768 | 460 | 188 | 140 | 132 | 91 / 97 (ellipsis) |
| 390 | 346 | 208 | 96 | 42 | 112 / 168 (ellipsis) |
| 320 | 276 | 138 | 96 | 42 | 98 / 104 (ellipsis) |

`table-layout: fixed` with the title column taking the remainder; long titles truncate with
`text-overflow: ellipsis` (card option (a)); the `Actions` label is now visually hidden via a
real `.sr-only` utility. Shots: `ledger-after-1440.png`, `ledger-after-768.png`,
`ledger-after-390.png`, `ledger-after-320.png`.

## Request flow (item 3) — one sheet, ready defaults, one Confirm

`assets/request-sheet.js` overrides `showRequestOptions()` (it is a global from
`administration-ui.js`, so the override works without editing that file) and is the target of
`window.openRequestSheet` used by `hybrid.js` for the poster tile.

Walked live at 1440 with the browser kept in its own isolated session:

1. Discover poster **`Recep Ivedik 8 - Part 1: On Tab`** → hover **Request** (click 1).
2. Sheet `Request Recep Ivedik 8 - Part 1: On Tab` — defaults already selected:
   Quality profile `4K Balanced`, Version `HD`, Cut `Any cut`, Destination folder `Movies`
   (`sheet-request-recep-1440.png`; 390 and 320: `sheet-request-390.png`, `sheet-request-320.png`).
3. **Confirm request** (click 2) → toast "Request queued…", sheet closes, app lands on
   `/requests` with **Recep Ivedik 8 - Part 1: On Tab · HD** at the top of the list
   (`requests-after-confirm-1440.png`, request id 981, created 4:31 PM CST).

2 clicks from browsing to confirmed request (target ≤ 3). The same sheet is opened by the
title-detail primary `Request`, the ledger row `⋯ → Request options`, and the Requests row
`Request options` (manage mode, prefilled with current values).

Observed but **not** changed (out of scope, pre-existing): a newly created request row shows
state `NOT STARTED` with a `Start request` button because no acquisition job is attached yet;
the same is true for the other requests created earlier today (978/979/980).

## Known follow-up (not this card)

- The Profilarr/TRaSH import UI is `t_b8119df8` (native, in-app). Its assets ship in the same
  image; `/api/admin/profilarr*` needs the newer binary (commit `b0e2a3f`+).
