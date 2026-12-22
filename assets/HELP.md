# Stories on Hand help

Find, request and organize what you read and watch. This guide covers the member
experience, first-time administration and the common reasons something needs attention.
You can also search these topics with the Help button inside the application.

## Getting started

- **Members:** open the address supplied by your administrator, sign in with your connected media server and search for a title. You do not need to configure download clients or folders.
- **Administrators:** install the application, connect your services, review quality and library folders, test an isolated destination, then deliberately enable automatic requests.
- **Trying the public demo:** its titles and accounts are fictional. Requests, downloads, delivery channels and account changes are disabled.
- Stories on Hand manages discovery, requests and acquisition. Your connected media server plays video; your connected reading app opens books and chapters.

Start with [Sign in](#sign-in), [Discover and search](#discover-and-search) or the [administrator setup checklist](#administrator-setup-checklist).

## Sign in

Use Plex, Emby or Jellyfin when your administrator has connected that server.
The administrator creates the initial local owner during installation; there is
no public account-registration form. Being a media-server administrator does not
automatically make someone a Stories on Hand administrator.

If you use several servers, link your existing sign-ins under **Settings → Your
account**. Similar names or email addresses alone do not prove ownership and will
not merge accounts. A confirmed link keeps one Stories on Hand profile for your
requests, preferences and recommendations; it does not merge the native servers.

If sign-in fails, check the server you selected and its normal credentials. Ask
your administrator to check its connection and membership sync. Keep passwords,
sign-in codes and setup links out of screenshots and support reports.

## Discover and search

Use **Card size → Compact** to fit more titles on screen. This also applies to
My library and Saved for later, and is remembered in your browser. Look under
the title on each card for its availability or request status.

Use Discover for recommendations, or type a title, author or series into the
search field. Results update as you type; choose a category to narrow the search.
Some providers finish sooner than others, so additional results may arrive later.
**Watch**, **Read** and **Listen** help you switch between the available categories.
The categories you can see depend on your account permissions.

On a desktop, use the shelf arrows. On a touchscreen, swipe sideways. **View all**
opens a longer list. **Top 50** offers the available weekly or popularity chart;
the page explains its source and whether country-specific ranking is supported.

Recommendations use your own requests and feedback. **Recommend more like this**
and **Show fewer like this** adjust your taste signals. Popular titles provide a
starting point when there is little history. Settings can disable personal
recommendations or hide titles you have already requested.

## Read a book here or on your phone

On a matched DRM-free EPUB, select **Read now → Read in Stories on Hand**.
Contents uses the publisher’s chapter titles when available. The reader shows
embedded raster illustrations, captions and lists. It does not fetch remote
images or run code from a book. **Bookmarks & notes** are private and saved per
EPUB edition. Fixed-layout and DRM-protected books still
need a compatible external reader.
Matched CBZ comics offer one-page and vertical-scroll reading. The PDF
reader renders pages locally in your browser for unprotected files up to 48 MiB.
It does not run PDF scripts or open links inside the document. CBR remains
unsupported in the built-in reader.
Your section and position are saved to your account per edition. The reader
shows reflowable text and headings, not the publisher’s full layout or artwork.
Administrators can read matched library books. Members can read files from
their own requests. An administrator can also grant a reading folder, or allow
or deny one title, under Settings → Library folders → Shared reading access.
A folder grant or a title allow never overrides that member's age limit,
category limit, or a title deny. Removing a grant or an allow signs that
member's phone reading apps out. Catalog visibility by itself does not grant
access to the underlying files.

For compatible phone apps, go to **Settings → Your account → Phone reading
apps** over HTTPS. Add a named device and enter the displayed catalog address,
device username and device password in your reader's OPDS catalog settings.
The catalog offers matched EPUBs, PDFs up to 48 MiB, and CBZ comics. Your phone
app must support the file format. Existing reading permissions still apply,
and OPDS does not sync external reading position or notes.
This only grants access to permitted EPUBs. It is not your normal password.
Each device password is shown once, expires after 90 days and can be revoked
with **Disconnect**. Serve the app behind a trusted HTTPS proxy and keep the
plain backend port off the public internet.

OPDS lets you browse and download. Reading position stays in the phone app
when you read there. Disconnecting removes future catalog and download access,
not files already saved on the phone. Existing external readers remain available
for PDF, comics and workflows the built-in reader does not yet support.

## Listening to audiobooks

Open a matched audiobook and choose **Listen now**. The built-in player can
seek within MP3, FLAC, M4A and M4B files that your browser can decode. It saves
progress per file to your account, so you can resume on another device. If a
different player has updated the same file, reopen it before saving a new
position. Open **Chapters** to jump to an embedded chapter when the file
provides one. For multipart recordings, choose the next file under **Other audio
files**. The player does not assume every file belongs to the same edition.

Use **Download this file** to listen offline in a compatible player. The
downloaded copy does not sync listening position back to Stories on Hand.

If you already use Audiobookshelf, open **Listening progress** under the
connected Audiobookshelf link and import with your own account key. For a
recording mapped to the same local files, **Use this position in Stories on
Hand** previews a copy to the native player. Multipart recordings need matching
part order and times, and are limited to 40 parts. The preview shows the part and
position. Existing native progress on any part is kept. The key is not saved
and Audiobookshelf is not changed.

## Title details

Open a cover to see its description, availability and main action. A long
description can scroll while the key details and actions remain visible. **Back**
returns to the previous title, collection or author view; **Close** returns to
browsing. The **•••** menu holds less-frequent actions and administrator tools.

**Audience** separates an official US video rating, a source classification,
and the minimum age reviewed by an administrator. Open **••• → Audience rating**
to set or clear a review. Reviews on movies, TV and anime only tighten access for
age-limited members. They do not replace official ratings or bypass rating caps.
An age-limited member cannot read an unreviewed ebook. ComicInfo labels are shown
to administrators as review evidence, not automatically treated as permission.

An administrator can use **Preview Plex handoff** to send a missing official
rating for an exactly matched movie or series. Refresh the Plex inventory if the
item isn't matched. Conflicting or locked ratings are left alone. **Download
Jellyfin rating metadata** provides a read-only NFO preview. Copy only the
desired field when editing an existing sidecar. These options do not propagate
the reviewed age or change a user's external parental controls.

For a linked Jellyfin or Emby member, save the local video limits first. Reopen
**Users & access → Content settings → Send saved rating limits** to preview one
server. The server must report a complete US rating map. The handoff only
tightens its existing ceiling and blocks unrated movies or shows as applicable.
A single server ceiling may be stricter than the two Stories on Hand caps. This
does not sync local title reviews, category or library permissions, or Plex user
restrictions. Test actual visibility or playback on the restricted profile.

- A **checkmark** means a matching copy was found in a connected library.
- **Requested** means someone has requested it; it does not guarantee a completed download.
- **Partly ready** means some requested episodes, chapters or collection members are available.
- **Open files** exposes the files available to your account. Reading-app links appear when a suitable reader is connected and you have access.

Open the title or request for its current status if a badge looks incomplete.
Library matching depends on verified identifiers, metadata and readable files;
similar-looking names alone are not reliable evidence of the same edition.

## Requests

Choose **Add to library** to request a title. A saved request may wait for
administrator approval, a suitable release or a paused acquisition engine. If
your budget is exceeded, the submission is rejected without saving a request;
submit it again once your allowance permits it. Following an existing request
does not reveal the other requester's identity.

The Requests page shows dates, progress and status. Ordinary members see shared
request availability without other people's names. Administrators can inspect
request owners and filter by user. Delegated management permissions do not expose
the administrator's private account and file controls.

**Delete request** removes your request record; it does not delete media files.
Administrator **Delete from library** is a different, confirmed file operation.
See [Deletion and blocking](#deletion-and-blocking).

## Seasons, collections and full series

For TV and anime, review the season chooser before submitting. Select the seasons
you want; specials and future seasons are separate choices when available. One
season request does not authorize unrelated seasons.

For a movie that belongs to a collection, open **Collection** to preview its
members. For books, use **Series & author** to inspect a series or an author's
catalog. Review the known and expected totals, then request the intended members.
Existing matches stay visible rather than being downloaded again unnecessarily.

Series completeness comes from provider identifiers, edition evidence and checked
catalog pages. Extras, conflicting totals, future placeholders and missing volume
positions can leave a collection incomplete. Stories on Hand reports that rather
than inventing books. A title cannot be found in every language or format if its
upstream catalog has not listed it. Monitored reading collections refresh about
every six hours while automatic requests are enabled.

## Languages and editions

Under **Settings → Your account → Language & recommendations**, set your request
language. Automatic uses your browser language. For foreign video, choose original
audio with your subtitles, audio in your language, or original plus dubbed audio
when available. Dual audio is a preference, not a promise that a publisher has
released it. Original audio with matching subtitles can be a fallback.

Administrators can review versions for an individual request. Pending book and
audiobook requests can also narrow the ISBN, narrator or recording type where
supported. Preferences cannot create a missing translation, dub or subtitle.
Burned-in subtitle language cannot be verified automatically.

## Library and reading apps

**My library** groups your requested titles and collections and shows what is
ready. Stories on Hand checks the physical files behind a media server's library;
it does not copy all your existing media into a second catalog folder.

For books and illustrated chapters, use the connected Kavita or Grimmory link.
Readers appear only when the administrator connects them. Your reading progress
and native reader sign-in belong to that application. For audiobooks, a connected
Audiobookshelf service can supply the listening library.

Automatic reader provisioning runs in the background for eligible, verified
media-server members. An administrator chooses default libraries for unrestricted
members. Clearing that selection stops new default-library grants; previously
reviewed or already materialized grants can still provision an account. Restricted
profiles need an explicit whole-library review rather than these unrestricted
defaults. Existing accounts can be linked by proving their credentials, without
resetting their password. The initial owner
is not automatically duplicated. If your reader says access is missing or pending,
ask the administrator to review the account and its whole-library grants.

## Manga, manhwa and webtoon chapters

Search the appropriate category or use **Add a series link** when a built-in
source is enabled. Supply the series or supported chapter address, open the title
and use **Browse chapters** to inspect its listing. A chapter listing is not proof
that every page can currently be downloaded.

Direct WEBTOON and Toonily support is optional and off by default for new
installations. Public source pages, required account permissions and download
rights must all allow the operation. Paid, restricted, login-only and unavailable
chapters remain blocked. A configured Suwayomi connector is a separate optional
route; neither route guarantees access through a site's restrictions.

Toonily's family mode is per account. An administrator can review **Users &
access → Content settings → Allow mature reading sources** for the individual.
Only an explicit grant changes that person's source access; it does not switch
off filtering for everyone. Permissions in an external reading app are separate.

Native chapters become ordered CBZ archives with JPEG pages and series/chapter
metadata. In your reader, choose a vertical/webtoon reading mode to scroll through
each chapter, then use its next-chapter control. If the title opens as ordinary
pages, review the reader's layout mode first. Reader versions and metadata support
vary; Stories on Hand does not control every reader setting.

## Free books and films

Open **Free books & films** for public-domain and openly licensed catalogs without
advertisements or subscriptions. Search by title or author and choose a source:
Standard Ebooks, Project Gutenberg through Gutendex, Internet Archive films or the
featured publisher list. A catalog can be large; use search and additional pages
rather than expecting every title to load at once.

Open a title to read the publisher, format, attribution and rights statement.
Supported editions offer **Add to library** after the administrator configures a
suitable destination. Otherwise, the source button opens the publisher's page.
Project Gutenberg imports check its automated-download mirror and the actual
listed EPUB rather than guessing a filename.

Copyright status differs by country. A source's public-domain declaration is not
universal legal clearance. Keep required credits and copy only material you are
permitted to download. These catalogs exclude subscription and ad-supported offers.

## Notifications and profile menu

The avatar in the top-right opens your account menu. Choose personal settings,
administrator settings if permitted, or the explicit sign-out action.

Your notification inbox works without an external delivery service. Configure
optional destinations under **Settings → Notifications**. Email addresses require
verification. Browser push requires a supported browser and permission on that
device; the public demo cannot register real delivery destinations. An installed
web app may be required by a mobile browser before it allows push.

Administrator alerts are configured separately and can contain private request
information. Choose only recipients and endpoints intended for that scope.
If delivery is unavailable, check the destination and its verification state;
repeated uncertain failures are held for review rather than resent forever.

## Administrator setup checklist

1. Install the prebuilt application and create the initial administrator in the browser guide using your private one-time setup code.
2. Open **Settings → Connections**, connect the media servers and sync their users.
3. Connect metadata catalogs, Prowlarr and at least one download client for automatic acquisition.
4. Under **Library folders**, configure category destinations and existing-library mappings. Check the mounted folders as well as their names in the UI.
5. Review quality profiles, reading formats, request approvals, budgets and language defaults.
6. Connect optional readers and review their automatic-account defaults.
7. Verify an isolated test workflow before granting writable access to an existing library.
8. Deliberately resume automatic requests when your destinations and policies are ready.

Only administrator controls can change server settings. Give members the minimum
role they need. Connecting a service does not automatically authorize replacing
existing files or changing its user permissions.

## Installation and updates

Use Docker Engine/Desktop with Compose and Linux containers. Download the public
Compose file into an empty installation directory. The default file pulls a
prebuilt AMD64 or ARM64 image; you do not compile the source.

The starter uses `latest` with `pull_policy: always` for the current public beta.
The app displays **Beta** beside its installed version. The optional `beta` tag
is reserved for experimental previews. Replace `latest` on the `image:` line
with a numbered release such as `0.2.4-beta.10` to stay on that build. Moving
channel names are not stability guarantees. Instance settings also show the
installed revision.

```sh
curl -fL https://storiesonhand.com/compose.starter.yaml -o compose.yaml
docker compose up -d
docker compose exec -T storiesonhand cat /data/setup-code.txt
```

For a new installation, open the browser guide and enter the one-time code.
The default bind is local-only. Remote access needs
HTTPS at your configured public address, usually through an HTTPS reverse proxy
with an appropriate private connection and bind address. Changing the bind alone
does not provide HTTPS; plain HTTP setup is limited to localhost/127.0.0.1.
The starter keeps app data and test imports in two Docker-managed volumes.
It shows two editable media mounts: completed downloads at `/downloads` and the library parent at `/library`. Category folders are managed inside the app.
Change the host paths and uncomment the media lines you need only after setup;
keep existing media/download sources read-only and review import destinations.
Store your installation directory and persistent storage securely. Do not place
real credentials in a public Compose file or commit them to a repository.

For updates, read the release notes, review the new image/version and preserve
your existing configuration and every existing mount. Do not replace an established
stack's named volumes or custom folders with the starter's fresh-install defaults.
Pull the chosen image and recreate the
application service. Never use a volume-deleting command as an update procedure.
The 0.2 request-variant schema is not readable by the 0.1 alpha image: do not
roll an older image onto an already migrated data volume. Create and verify any
backup you choose before maintenance; the application does not create one for you.

## Guided first launch

Open `http://localhost:18187` (or your HTTPS address) and enter the one-time
code from the command above. With the alternate host-folder Compose, the code
is also in private `data/setup-code.txt` beside the Compose file. It is never
printed to logs and stops working once you create the administrator.

The guide then walks through media-server sign-ins, download clients/catalogs,
library folders, readers/default library grants, request language and a final
review. Steps can be skipped and resumed through **Settings → Setup guide**.
Finishing does not enable acquisition: new installs remain paused until you
explicitly resume them. Other users sign in through connected media servers;
there is no public signup. Existing installations retain their accounts, settings
and mounts and are not forced through setup.

A browser-guided install keeps its administrator and encryption-key configuration
in **`data/settings.json`**, with owner-only permissions. Older and CLI installs
continue using **`config/settings.json`**. Keep the appropriate private file with
your recovery materials. The in-app database/settings backup deliberately excludes
these encryption keys. After restoring a guided-install backup into an empty data
folder, restore its original `settings.json` there **before starting the app**.
Without the original configuration, restore stops rather than creating a new
administrator over old data. Never paste setup codes, keys or passwords into chat
or commit these private files.

## Connections

- **Plex, Emby and Jellyfin:** sign-ins, membership and library identity. Use the native server address reachable by the application; the public address is what people open in their browser.
- **TMDB:** required for movie, TV and anime discovery/search; accepts an API key or API Read Access Token. The **TMDB & downloads** setup step links to [TMDB API settings](https://www.themoviedb.org/settings/api) and explains how to obtain, test and save it. Review requires connecting it or explicitly choosing to finish without video search. **Hardcover:** book metadata, series and author collections.
- **Prowlarr:** search and optional new-release feed connector. Manage indexers there; do not duplicate their credentials in Stories on Hand.
- **SABnzbd, NZBGet, qBittorrent, Transmission, Deluge and rTorrent:** download clients. Choose Usenet-first or torrent-first with the other route as fallback. Deluge connects through its Web UI; rTorrent through its XML-RPC endpoint (usually `/RPC2`).
- **Kavita and Grimmory:** reading accounts and library access. **Audiobookshelf:** authenticated audiobook sync and listening links. **OpenSubtitles:** movie and television subtitles. Gestdown is built in for supported television; Bazarr remains an optional service link.
- **Suwayomi:** optional illustrated-reading connector. Built-in public reading sources are a separate option.

Use **Connect/Edit → Test connection** before saving. Saved credentials are not
displayed again; leave a saved secret field blank to keep it. A successful
connection checks the supported API, not every possible source title or download.
If a service is behind a separate sign-in gate, a server-to-server client may
receive a login page instead of its API response; configure an appropriate
private API route while preserving that application's own access controls.

Kavita automatic invitations require the administrator to verify that the installed
reader version omits setup links from its logs. Keep that guard enabled. Connecting
an existing account does not require creating a new invitation.

## Hide unused media types

An administrator can open **Settings → Instance & diagnostics → Media types**,
or choose types during initial setup. **Movies & shows only** keeps Movies,
TV Shows and Anime. **Reading only** keeps books, audiobooks, manga, manhwa,
comics and webtoons. Select individual checkboxes for a custom combination,
then choose **Save media types**. At least one type must remain selected.

This setting applies to everyone in the instance; members cannot override it.
Unused browsing groups, reader shortcuts, Discover shelves and search filters
are hidden, and search skips unused provider families. Members see changes when
they next navigate or refresh. A reading-only setup does not require TMDB.

This controls browsing visibility, not content permissions. Administrator age
and category restrictions still apply. Existing requests, active downloads,
reader accounts, history and files are retained, and saved title links remain
usable subject to the existing access rules. Re-enable a type to restore its
browsing sections. Upgrades keep all types visible unless the administrator
has saved a selection.

## Folders and existing-library matching

Under **Settings → Library folders → Set up your library**, choose a mounted
parent and either **Scan my existing folders (read-only)** or **Create category folders for new imports**.
Review the proposed categories and paths before adding them. Existing media stays
in place. Scanning needs no write approval and new scan-only folders cannot receive imports,
be renamed or have files deleted. **Allow new imports to /library** approves the parent;
**Use selected folders for new imports** explicitly enables the selected existing destinations.
Creating new category folders also requires write approval. Unusual
folder names can be added individually below. A single folder for a category is
its default; multiple destinations need matching labels or an explicit choice.
Read [the folder setup guide](LIBRARY_LAYOUT.md#guided-folder-setup) for scan limits,
write permissions, shared libraries and container path examples.

Distinguish the physical folder on your host from the path inside each container.
Plex might see `/media/Movies` while Stories on Hand sees `/library/video/movies`;
these can be two names for the same files. Configure that pair under **Library
folders → Match existing libraries**. Identical approved paths need no translation.

Choose **Automatic** when Plex, Emby and Jellyfin share the same collection. It
checks one healthy video server and falls back if needed, avoiding duplicate
scans and caches. Choose **All servers** only for genuinely different collections.
Book and illustrated-library roots use their readable metadata for matching.

Inventory matching is read-only. New imports need a separately approved writable
destination, with the category's folder and profile configured. The same download
directory may have different paths in the download client and the application;
its mapping must resolve the actual completed file, not an unrelated empty folder.
Use mounted paths visible inside the application, not your browser PC's drive name.

If a title is missing its checkmark, check identifiers and metadata, file existence,
path mappings and **Refresh matches**. Unknown or ambiguous files stay unmatched;
renaming a catalog title alone will not prove the file's identity.

## Quality profiles, HD and 4K

Choose defaults for movies, TV and anime, or a folder-specific override. Separate
HD and 4K requests can coexist. Administrators may choose a supported profile and
folder for an individual request; ordinary members cannot override server policy.

Imported TRaSH Guide profiles begin as drafts. Review quality order, custom-format
scores, missing scores, file sizes and supported rules before activating. A draft
or unsupported rule does not silently authorize a download. Size estimates are
guidance: bitrate, duration, language tracks and the actual release affect size.
Runtime-based limits need trustworthy catalog runtime.

Reading profiles choose formats, maximum size and audiobook recording types.
Matching the work, language and edition comes before preferring a file extension.
These preferences do not convert arbitrary formats or recreate a missing edition.

## Naming and managing existing files

Configure movie, series, season, specials, daily and anime naming under **Library
folders → Folders & naming**. Fictional examples update as you edit. Saving these
settings controls new imports; it does not bulk-rename an existing library.

For an existing video, an administrator can use **Title → ••• → Organize existing
video files**. Review exact current/proposed paths and confirm the title before
applying. Checks run in the background so ordinary browsing remains usable. A
changed file, current playback, unavailable playback checks or changed permissions
can require waiting or making a new preview.

**Manage → Library tools → Bulk library** previews a whole registered folder before moving it. The preview is paged and includes every file; it does not stop at a hidden limit. A queued move copies and verifies each file, refuses to overwrite an existing destination name, and will not run while a matched file is playing. If the server restarts mid-move, verified originals are restored or finished copies are kept. Bulk import matches files in an approved downloads or staging folder to wanted items and imports one confirmed batch. The duplicate and edition report lists paths that share a provider id or ISBN, with edition and quality details. It never deletes or merges files. For an unmatched or ambiguous file, choose **Match manually**. Search for a compatible
Wanted item, including a specific TV episode, then preview its library path and
confirm the copy. The original staging file is kept. File validation and current
content permissions still apply. Changed sources or naming rules require a new
preview, and occupied destination names are never replaced. This does not rename
files in place or create new Wanted items. After an interrupted copy, check the
proposed destination before trying again. The staged source is kept.

**Review existing copy quality** measures files and requires an explicit source
quality choice where it cannot be established. Choose one copy per movie/episode
slot, inspect additional twenty-file batches and confirm the title. Adoption is
metadata-only. Monitoring stays off unless you select it and have a suitable
approved request and upgrade-enabled profile.

## Automatic requests, monitoring and upgrades

**Connections → Automatic requests** pauses or resumes new acquisition. Pausing
does not cancel an already active download. The client preference chooses which
route to try first, while matching rules and account permissions still apply.

Optional Prowlarr release monitoring checks missing requests and eligible upgrades.
Quality/score cutoffs stop unnecessary upgrade searches. Complete season and anime
packs require an unambiguous catalog episode map and a closed, fully aired season;
unsafe or incomplete matches fall back to individual episodes.

Earlier copies are kept by default. **Video file handling** offers separate opt-in
controls for verified replacement and hardlinks. Replacement validates the better
copy before retiring the earlier managed copy. Hardlinks can avoid duplicate video
data on a compatible filesystem; other layouts use checked-copy fallback. Neither
option permits modifying a seeding file's contents in place.

## Accounts, privacy and content access

Use **Users & access** to sync server members, inspect linked identities and grant
roles. Administrator status is separate from ordinary requesting. Delegated roles
can grant individual request or issue tasks without granting server administration
or exposing other people's requester names and files.

Configure visible categories and movie/TV rating limits deliberately. Unknown
ratings can remain hidden for capped accounts. Reading-source permissions and
whole-reader-library access require particular care: a reader may expose every
title in a granted library. Reader age-access improvements are currently on hold;
do not assume per-title filtering in this app automatically protects an external
reader. Review the native reader's permissions before granting a library.

## Moving EPUB reading data and importing Grimmory notes

Open a title's reading choices and expand **Move progress, notes & shelves**.
**Download EPUB reading data** exports the selected edition's saved position,
bookmarks, private notes, imported notebooks and the names of shelves containing
that title. It does not include the book, your library paths or credentials.
Store it privately. This is a per-title transfer, not a full library backup.

On the other Stories on Hand installation, choose the same EPUB edition,
select the JSON file, preview, and confirm. The EPUB must be byte-identical
(up to 128 MiB). Existing progress is kept, even if it was saved after preview.
Identical annotations and notebook text are not duplicated. Shelf memberships
are added without replacing existing shelf contents.

To find several editions automatically, open **Reading shelves → Find matching
EPUBs for reading transfers**. Select up to eight newly exported Stories on Hand
JSON bundles or Grimmory book-details JSON files. For Grimmory, also select the
original EPUBs named in those files. The browser hashes them locally. Stories
on Hand checks readable editions with the same catalog reference or title and
proposes a match only for one byte-identical EPUB. It does not upload your
EPUBs, import unknown titles, or apply changes before you confirm.
Ambiguous results and older exports without a title can still be reviewed
from the individual book.

To move several EPUB editions, preview each file with its matching book and
choose **Add to import batch**. Return to any EPUB's transfer panel and choose
**Import reviewed editions**. One batch holds up to eight editions and 512 KB
of reading data. Previews expire after ten minutes. If one edition changes or
becomes unavailable, nothing in the batch is imported. This works with reviewed
Stories on Hand bundles and Grimmory data or notebooks. It does not scan another
server or move book files.


In [Grimmory Notebook](https://grimmory.org/docs/notebook/), filter to a single
book before using **Export**. Select that Markdown file (up to 32 KB) from the
matching book's reading choices. Review the destination before confirming.
The text opens under **Bookmarks & notes → Imported notebooks**. It keeps
Grimmory's chapter headings and text without guessing positions or rendering
Markdown links.

To transfer this book's Grimmory progress or shelves, save the JSON returned by
the authenticated [Grimmory book details API](https://grimmory.org/api/operations/getbook_2/)
as a local file. In **Move progress, notes & shelves**, select that JSON as the
reading file, then expand **Import Grimmory progress or shelves** and select the
original Grimmory EPUB. Your browser hashes the file and sends the fingerprint,
section location and shelf names, not the EPUB or complete source JSON. Do not
include a credential in the JSON. A matching internal path or supported
[EPUB CFI spine reference](https://www.w3.org/dpub/IG/wiki/Task_Forces/identifiers)
resumes at the section start. An unresolved or conflicting location does not
change progress. Shelf memberships
are copied into private shelves and existing progress is kept.

To bring over a [Kavita reading list](https://wiki.kavitareader.com/guides/features/readinglists/),
export it as CBL XML or JSON. Select the destination in **Reading shelves**,
expand **Import Kavita reading lists**, and review the exact series-title
suggestions. Choose up to four lists for the selected shelf, each limited to
32 KB and 200 entries. Repeated matches are added only once. Ambiguous or unavailable
series are skipped. Shelves store titles, not an ordered list of individual
issues. Keep your original CBL for that information. A JSON list with an explicit
series start year only proposes a match when the local series year agrees.
Legacy XML volume labels are shown for review without treating them as years.

The versioned JSON format uses four fields: `format` (`storiesonhand-epub-position-v1`),
`sha256` (lowercase SHA-256 of the EPUB bytes), `chapter` (zero-based reflow section),
and `offset` (integer scroll position from 0 to 10000). It contains no book bytes,
notes, paths or credentials. Legacy position files still import. Direct sync,
Kavita reading positions, PDF page positions and comic positions are not
supported by these transfers.

## Sonarr and Radarr migration

In **Settings → Setup & services → Import from Sonarr / Radarr**, choose the old
app, enter its server address and API key, and click **Compare settings**.
Review the before and after names and select the individual settings to apply.
The old app is read-only and its address and key aren't saved.

Pause new downloads and let active jobs finish before applying naming changes.
You can also import list exclusions. They affect new requests from automatic
import lists only, never manual requests or existing files. If a Sonarr
exclusion can't be checked against a show's TVDB ID, the list skips the title
and reports why. **Import history → Undo import** leaves later naming edits
alone and removes only the exclusions and unused, unchanged profiles that
import added. Profile previews show the original quality priority and
custom-format scores. Importing a profile does not assign it or change
defaults. Profiles with unsupported rules are saved for review only.

## Importing history

**Import from Seerr** previews old requests using the old server address and API
access. Review and select verified Plex, Jellyfin or Emby account matches. A
matching name or email alone does not link people. Matched history preserves
dates and season choices and avoids repeated imports.

Include watchlists for selected accounts when Seerr returns them. A watchlist
that cannot be read in full is skipped and reported. You can also opt in to
copying the manually blocked titles available from Seerr. Those blocks affect
everyone on this Stories on Hand instance. Blocks generated from Seerr's tag
rules are not imported. If a list item is removed in Stories on Hand, repeating
the same import does not add it back. The import does not start downloads or
modify existing media.

For verified non-admin matches, optionally apply the displayed video request
rules. Movie and TV/anime limits apply in addition to local limits, and HD
and 4K can have different request and approval rules. Existing local limits,
account roles and media access stay intact. Finite imported TV/anime limits
count seasons, including one-off episode requests, and require a specific
selection with future monitoring turned off. A limit with no reset period is
shown as a lifetime limit. Historical Seerr requests do not
carry over prior quota consumption. Administrator and user-management
privileges, quota exemptions, and incomplete or unmatched rules do not
transfer. Inspect or remove imported rules for a member in **Settings →
Request policies**.

Shelfmark uses a separate local import procedure, described below. Keep old
applications and their data until you have verified your own migration. Never
share credential exports or raw private databases in a support report.

## Shelfmark history migration

This is an administrator procedure, not a remote API wizard. Make Shelfmark's
data directory readable through a read-only mount, including `users.db` and any
existing SQLite WAL/SHM sidecars. Prepare a private
mapping from verified Shelfmark user IDs to existing Stories on Hand account IDs.
For example, the fictional mapping `{"2": 7, "4": 9}` assigns history without
merging logins or granting permissions. Keep that file outside the repository.

For the standard prebuilt Compose installation, run this from the directory
containing your configured Compose file. It runs the bundled tool in a one-off
container and reuses that service's initialized `/data` volume. Replace the two
quoted host paths with your actual private source directory and mapping file;
the container user needs read access. This example uses POSIX shell continuation;
in PowerShell, adapt the host paths and run it as one command.

```sh
docker compose run --rm --no-deps --entrypoint python \
  --volume "/absolute/path/shelfmark-data:/import/shelfmark:ro" \
  --volume "/absolute/path/account-map.json:/private/shelfmark-account-map.json:ro" \
  storiesonhand scripts/import_shelfmark_history.py \
  --source-db /import/shelfmark/users.db \
  --source-instance old-reading-server \
  --data-dir /data \
  --mapping /private/shelfmark-account-map.json
```

This command previews only. Source-checkout operators can invoke the same Python
script directly when those paths and the initialized data directory are available
in that execution environment. Use the same non-secret source-instance label for
retries. Review source, matched and unmatched counts; invalid source records can
fail the import rather than produce an invalid-record count. Add
`--include-direct-downloads` if you want older download-history records too. Run
again with `--apply` only after reviewing the preview. Unverified owners remain
unassigned.

Dates, source status and reading history contribute to the matched account's
requests and recommendations. Repeated volumes share a series request; repeat
imports skip previously imported source records. No downloads start, and no
credentials, native permissions or media files are migrated. A fulfilled source
record does not prove that an entire illustrated series is present. Verify the
result before removing temporary private mapping inputs.

## Request policies and delegated roles

Under **Request policies**, select the default for members or a specific account
override. Choose whether approval is required and set each category's rolling
title allowance over a rolling period of 1–365 days (default 7). **0 means unlimited.** Movies and book collection
members count separately; television budgets count shows, not every episode.
Deleting a request does not refund its recent usage. Existing requests and
imported history keep their status. Administrators' own requests are exempt.

Approve or decline individual requests or pending collection members from Requests.
Approval still respects paused acquisition, content access and destination rules.
Under **Users & access → Delegated management**, grant only the individual request
or issue tasks a helper needs. A delegate does not receive server configuration,
private requester identity or another member's file access merely by approving work.

## Instance preferences and diagnostics

Administrators can change the instance name, welcome text, metadata language,
metadata region and bounded catalog timeout/cache preferences under **Instance &
diagnostics**. These are installation-wide settings; a member's request language
is a separate personal preference.

An optional outbound catalog proxy applies to catalog HTTP requests. Its password
is stored privately and is not displayed again. Trusted proxy networks and hop
counts should describe your actual reverse proxy, not every Internet address.
Keep the real public application URL in private installation configuration.
Misconfigured proxy trust can break sign-in or misidentify client addresses.

The version and packaged source identify the running build. **Inspect diagnostics**
shows aggregate counts and package versions without raw logs, private addresses,
paths, titles or account details. Review a report before sharing it publicly.

**Recent problems** explains what failed, what it affects and what to check next.
Red errors need a fix; yellow warnings need a check. **All history** also includes
information about verified connection changes and pausing/resuming downloads.
Use the area, importance and search filters to narrow the list. Repeated reports
are grouped with first/last-seen times and an occurrence count.

Open **Details & error reference** only when you need the technical cause or
source location. **View affected activity** opens the relevant request group;
Activity also accepts a job number such as `#42` in its search box. **Copy error
report** copies the plain explanation, next step, version and safe technical
details. The same `SOH-…` reference appears in the corresponding container log
and on-screen error so a member can give it to an administrator.

**Mark reviewed** acknowledges a report; it does not fix, retry, delete or cancel
a request. Another occurrence reopens it. Reports begin when this feature is
installed; old raw logs are not imported. The history holds at most 2,000 groups.
Entries older than 30 days are removed during reads, worker startup and hourly
worker maintenance. If app storage is unavailable, the container log records that
history could not be saved. Existing Activity messages remain available too.

Reports cover app and connection errors, searches/imports and season packs,
chapter/free-edition transfers, library refreshes, reader setup, notification
delivery, list refreshes and scheduled backup failures. They use fixed explanations
and never store raw exception messages, provider bodies, credentials, private
addresses, media titles or account names. Details may include a job number and
relative source-code file/line, not a private media path. System/Docker failures
outside the app may still require the host's logs. On phones, expand **Recent
problems**; the other settings sections can stay collapsed.

## Deletion and blocking

**Blocklists & release history** is in Settings and linked from Activity. Use
the event filter to review confirmed grabs, completed imports and failed release
attempts. History starts after the update and keeps at most 5,000 entries for
90 days. Existing jobs are not backfilled.

Choose **Block…** on a search result or **Block this release…** in history.
Confirm the preview to exclude that specific result from future grabs. This
does not hide the title, stop a submitted download or remove a file. Results
with a different provider or release ID are evaluated separately. To reverse
it, choose **Blocked releases → Unblock**. An individual job can still skip
a copy that failed previously.


- **Delete request:** remove a request record without removing library files.
- **Delete from library:** administrator-only file preview and title confirmation. Requests and taste history remain; only verified files in approved writable mounts are eligible. Download and seeding sources are protected. Unrelated artwork/files remain. **Settings → Recycle bin** controls immediate permanent deletion or retention for 1–30 days (initially seven). Retained files can be restored without overwriting an existing filename; they still use disk space until expiry. Retention also covers older copies retired by opt-in upgrades. Changing retention applies to files already retained. See [administrator deletion controls](ADMINISTRATION.md#recycle-bin-and-deletion-retention).
- **Block title:** hide or prevent the title according to the administrator's blocklist policy. This is different from deleting media while retaining recommendation signals.

After library deletion, automatic acquisition stays suppressed. An administrator
can deliberately **Resume acquisition** from the title menu and confirm the title.
Otherwise, a new member request must not silently download the deleted files again.

## Running alongside other managers

**Pause the old managers; do not delete them during testing.** Pause Sonarr/Radarr
acquisition or stop their containers before letting Stories on Hand manage the same
writable folders. Keep those applications installed with their configuration,
databases and volumes until you are satisfied with requests, imports, naming and
playback. Keep Prowlarr and any download client used by Stories on Hand running.

The starter Compose file mounts no existing media. Add any existing-library
mounts read-only while evaluating Stories on Hand beside your existing suite. File deletion and
renaming require deliberately configured writable shared-library access.

When two applications see the same physical file, deleting it removes that
library copy for both, even if their container paths look different. **Delete
request** leaves media alone; administrator **Delete from library** previews and
removes the confirmed real files. It is not an independent private copy of the
other application's library. Download/seeding sources and unrelated files remain
protected by the deletion checks.

Stories on Hand retains history and recommendation signals after its own library
deletion and suppresses its own reacquisition. It does not tell Sonarr, Radarr or
another manager to unmonitor the title. A still-running manager can reacquire a
missing monitored file. In those applications, review the title's monitoring and
their **Unmonitor Deleted Episodes** or **Unmonitor Deleted Movies** settings.
Do not assume those settings are enabled or that every deletion is detected immediately.

Deleting through another application also does not communicate an intentional
do-not-download decision to Stories on Hand. Availability changes as file and
inventory checks run; review any outstanding requests and monitoring here too.
For predictable testing, use isolated destinations or read-only existing mounts.
For shared writable libraries, choose one manager to control acquisition and
deletion for each title. Do not leave both managers racing to maintain the same files.

## Request status and troubleshooting

- **Pending approval:** an administrator must review the saved request.
- **Budget reached:** the submission was rejected, so no new request was queued. Review the allowance and submit again when permitted. A collection can use more than one title slot.
- **Queued / paused:** check whether automatic requests are enabled and whether earlier work is using the bounded download slots.
- **Searching / no matching copy:** check provider availability, title/edition, language, profile, size and enabled download routes. Use the administrator's version chooser to inspect candidates.
- **Choosing a version:** First choice is the result currently ranked highest for automatic selection. Meets profile means another eligible result. Manual choice only means the copy can be chosen explicitly but would not be grabbed automatically. Unavailable means it cannot be selected. Use that filter to see rejections and expand Other checks when shown. These results are not proof that a download or import has succeeded.
- **Downloading:** check the owned transfer in its configured client. A source may be slow or unavailable independently of the application.
- **Importing / retry import:** check completed-file paths, mounted access, destination space and file validation. Explicit import retry reuses the verified completed transfer rather than ordering another download.
- **Uncertain submission:** inspect the client and use administrator reconciliation. An ambiguous reply does not prove a failed download; automatically resubmitting could create duplicates.
- **Waiting / blocked:** inspect its message. Unsupported rules, changed approvals, permissions, destination or source access can require review.
- **Ready but not visible in a player:** check the physical destination and the media server's library scan, then refresh matching. Correct file naming does not replace a server's own rescan.

The **Activity & maintenance** page groups recent work and offers filters and
pages. Open a title in **Download activity** to see its individual jobs, last
known progress, and any estimate from the download client. On a phone, open
the Download activity section first. If the client stops responding, the
estimate is hidden and the app keeps checking. If the client repeatedly stops
listing the job, check its queue and history before retrying. Stories on Hand
does not submit another copy based on that alone. If a request changes while
work is running, the worker rechecks permissions and request identity before
publishing files.

## Connection, search and reader troubleshooting

- **A catalog is unavailable:** other completed results remain usable. Check the catalog's connection, credentials, provider availability and configured timeout. Broadening a profile cannot repair an unreachable catalog.
- **A source title is missing:** choose its category, try its full series name or a supported source link, and review account/source permissions. Another provider's record is not proof that the source page is downloadable.
- **Chapters list but do not download:** inspect the request message, current source access, enabled native source/connector, permitted pages, staging space and final writable path. Do not bypass paid/login-only restrictions or repeatedly retry an uncertain transfer.
- **A reader is missing:** connect it as an administrator and review its public address. A successful file import alone does not create a member's native reader access.
- **Reader account pending:** review default libraries, verified server membership, invitation safety and an existing-account link. Do not reset a password merely to recover access.
- **Reading is sideways/paged instead of vertical:** select the reader's webtoon/vertical layout and reopen a chapter. Verify chapter numbering and next-chapter behavior in that reader.
- **Notifications are silent:** confirm device permission, destination verification, selected events and administrator delivery-server configuration. The demo cannot send real notifications.

## Performance and safe support reports

Use one automatic video-inventory source for shared libraries, sensible refresh
intervals and the built-in caches. Searches and file work are bounded, but remote
provider delays and storage speed still matter. An idle-memory sample or small
metadata benchmark does not describe the peak cost of decoding a large chapter.
Increasing concurrency can make a busy disk or small server slower.

If you need help, include the application version, page/action, approximate time,
expected result and a redacted screenshot/message. Administrators can inspect
**Instance & diagnostics → Recent problems** for explanations, next steps and a
copyable report, or **Inspect diagnostics** for aggregate counts. Review even a
redacted report before posting it publicly.

Never include passwords, API keys, recovery codes, session cookies, invitation
links, full private URLs, raw logs/databases or another member's personal details.
Use the support options on the project's source repository. The public demo is
useful for discussing the interface without exposing your own library.

## Version and updates

The desktop navigation groups Watch, Read & listen, and Library tools into
collapsible sections. One section opens at a time; the current category opens its
section automatically. Settings stays at the bottom. Reader shortcuts appear
under Read & listen only when a reader is connected and available to your account.

My library shows its page count and total entries, with a page selector and a
visible entry range. Collections count as one entry and remain whole when paging.
Counts respect your category and content restrictions.

Missing book and audiobook covers are recovered automatically when displayed,
including imported history with combined author credits. Matching uses an exact
provider identity, verified ISBN, or title and author evidence. It does not change
your request identity or library files. Public-catalog fallback is used only for
a verified, unambiguous match. Failed images receive bounded retries; an unresolved
title keeps a readable title/author placeholder rather than a guessed cover.

Click the version beside your profile, or open **Settings → Version & updates**.
The indicator is green when your installation is current, yellow when a routine
update is available, and red when an update includes important or security fixes.
Gray means the release status is unavailable; it does not mean you are up to date.
The same status is written out on the updates page for clarity.

**Changes since your version** includes every skipped release, including security
fixes in an earlier update. **What’s new in this version** describes the release
you have installed. Earlier release notes are collapsed below it.

Release information is checked anonymously against the official project site,
at most every six hours during normal use. No account, server address, library
contents or credentials are sent. **Check now** requests a fresh check, with a
short limit to prevent repeated clicks from creating extra work. A failed check
keeps any previously known update visible. The demo uses packaged release notes
and never contacts an update service.

Only your administrator installs an update. In Dockge or your container manager,
pull the `latest` image and recreate the existing stack. Preserve your existing
configuration, data and media mounts; do not rerun initial setup. An explicitly
numbered tag stays on that build until you change it.

The app never needs access to the Docker socket and never modifies its own
container files. If an administrator configures an update helper
(`updates.command` or `SOH_UPDATE_COMMAND`, an absolute executable path), the
updates page offers **Install** with an explicit confirmation. The helper
receives the confirmed release version and is expected to install or stage it;
it is run without a shell or PATH lookup. Without a helper, container
deployments show image-pull instructions instead. **Restart app** is offered
only when a supervisor can start the process again (inside a managed container,
under `/config/settings.json`, or with `updates.allowRestart` /
`SOH_ALLOW_RESTART=1` explicitly enabled).

Automatic import metadata is off by default. When enabled through the
administrator settings API (`/api/admin/import-metadata`), acquired EPUB files
can receive embedded metadata plus a generated OPF sidecar, acquired files
can receive player sidecars (NFO and Plexmatch; artwork requires supplied image
bytes), and imported files can receive configured permission bits plus optional
uid/gid ownership. Acquired reading items with a Calibre book id can be retagged
on import when a Calibre server address and token are configured; stored tokens
are never returned by the settings API. MOBI/AZW3 files are only updated when
the optional `ebook-meta` tool is already installed. Hand-edited sidecars are
never overwritten; skipped or refused steps are recorded on the import job
instead of failing the download.

## Subtitles

For speech-to-text, connect an SRT-capable OpenAI-compatible speech server
under **Connections → Speech transcription**. Use its API base address and
an installed model that returns SRT. Open the title's **Adjust or export
subtitles** dialog, select a verified video, then expand **Transcribe speech
to subtitles**. Choose the audio track and a clip up to 120 seconds. Only the
selected audio is sent to the configured server. The SRT uses the video's
original clock, and neither the video nor existing subtitle files are changed.
Review the result before using it. This does not transcribe a whole library
automatically.

To translate a text subtitle, connect your self-hosted LibreTranslate instance
under **Connections**. Then expand **Settings → Subtitles → Translate a text
subtitle**, select a UTF-8 SRT, and choose the source and target languages.
Only caption text goes to the configured translator. Review the sample and
download a separate SRT with the original timing. Results may need editing,
and image subtitles and spoken audio must be converted to text first.

To get a subtitle already inside a video, open the title's **More** menu and
choose **Adjust or export subtitles**, then **Export an embedded text track**.
Select a verified video, find its embedded tracks and download the SRT you want.
This does not alter the video or save a sidecar to your library. Export works
with supported text streams. For a Blu-ray PGS image track, expand **PGS OCR
window**, choose a short interval (up to 16 captions), and download the
recognized text as SRT. OCR runs locally with Tesseract. The image includes
English data. Other languages require the corresponding Tesseract language
data. Cropped or multi-object cues and other image formats are not supported.
Late windows can exceed the read limit because the decoder needs earlier packets.
Try an earlier window if that happens. Review the words and timing before using
the exported subtitle.

Under **Settings → Subtitles**, use **Language profile** to choose server defaults or a
video library folder. A folder can have up to five languages. Clear its selections
and save to inherit server languages. The most specific folder applies, and a
title’s explicit preferences take precedence over folder settings.

To look for a better copy without replacing a subtitle, use **More → Find
alternate subtitles** on the movie or show. The search checks files that already
have an external subtitle in a preferred language. In **Subtitle activity**, choose
a candidate, preview its cues and save a separate SRT. The original remains in place.
Player support for picking up an alternate automatically varies; select it manually
if necessary.

For automatic checks, set **Look back for verified subtitle upgrades** to
1–30 days under **Settings → Subtitles**. The default is off. This checks
unchanged SRTs that this version downloaded automatically using a release-name
match. A different subtitle must match the actual video file hash and the
same caption type. Stories on Hand saves it as a separate `.verified.srt`
alternate, never replaces the current file, and checks that the original has
not changed before publication. Existing and manually downloaded tracks are
not eligible. Automatic search and acquisition must both be enabled. Pick the
verified track in your player if it keeps using the original.

For different languages on one movie or series, open its **More** menu and choose
**Subtitle preferences**. Use **Use folder or server defaults** to inherit the defaults
again. Automatic checks require the server-wide automatic search setting.

If a new subtitle starts in sync but drifts, open **Adjust text and timing**
and **Match two spoken lines to the video**. Enter two pairs of times in seconds,
one near the beginning and one later. Each pair records when a caption starts and
when you hear that line. Preview the adjustment before saving the new sidecar.


Choose **Media → Subtitles** from the Settings overview. The language box
includes OpenSubtitles’ full catalog. Search by language name or code, then
check up to five choices. Selected chips stay visible when you filter; removing
a chip deselects it. Choose **Save preferences** to keep your changes.
Regional choices such as Portuguese (BR) and Chinese (traditional) remain distinct.
The complete bundled list works offline; **Refresh list** updates public language
metadata without sending credentials or library information. If unavailable, the
last complete list remains usable. Other providers may support fewer languages.

Find API credentials under **Settings → Connections → Subtitles**. OpenSubtitles
and SubDL each have their own connection card. The OpenSubtitles editor links to
its API Consumers page. Keep keys out of chat and bug reports.


Administrators open **Settings → Subtitles**. Select up to five languages, choose
hearing-impaired or forced-dialogue preferences, and enable automatic checks when
ready. Acquisition must also be resumed. The feature starts off; existing video
and subtitle files are never overwritten.

Gestdown supports television with a verified TVDB identity and needs no API key.
For movies and more television results, add your own OpenSubtitles API key under
**Settings → Connections → OpenSubtitles**. Provider download limits and availability
still apply. Stories on Hand does not purchase subscriptions or bypass limits.
Searches send the title identifier, release name and a video hash to providers.

Automatic downloads require an exact hash or release-name match. A matching
embedded subtitle or existing sidecar is kept. Other identity-matched results wait
for a manual release choice; select the release you actually have, since timing
cannot be guaranteed from an episode number alone. SRT files are validated before
being added beside the video using language, forced and SDH filename flags.

From a movie or show, open **More → Find subtitles** to queue one batch of up to
20 video files. Automatic discovery continues through later batches for long
shows. **Subtitle activity** has status filters and numbered pages. Expand
**Compare subtitle releases** when a choice is needed. Search again retries a job;
Cancel stops future action for that job. Missing results retry after six hours;
repeated provider failures require review after a bounded number of attempts.

Only approved writable video folders are used. Configure folder access under
**Library folders** first. Settings changes, changed files, revoked access,
cancellation and server restart checks prevent stale work from publishing.
Downloads and seeding files remain untouched. Separate Bazarr management is not
required for these supported providers. OpenSubtitles and SubDL use your own API
keys saved under **Connections**. SubDL supports individual SRT files, including
verified episode files inside packs; forced-only results are not inferred. Its
[official API documentation](https://subdl.com/developers) describes provider limits.
Paid AI translation is not used.

For a result awaiting a manual choice, expand **Adjust text and timing**.
A positive delay displays captions later; a negative delay displays them earlier.
Only convert frame rates when you know both rates. **Preview adjusted subtitle**
downloads and validates a new SRT, then shows up to three cues before and
after. **Save reviewed subtitle** saves that cached file beside the video. The
preview expires after 15 minutes; cancel or search again to discard it. At most
20 previews are retained, each bounded to 4 MB. Existing subtitle files, video
files and provider sources are kept. In-place editing of existing sidecars and
the full Bazarr provider catalog are not supported.

In Settings → Subtitles, enable the matching-audio option to skip ordinary subtitles when a main audio track already uses that language. Forced dialogue and hearing-impaired preferences still apply. Use More → Subtitle preferences on a title for an exception, or choose Use server preferences to remove it.

Under **Compare subtitle releases → Adjust text and timing**, select a caption layout to clean up repeated spaces or wrap long lines at 32 or 42 characters. The preview shows up to three changed captions with their original text. Speaker lines and unsplittable words stay together. Save the reviewed subtitle to publish the new sidecar.

Use **Skip this release for this search** when a subtitle does not fit. This remembers the provider file for that video and language preference across rescans. Other videos and other providers are unaffected. **Restore skipped and search again** includes those files in the next search.

## Episode numbering

Administrators open a show, then **More → Episode numbering**. Choose the canonical
season. Review a catalog episode group or enter alternate season/episode numbers
and anime absolute numbers individually. Catalog group previews do not change
matching until you save the reviewed page.

An alternate season order applies to release names throughout that show. Episodes
without a reviewed alternate pair will not match pair-numbered releases until
mapped. Separate reviewed absolute numbers or daily dates can still match their
own releases. Save each episode page you need; duplicate source numbers or dates
are rejected. Daily releases require selecting the catalog air date explicitly:
one season's unique date cannot prove uniqueness across the whole show.

Folders, delivered filenames, requests and episode history retain canonical
numbers. Existing library adoption checks canonical names. Finish active work
before changing numbers, then refresh cached versions. Ambiguous ranges or files
containing multiple episodes are not silently renamed as a single episode.

## Movie cuts

For an administrator's movie request, **Request options → Movie cut** chooses an
extended, theatrical, director's or other supported edition. **Any edition** keeps
the ordinary matching behavior. A specific cut requires matching release or
filename evidence; an unlabeled release does not prove a theatrical cut. Options
lock once acquisition starts. Delivered folders and files include a Plex-style
`{edition-…}` marker so connected media servers can distinguish the selected cut.
Independent HD/4K requests remain supported; several parallel cuts within one
request are not automatically managed.

## Audiobook libraries

Choose **Listen in Stories on Hand** to play a matched audiobook. For a
recording imported together with consecutively numbered files such as
`Part 1.mp3` and `Part 2.mp3`, use the part picker or let the player advance
automatically. Multi-disc recordings use complete disc and track tags or a
consistent numbered layout such as `CD 1/Track 1.mp3`. New imports retain that
order in names such as `Disc 01 - Track 01.mp3`. Existing files are not renamed.
The next part is offered when you return after finishing a part.
If the files cannot be grouped confidently, they stay individually selectable.
**Download this file** saves the current part for offline listening. Playback
outside Stories on Hand does not sync its position back to the app.

On a private device with a secure connection, expand **Listen offline** in the
audiobook player. Save one part or all parts of a verified recording, then
bookmark **Offline audiobooks** before disconnecting. The browser can store
up to 24 parts, 256 MiB per part and 512 MiB total, subject to its storage quota.
Offline playback uses the saved file, not a live connection. After reconnecting,
open Stories on Hand and choose **Sync offline progress** in the account menu.
A more recent position from another player is never overwritten. Use **Resolve
offline progress conflicts** if you choose to keep the server positions. Remove saved
parts to free space. Signing out through the app or switching accounts clears
the browser's saved audio. While the device is disconnected, the server cannot
revoke a copy already saved there. Do not use this on a shared browser profile.

If the connection drops while the built-in player is still open, it holds the
latest unsaved position in that tab and retries when the connection returns.
A newer position on another device is never overwritten. Closing the player
or signing out discards progress that could not be saved; this is not a
background download or a replacement for saving a part offline first.


Administrators add the Audiobookshelf server address, API key and public browser
address under **Connections**, then open **Settings → Audiobooks**. Select only
the book libraries to sync. Podcasts and ebook-only items are excluded. This
integration starts off and preserves existing listening accounts and progress.

From **Settings → Audiobooks**, select **Edit metadata** on a synced book.
Preview title, subtitle, description, publisher, year or language before committing
those fields to Audiobookshelf. This does not tag or convert the audio files in
Stories on Hand. Sync books afterward to refresh the Stories on Hand catalog.

On a matched audiobook’s reader picker, choose **Listening progress** to import a
position from your own Audiobookshelf account over HTTPS. The key is used for that
request only and is not saved. Stories on Hand stores the position privately under
your account and does not write back, start playback or link listening accounts.

**Sync books now** reads paginated metadata in the background. Verified ISBN,
author/title evidence and recording preferences help match editions. A remote
catalog entry alone does not prove local availability: all declared playable
tracks must map to existing files of the declared size through approved mounts.
Excluded tracks do not count. This check does not decode the audio.
**Check folders** means the book is known but its local files were not
verified. Add an Audiobookshelf folder mapping under **Library folders → Library
matching** if the two apps use different container paths.

Matched titles can open their own Audiobookshelf item page. Users sign in to
Audiobookshelf normally; no administrator key or listening session is put in a
browser link. This does not create Audiobookshelf users, merge accounts, or copy
anyone's playback progress. Kavita and Grimmory account provisioning is unchanged.

**Rescan in Audiobookshelf** asks the selected libraries to check their existing
folders. It does not move or delete audio. Optionally enable rescans after native
audiobook imports. Automatic notices are coalesced and stop when disabled or when
the authorizing administrator loses access. A rescan request being accepted is
not the same as the remote scan finishing; sync after it completes to see new
metadata. Library work and last-sync status appear on this page.

Sync uses bounded pages, time and memory. If libraries exceed a budget, select a
smaller set; the previous index is kept. External catalogs and edition metadata
can still be incomplete. Account administration, playback/progress management,
remote metadata editing and audio conversion remain Audiobookshelf's own tools.

## Limits, license and responsible use

Stories on Hand is an early release. It does not guarantee every mature Arr
workflow, provider title, reader version, translated edition, source page or
regional chart. Read release notes and verify your own workflow before retiring
an existing application. The native engine does not dispatch requests through
Sonarr, Radarr, Seerr or Shelfmark; connected download and reading services retain
their own responsibilities.

Only access and copy material you are authorized to use. Read the application's
[responsible-use notice](/disclaimer), [license](/license) and the project's AI
assistance disclosure. The software is licensed AGPL-3.0-only, without warranty.
AI tools contribute to its code, documentation, design and some assets; that does
not replace review, testing or the operator's responsibilities.

Open **Watchlist → My reading shelves** to organize books, audiobooks and illustrated
series. On a title, use **More → Save to reading shelf**. The shelf's **Transfer
shelf titles** section previews portable list imports and counts titles available
on this server. See [personal reading shelves](READING_ENGINE.md#personal-reading-shelves).