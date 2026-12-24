# Title detail status/release coherence — t_9faaa608

Date: 2026-12-23 CST. Deployed commit `6988f95` as asset-only derived image
`storiesonhand-rust:t-9faaa608` (sha256 `c01e3ab6…`) tagged
`storiesonhand-rust:local`; rollback tag `storiesonhand-rust:before-t_9faaa608`.
Production container `storiesonhand` recreated healthy; `/api/version`
revision `6988f95`, dirty false; live asset sha256 match for `app.js`,
`hybrid.css`, `index.html`.

## What changed

- **One status model.** Title detail computes status once: eyebrow chip is the
  source (`In library` or `Requested`, never `Requested` for an in-library
  title) and the Status fact is the stage (`Ready` / `Partly ready` or the
  request state). A fully-ready TV title now has the `Open files` primary
  action instead of `Manage request`.
- **One release block.** Removed the right-column `Released` fact so release
  information appears only in the `RELEASE` card. The release card now uses
  the shared `formatReleaseText` formatting (`Feb 12, 2027`, `Jan 1, 2011`) for
  the status line and any date rows, drops date rows that duplicate the status
  date, and omits `Minimum availability` for books/reading kinds.
- **TV season pluralization.** `1 seasons` → `1 season`.
- **Dialog height fits content.** On desktop (>760 px), the hybrid title
  drawer uses `height: auto` with a max-height equal to the viewport minus
  24 px; `.hx-detail` grows with content instead of stretching to `100dvh`,
  so short details no longer leave dead space and the footer chips are not
  clipped. Long details still scroll inside the capped height.

## Live verification (1440×900, signed in)

Einstein (TV, `/api/catalog/5440`):
- chip `In library`; facts `Status: Ready`, `Destination: TV Shows`,
  `Language: English`; primary `Open files`; facts line `2027 · 1 season`
- RELEASE card text: `Unreleased · Releases in 50 days (Feb 12, 2027)` and
  `Minimum availability: Announced · US` (one release block, one date format)
- dialog height 876 px (content taller than viewport, scrolls), no full-height
  dead space
- screenshot `after-einstein-tv-1440.png`

Shatter Me (book, `/api/catalog/63`):
- chip `In library`; facts `Status: Ready`, `Destination: Books`,
  `Language: English`; primary `Open files`; facts line `2011`
- RELEASE card text: `Released · Released Jan 1, 2011` (no duplicate
  publication-date row, no `Minimum availability` line)
- dialog height 644 px; footer bottom 615 px — whole dialog fits content and
  footer chips (`Books`, `English`) are visible, not clipped
- screenshot `after-shatter-me-book-1440.png`

Evidence: `docs/evidence-t_9faaa608/after-*.png`. No server schema or data
change; existing services and data untouched.
