# t_f79276e2 evidence — label containment + one-sheet request flow

Live app: https://over.lagonsoul.com (container `storiesonhand`, port 18187).
Deployed assets hash-match this working tree for `index.html`, `app.js`,
`administration-ui.js`, `hybrid.css`, `request-sheet.css`, `request-sheet.js`.

## 1. Label containment (item 2)

`docs/evidence-t-f79276e2/item2-after-audit.json` is the raw matrix: 6 routes
(`/`, `/library`, `/wanted`, `/calendar`, `/requests`, `/settings`) x 4 widths
(1440, 768, 390, 320) = 24 live states, measured with an in-page DOM probe that
compares `scrollWidth` against `clientWidth` for every visible text-bearing
element.

- Labels spilling outside their control: **0** in all 24 states.
- Page-level horizontal overflow: **0** (`documentElement.scrollWidth == innerWidth`).
- Remaining `scrollWidth > clientWidth` hits (120) are all `text-overflow: ellipsis`
  truncations inside the Library data table (title/sub lines) — the card's
  option (a): one line, ellipsis, no spill.
- Visible page-level primaries: at most **one** per screen
  (`New request` on Library, `Search all missing` on Wanted).

Screenshots: `labels-1440-library.png`, `labels-768-library.png`,
`labels-390-library.png`, `labels-320-library.png`, `labels-390-wanted.png`,
`labels-390-discover.png`.

CSS that does this: the `Label containment` block at the end of
`assets/hybrid.css`. Selectors are written as `html body.hybrid :is(...)` so they
outrank the component rules that set `white-space:nowrap` on the same elements.

## 2. Request flow (item 3)

3 clicks, walked live on desktop and phone:

1. Poster tile in Discover/Search -> title detail.
2. `Request` -> the single sheet: `Request Proxies`, "Defaults are filled in.
   Change anything you like, then confirm." with Quality profile (4K Balanced),
   Version (HD), Cut (Any cut), Destination folder (Movies).
3. `Confirm request` -> toast "Request queued. Stories on Hand will search your
   providers and choose a matching copy." and the request appears immediately at
   the top of `/requests`: `Proxies · HD — REQUESTED BY TECHFATHER — Requested
   Dec 23, 2026, 4:20 PM CST`.

Then the same sheet was re-opened (not confirmed) on a different title for the
phone shot: `flow-2-request-sheet-1440.png`, `flow-2-request-sheet-390.png`;
`flow-1-requests-after-confirm-1440.png` shows the result list. Sheet probe at
390 and 320: 0 spilling labels, single submit button (`Confirm request`).

Note: the walkthrough left one real request behind — `Proxies` (2026) in the
Requests list.
