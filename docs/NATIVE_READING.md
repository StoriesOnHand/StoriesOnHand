# Built-in reading sources

An administrator can enable WEBTOON, Toonily and MangaDex under
**Settings → Connections → Built-in reading sources**. They require no separate
download service. Existing Suwayomi integrations and active connector jobs are
preserved. Native adapters are off by default; enabling one does not retire a
working connector or prove that a website permits access from your installation.

Enabled sources participate in illustrated search. **Search → Add a series link**
accepts an English WEBTOON series or chapter address, a Toonily series address,
or a MangaDex title address. The server normalizes the address to a fixed source and verifies its
canonical series identity. The link dialog checks metadata only; an ordinary
request is still required before acquisition. Source availability, personal
content settings, approval requirements and request budgets remain enforced.

Toonily's native adapter requires the individual mature-reading grant, including
for direct links and background downloads. This conservative rule does not infer
a safe audience from the website's public page. It never changes a site-wide
family switch or another user's preferences. Age-limited reading titles still
require the usual administrator audience review. Mature connector results are
also marked so another member cannot open their cached record without the grant.
The native adapter sends Toonily's non-authentication catalog preference only
with that caller's grant and only to the exact source host. It never forwards
the preference to image CDNs or another source.

For MangaDex, select **Use smaller MangaDex images** to download the publisher’s
bandwidth-saving edition for future chapters. Leave it unchecked for original
images. Stories on Hand checks the current series rating, English translation
and page count before fetching images. A missing or duplicate page stops the
import. Changing image quality applies to new downloads and preserves existing
CBZ files. [MangaDex API](https://api.mangadex.org/docs/)

## Choose which chapters to monitor

Open a series and choose **Browse chapters**. Select **Monitor all chapters**
to follow the whole series, or expand **Choose a chapter range**. Enter the
same number twice for a single chapter. Fractional chapters such as 12.5 are
supported. Add more ranges from this screen at any time. Each person's
selection is private. A shared chapter downloads once when request settings
match. Approval and paused acquisition apply as they do to other requests.

## Chapters and files

Public chapter lists are checked incrementally, with bounded pagination and
canonical series/episode identities. Ongoing or unknown source totals remain
monitored; finishing the visible page does not declare an entire series complete.
Desktop and mobile English WEBTOON links, Canvas cards, relative chapter links
and same-series pagination are normalized to the existing canonical identity.
An explicitly marked current page must match the requested page; conflicting
episode identities and repeated earlier pages stop the catalog check.
Older Toonily `/webtoon/` links normalize to `/serie/`; its public chapter-list
POST, fractional chapter numbers and standard lazy-image attributes are supported.
Canonical metadata may use `og:url` or the page's canonical link. These variations
do not relax the fixed source/CDN hosts or create a new identity for existing links.
The adapter does not automate a browser challenge, sign in to a source, bypass
payment/age gates or obtain restricted chapters. Unsupported layouts, hosts,
paywalls, access denial and incomplete lists stop publication for review.

Only approved HTTPS origins and source image hosts are fetched. Redirects, byte
counts, image counts, dimensions, decoded pixels and transfer times are bounded.
Original JPEGs retain their quality; other supported static images use the checked
high-quality JPEG encoder. Each chapter becomes one CBZ with ComicInfo/source
metadata. Existing compact-page processing provides screen-width reading without
inflating archives into PNGs. Readers keep their own chapter/scroll controls.

Images must fully decode before their original bytes are retained. Page planning
rejects extreme dimensions or aggregate work before encoding; current limits are
sixteen million pixels per image, 512 million per chapter and two thousand output
pages. Processing has cancellation/deadline checks and serialized codec work to
bound memory. Unsupported oversized content waits for review rather than being
silently downscaled or partially published.

Transfers use private temporary staging and the normal approved-root import
guards. A complete archive is validated before a no-overwrite publication.
Existing canonical-source chapters and already published native targets are
recognized; title/number guesses alone do not establish a match. Restarted public
GET transfers recover without resubmitting an external client download. Unrelated
files, download sources and reading history are preserved.

## Compatibility evidence and limits

Fictional HTML and generated images exercise search, parent/episode identity,
pagination, mature permissions, restricted pages, JPEG output, safe import and
existing-file recognition. Additional original primary-page-shaped fixtures cover
mobile/Canvas links, multiple chapter pages, disabled pagination, source challenges,
legacy Toonily routes, canonical-link metadata and lazy images through complete
JPEG/archive generation. Hidden inactive gate templates are distinct from active
access gates; an active gate stops access without another request or fallback.
A read-only WEBTOON metadata check verified a series,
paginated chapter references and a public chapter image list; no image files were
downloaded for that check. A server-side Toonily metadata check verified title
search, canonical series identity, 103 accessible chapter references and seven
image references from one public chapter. These are accessible references, not a
claim that the source's entire series is complete. No image files were downloaded.
An automated client on another machine received HTTP 403 while browser access
worked; availability can differ by client and installation. Denials remain
reported as unavailable, with the existing connector retained.

A separately authorized, isolated acceptance run downloaded two public chapters
from each of WEBTOON and Toonily through the real archive/import pipeline. All four
archives passed CRC, full JPEG decode, source identity and row-continuity checks.
Repeating them recognized the existing verified copy without a fetch or overwrite.
The existing connector path also fetched and imported cached and uncached
chapters from both sources. A longer 66-image chapter verified the bounded
512-million-pixel processing budget inside a one-CPU, 1 GB container. Test files
were removed; existing library files were not changed. This
is bounded compatibility evidence, not a guarantee for every chapter or future
website layout. Routine automated tests remain fictional and offline.

The current search path, per-request catalog preference and public chapter-list
endpoint were checked against the
[source protocol reference](https://github.com/keiyoushi/extensions-source/blob/main/src/en/toonily/src/eu/kanade/tachiyomi/extension/en/toonily/Toonily.kt).
The adapter is original Python; no Kotlin implementation was copied.

Only the documented public layouts and fixed image hosts are supported. Do not
disable access controls or add unrestricted outbound host matching to work around
an inaccessible source. Source permission and operator acceptance remain separate
from automated tests. Download only material you have permission to copy.

### Switch a Suwayomi series to a built-in source

On the existing series, open its administrator menu and select **Review built-in source**. Stories on Hand checks the publisher address reported by Suwayomi, the current chapter lists, and the chapter history in this library. Review the publisher title and last protected chapter. Type the existing series title and select **Switch future chapters** to confirm. The review expires after ten minutes.

This switch covers future chapters only. The same library entry keeps its requests, chapter history and files. Chapters listed at review time and numbers at or below the displayed cutoff are skipped. Older gaps need separate handling. If a separate native catalog record exists, an active chapter job is unfinished, or the source identity cannot be verified, the current series keeps using its connector. A disabled native source pauses its chapter checks.

### Bring titles from a Mihon or Suwayomi backup

Open a Stories on Hand reading shelf and choose **Bring titles from Mihon or
Suwayomi**. Your browser reads the compressed backup and extracts supported
publisher addresses. Review each title. The app checks current content rules
and can verify an unfamiliar address against its enabled built-in source. The
backup file and its private notes, preferences, and progress stay in the
browser. Adding a shelf entry does not create a request.

Imports cover supported MangaDex, Toonily and English WEBTOON addresses with a
known origin. Entries from other extensions need manual review. The feature
uses public backup field definitions from the
[Mihon project](https://github.com/mihonapp/mihon).
