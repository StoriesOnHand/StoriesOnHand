# Book matching, series and audiobooks

Stories on Hand implements these features in its own worker. Chaptarr is a design
reference, not an installed service or a required metadata API. Existing
Prowlarr, download-client and reader connections remain in use.

## Native audiobook playback

Matched audiobook files can be opened in the native player using the same
title and folder permissions as reading. The player streams byte ranges,
saves each file's position to the account, and keeps older sessions from
overwriting newer progress. Embedded chapters can be opened on demand in a
supported file. It shows separate files for multipart recordings.
It does not merge editions into a playlist or synchronize an offline copy.

## Administrator preferences

Open **Settings → Quality profiles → Books & audiobooks**. EPUB is the default
book preference with PDF fallback. Audiobooks prefer M4B, then MP3 and FLAC;
standard narration is the default and abridged recordings require explicit
permission. Format order, size limits and recording preferences are editable.
Existing library files are never automatically replaced by these preferences.

For a pending book request, open **Choose a version → Edition preferences**.
An administrator can specify an ISBN and, for audio, narrator names and recording
type. Preferences belong to the individual request. Different requested editions
use different jobs, while identical compatible requests can share a job.
Active, uncertain and completed copies cannot have their edition changed through
this form. An ISBN pin must be confirmed in EPUB metadata before import.

Matching considers the requested title, author names/initials, language, validated
ISBN-10/13 equivalence and formats. A small ISBN sample for a whole work is not
mistaken for an exhaustive edition list. Conflicting ISBNs reject a pinned
edition; an unknown identifier does not become a verified match. EPUB package
titles reject sequels that merely start with the requested title.

Audiobook imports check the recording together, allowing short introduction
tracks and legitimate multiple-disc numbering. Missing/duplicate tracks or discs
are rejected when the files declare their totals. Where supplied, requested
recording duration and track count must agree. File metadata is not universally
complete: absent track totals or narrator tags cannot prove completeness or
narration independently. Narrator release-name evidence is useful but is not
audio-content recognition.

With **M4B** preferred, an administrator can opt into **Combine verified MP3 or
FLAC parts into M4B**. The Linux container uses one encoder thread and writes a new
chaptered copy with title and author tags. Track tags establish order for
multipart recordings. This runs only for a verified new import, not existing
library files. It keeps the original download and never overwrites a different
destination file. Each run is limited to 75 parts, 30 hours of audio and 30
minutes of encoding. If the recording lacks clear track order or exceeds these
limits, turn conversion off to import its original parts.

## Full series and author collections

Requesting a book series or author collection enables native catalog monitoring.
This also applies to existing reading collection requests when the schema is
initialized. The worker refreshes at most one due collection per tick, normally
every six hours, and only while acquisition is enabled. The regular download
queue continues to enforce its concurrency, validation and free-space limits.

Refreshes preserve existing requests, add newly listed members idempotently,
recheck the owner's current access/content permissions and respect blocked titles.
Account restrictions or conflicting volume numbers prevent new additions.
The collection's **View titles** panel shows monitor status and Pause/Resume.
Failures retain the old collection and back off instead of hot-looping.

Every provider page is checked within the existing 1,000-title bound. Main-volume
positions, conflicting positions and provider totals determine whether a source
catalog is verified. Extras and fractional-position novellas do not fill missing
main volumes. A complete current source catalog is not proof that an ongoing
series has ended, nor a guarantee that every future volume is already listed.
The same resolver applies to every series. It reads compilation flags on both
series entries and works, reconciles identifiers and declared edition titles,
keeps language preferences separate, and rejects competing same-language works.
It checks that one work cannot occupy two main-volume positions. A numbered
volume may contain several internal books; an explicit non-compilation series
entry is treated separately from a package of multiple series volumes.

If metadata still conflicts, a bounded public Wikidata lookup can corroborate
series authors, the selected work and numbered parts. It never chooses a rival
from popularity alone, supplies an invented work, or treats an outage as a match.
Wikidata receives only public bibliographic search text/identifiers and language,
not account names, credentials, file paths or reading history. At most three
requests are made per attempt; the result is cached. Failed corroboration keeps
the affected slots incomplete. Identical Hardcover queries share an in-flight
request and a short cache bounded to128entries/32MiB.

The preview reports missing, conflicting and placeholder positions separately,
along with page coverage, source totals and an explanation of each unresolved
condition. Unknown totals permit only observed interior-gap reporting; the
application never invents a last volume. Unique title-and-author corroboration
can repair a missing or inconsistent position, while contradictory totals remain
unverified. Unnumbered editions with strong identity evidence merge into an
existing slot; unresolved companions stay outside the main-volume request.
Diagnostic text contains counts and positions rather than unfiltered titles.

Reconciliation uses indexed exact identifier/title candidates, with at most
64 competing work records at one position. It stops on repeated catalog pages
and a 16 MiB aggregate metadata budget. Oversized or contradictory data stays
unresolved instead of triggering an exhaustive fuzzy scan or an automatic retry
loop. These checks run during the existing cached preview/periodic refresh;
they add no continuously polling task.

Design references include Readarr's separate
[edition identity model](https://github.com/Readarr/Readarr/blob/develop/src/NzbDrone.Core/Books/Model/Edition.cs),
[series membership model](https://github.com/Readarr/Readarr/blob/develop/src/NzbDrone.Core/Books/Model/SeriesBookLink.cs)
and [refresh eligibility checks](https://github.com/Readarr/Readarr/blob/develop/src/NzbDrone.Core/Books/Utilities/ShouldRefreshBook.cs).
The implementation is original Python. It preserves the established distinction
between a work, its editions and its series position, and adds explicit unresolved
diagnostics and bounded corroboration without requiring another application.

Reviewed publisher lists, including House of Night, now provide optional
provenance only. They do not choose volumes or override completeness. Tests
verify that removing the publisher records leaves the generic resolver working.
Main-volume requests use the provider's primary numbering/count. Fractional or
unnumbered companion stories are not silently used to fill missing main novels;
related-story coverage is not claimed as a complete bibliography of an author.
Fallback-provider works are connected through declared edition titles, checked
ISBNs and compatible authors. A bounded full-record batch validates search hits;
partial index documents are not treated as complete identity evidence. Existing
root work/request identities are retained across alternate titles and providers.
There is no universal complete-series metadata service: incorrect provider data
can still require correction. Hardcover metadata uses the existing connection;
no Chaptarr API or additional service is introduced.

## Verification and current limits

Tests cover identity conflicts, internal package validation, audiobook parts,
profiles, account restrictions, monitor refresh/restart behavior, repeated imports
and administrator API access. Isolated browser fixtures cover the new controls.
These checks do not prove availability of a particular provider release.
Existing video-library management is documented in [library layout](LIBRARY_LAYOUT.md).
Other reading-format conversions and listening to audio to identify a narrator
are outside this workflow. Kavita and Audiobookshelf retain
their own reader/player interfaces and sign-in.

## Personal reading shelves

Open **Watchlist → My reading shelves** to create a shelf. On a book, audiobook,
comic or illustrated series, choose **More → Save to reading shelf**. A title
can appear on several shelves. Saving and removing titles here affects only
your own lists. It never starts a request, changes a file or subscribes to new
chapters. Use the usual request or chapter controls for those actions.

Open a shelf's **Transfer shelf titles** section to save its public catalog IDs
to a file or preview a file from another installation. Import rechecks your
current access and matches the IDs already present in this server's catalog.
Search for and open a missing title here before retrying. Duplicate imports
are safe. Connector-local titles without a portable ID are counted separately.
The file contains no account name, server URL, credentials or local paths.
Each shelf holds up to 500 titles.

## Reading manager compatibility

| Documented workflow | Coverage and boundary |
| --- | --- |
| Shelfmark book discovery, edition choice, requests and library checks | Native Hardcover and Open Library discovery, ISBN and series matching, audiobook preferences, approval and queue tracking, Calibre inventory, and selected Audiobookshelf libraries. Other Shelfmark metadata providers, Hardcover shelf-to-request synchronization, IRC and Soulseek clients require additional integrations. |
| Shelfmark history and authentication | A read-only source database import maps existing members explicitly. Members can sign in through a connected media server or accept a local invitation. Calibre-Web database login and provider-based sign-in are separate workflows. |
| Suwayomi source browsing and automated chapter downloads | Built-in WEBTOON, Toonily and MangaDex adapters, chapter ranges, future chapter monitoring and CBZ delivery. Other Mihon extensions need individual native adapters or the existing connector. |
| Suwayomi library categories, backup, tracking and reading | Members can organize titles into private shelves, transfer shelves between Stories on Hand installations, and review supported title links from Mihon backups. Reading progress, arbitrary extensions and external progress-tracker synchronization remain gaps. Connected readers provide reading progress, page display and OPDS access where supported. |

Compared against the [Shelfmark feature list](https://github.com/calibrain/shelfmark#-features)
and [Suwayomi server capabilities](https://github.com/Suwayomi/Suwayomi-Server#features).

### Import requests from a Hardcover list

Connect Hardcover, then add its numeric list ID under **Settings → Import
lists** and choose **Books**. The API key needs permission to read that list.
A sync checks up to 500 list entries, deduplicates their work IDs, and adds ebook
requests under normal account, content and acquisition rules. Removing the list
keeps earlier requests. Hardcover reading-status shelves and audiobook lists
have separate format and identity requirements.
