# P1-01 / P1-02 — /help Markdown rendering and mobile viewport

Card: t_1e4f7b88 (from full QA sweep t_43dd9d4b).
Code commit: `247b46f` (on master; deployed tree `447982c` includes it).
Deployed image: `storiesonhand-rust:t_1e4f7b88` = `storiesonhand-rust:local`
sha256 `82453f1b8587adb974ad146994f78758422cf9c254efdc56bd467b0ee838bf1f`,
rolled over from commit `447982c` (BUILD_DIRTY=0, revision env `447982c`).
Rollback tag: `storiesonhand-rust:before-t_1e4f7b88`.

## Root cause

`site_extra_routes::markdown_help` split `assets/HELP.md` on `## ` headings and
escaped every body line into a single `<p>`, so bullets, numbered steps, bold,
inline code and links were emitted as literal text. The page head had no
viewport meta and no doc shell, while `assets/help.css` / `assets/help-ui.js`
already expected the full `.help-site` layout (header, intro, search,
`[data-help-article]`, `[data-help-toc]`, `#help-page-status`, `#help-page-empty`,
`[data-help-page-topics]`).

The in-app Help dialog already used `soh_core::reader_formats::help_guide`, which
renders Markdown properly; the standalone page had a second, broken renderer.

## Change

- `crates/soh-core/src/reader_formats.rs`: factored `help_guide` into
  `help_sections(source)` and added `pub fn help_page(source)`, which builds the
  complete documentation page — viewport meta, `help.css`, header/footer links,
  intro paragraph (rendered with the same inline renderer), search field,
  desktop TOC (`data-help-toc`), mobile topic picker, and one
  `<section class="help-article" id=... data-help-article><h2>…</h2>` per guide
  section using the existing `render_body` (real `<ul>/<ol>/<li>`, `<a>`, `<strong>`,
  `<code>`, `<pre><code>`).
- `crates/soh-server/src/site_extra_routes.rs`: `/help` now reads the installed
  `$DATA_DIR/HELP.md` when present, else the packaged `assets/HELP.md`
  (same precedence as `/api/help`), and renders it with `help_page`. The old
  `markdown_help` dumper is removed.
- `assets/help-ui.js`: the cached mobile topic picker ignores an empty value and
  strips a leading `#` (its dialog options are bare section ids); page links to
  `/help-assets/help-ui.js?v=2`.
- Tests: `soh-core` `packaged_help_page_renders_markdown_structure` asserts the
  real `assets/HELP.md` page has viewport, `<ul><li>`, a working `/help#sign-in`
  anchor, `data-help-article`, and zero `**`, raw `- ` bullets or `](` links.
  `soh-server` `help_and_legal_routes_negotiate_html_text_and_downloads` now
  covers viewport, `<ul>/<ol>`, `/help#` anchor, TOC hook and no raw Markdown.

## Verification (live, 2026-12-23 CST, https://over.lagonsoul.com)

- Container `storiesonhand`: revision `447982c`, `DIRTY=0`, image built from
  `447982c` (contains `247b46f`); `/health` 200; live
  `/help-assets/help-ui.js` sha256 `325460a6…` matches the deployed tree.
- `GET /help` → 200 `text/html; charset=utf-8` (91,721 bytes).
- Fetch assertions: `meta[name=viewport]` = `width=device-width,initial-scale=1`;
  `<h2>` 40, `<ul>` 6, `<ol>` 1, `<li>` 42, `<strong>` 213, `<code>` 42,
  `<pre>` 2, `<a>` 54, TOC links 40; literal `**` 0, literal `](` 0; the old
  collapsed `- **Administrators:**` paragraph is gone.
- Browser (Chromium) at 390×844 mobile: `innerWidth 390`, `documentElement.scrollWidth 390`
  (no horizontal overflow), body text 16px, desktop TOC hidden and the mobile
  topic picker shown; at 1440×900: two-column grid `260px 990px`, TOC 40 links.
- Interactions: search `subtitle` → "4 matching topics" (Languages and editions,
  Connections, Subtitles, Audiobook libraries); inline link click → `/help#sign-in`
  scrolls section to top offset 24px; mobile picker → `#subtitles` offset 24px.
- Code blocks stay inside their own box and scroll horizontally on the phone
  (no page-level overflow).

Screenshots (same directory):

- `help-1440-top.png` — desktop doc shell with TOC and rendered list
- `help-1440-subtitles.png` — section anchors and emphasis
- `help-390-top.png` — phone top, 16px body, no overflow
- `help-390-code.png` — fenced code block on the phone
- `help-390-search.png` — topic filter on the phone
