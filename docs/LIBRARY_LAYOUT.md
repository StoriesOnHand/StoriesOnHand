# Library folders and existing files

Plex, Emby, Jellyfin and Stories on Hand can use the same media folders. A
folder mapping translates container paths; it does not create another library,
copy files or move your collection.

## Guided folder setup

Open **Settings → Library folders → Set up your library**. On phones, open that
section's dropdown first. Choose an available mounted parent, then:

- **Scan my existing folders (read-only)** recognizes names such as Movies,
  films, TV, Books, ebooks, Manga and Kids/Movies. Review the proposed mappings,
  uncheck anything you do not want, then choose **Add selected libraries for
  scanning**. This needs no write approval and does not move or modify files.
  Newly registered scan-only folders are protected from imports, renaming and
  deletion. Rescanning an existing import destination preserves its saved role.
- **Create category folders for new imports** previews standard subfolders. Use
  the visible **Allow new imports to /library** button if needed, then **Create
  selected libraries**. Approval keeps your preview and selections.

To use existing folders for future downloads, approve the writable library parent,
then choose **Use selected folders for new imports** in the existing-folder
preview. This is separate from scanning. Only selected folders are promoted;
parent approval alone does not remove their scan-only protection. These folders
must have an approved writable library view. Existing media stays in place, but
administrator file operations can subsequently affect matched older files after
preview and deliberate confirmation. A deletion is not restricted to SOH downloads.

The scan checks directory names only, to three levels, with limits of 1,000
entries, 60 recognized folders and two seconds of scan work. Large or unusual
layouts may need individual folder entries below the guide. Linked directories
are skipped; mount them explicitly instead. A preview expires after 15 minutes.

Creating folders or registering writable import destinations requires an approved
library mount. **New downloads · separate from scanning** controls isolated testing versus connected
libraries; changing write access requires paused requests and no active transfers
or library file operations. The app checks mounts and permissions rather than
changing their ownership. A read-only existing-media view needs the same physical
folders mounted in the approved writable library view before it can be a destination.

An exact library label or explicit request override wins among import-enabled folders.
Scan-only folders remain available to matching without competing for import routing. When a category has
only one import-enabled folder, that folder is its default, including aliases such as
films and regional catalog labels. Its quality override is retained. Multiple
possible folders require a matching label or explicit selection; the app does not
guess where a title belongs. Adding a folder is separate from translating your
media server's container paths under **Match existing libraries**.

Upgrades preserve existing Compose mounts, folder mappings and import mode. The
guide does not silently enable shared-library writes or replace your setup.

For example, a movie can be the same physical file at both of these addresses:

| Application | Example path |
| --- | --- |
| Plex | `/media/Movies/Example (2024)/Example (2024).mkv` |
| Stories on Hand | `/library/video/movies/Example (2024)/Example (2024).mkv` |

Under **Settings → Library folders → Match existing libraries**, map `/media/Movies`
to `/library/video/movies`. If both applications already use the identical path
and it is inside an approved SOH mount, no translation is required. Windows Plex
paths can also map to Linux container paths.

The destination for **new downloads** is a separate setting: choose the approved
category folder and its quality profile. Existing matching is read-only; importing
new media requires deliberately enabled writable library mounts. Mapping a folder
does not grant write access. Download and seeding paths remain protected.

## Route new video imports by TMDB tags

Under **Settings → Library folders**, open **Automatic routing by catalog
tags** when adding or editing a writable movie, TV or anime folder. Use the
codes from a title’s **Catalog tags** panel. Genre, origin country, production
country, TMDB original language, spoken language and keyword are separate
fields. For example, `genre:878` is science fiction for movies and
`genre:10765` is sci-fi and fantasy for TV.

All listed tags must match. The folder with the most matching rules wins. If two
folders tie, or nothing matches and there is no clear normal folder, the app
waits for an administrator instead of guessing. An explicitly selected folder
takes precedence. Scan-only folders do not participate and existing files
are not moved.

## Missing movie or show results

TMDB supplies movie, TV and anime search/discovery. In **Settings → Connections →
TMDB**, save either a TMDB API key or API Read Access Token, then test the connection.
The app distinguishes missing/rejected credentials, rate limits and unreachable
catalogs. Keep credentials out of shared problem reports.

Existing video availability separately uses a connected Plex, Emby or Jellyfin
server, provider IDs and real file paths. Registering a folder does not turn file
names into verified video identities or populate an entire server into request
history. Configure the media-server connection and matching path mappings, then
refresh matches. Local reading metadata can be scanned without TMDB.

## One library, several servers

Automatic library matching reads one healthy media server and falls back if that
server is unavailable. This avoids fetching and keeping three copies of identical
library metadata. Select an individual server if it is authoritative, or **All
servers** if the servers contain different collections.

Plex uses verified server identity, checked TMDB GUIDs, episode numbers and actual
media-part paths. Emby/Jellyfin use provider IDs and real episode paths. A similar
title, a show folder or an empty season directory is insufficient evidence.
An incomplete or failed refresh retains the previous snapshot. Changing a mapping
invalidates its old cached paths; it does not change any media file.

Book matching reads bounded ISBN, author and series metadata from the selected
reading folders. No viewing/listening progress or other users' records are imported.

For an existing **Calibre** library, add the folder containing `metadata.db` as a
**Books** reading folder. A read-only mount is sufficient. The next inventory scan
matches books by ISBN or by title and author, and checks which EPUB, PDF, AZW,
AZW3, MOBI, FB2 and KEPUB files are present. Loose EPUBs in the folder still use
their embedded metadata. If the catalog is mid-update or unreadable, the app
keeps the last complete inventory and retries on its next scan. This connection
provides inventory only. Continue to edit Calibre metadata in Calibre.

## Organize or manage existing copies

In **Settings → Library folders → Change profiles for several folders**, select
video folders and choose a compatible profile or **Use each category’s default**.
Preview shows the current and proposed setting for every folder. Confirm the
number of changes to apply them together. A folder can switch from following a
default to an explicit override even when both use the same profile today.
This updates quality preferences for future decisions and preserves each
folder’s path, files and scan-only setting.

Administrators can open a video title's **More → Organize existing video files**
action. Filename changes require a background preview and the exact title as
confirmation. The preview includes paired subtitles. Existing target names,
symbolic links, unapproved folders, changed files, active playback and concurrent
downloads cause refusal. Work is serialized, and interrupted operations have a
durable recovery journal. History, request identities and recommendation signals
are preserved.

An existing copy's source quality is not inferred from resolution alone. Review
the measurements and suggested filename quality before adopting an upgrade
baseline. Adoption is metadata-only, requires an approved request and exact title
confirmation, and leaves monitoring off unless explicitly selected.

**Replace earlier SOH copies** and **Prefer hardlinks** are separate, optional
policies under Video file handling. Replacement validates the new copy before
retiring verified earlier managed files; it does not remove download sources.
Hardlinks can avoid a duplicate video data copy when filesystem layout and source
permissions permit them. Other layouts use validated-copy fallback. Neither
setting permits editing seeding-file contents in place.

## Resource behavior

Inventory refresh is periodic, paginated and bounded. Background organization
has one worker and at most four queued operations; previews cover at most twenty
files per batch. File hashes stream through a small buffer. Browsing and status
requests do not wait for a long file hash. Large libraries and remote storage
still affect the time needed for a complete verification.

Run `python scripts/benchmark_resources.py --items 5000` to measure a disposable,
offline metadata workload on your machine. It reports process memory, CPU time,
inventory/cache timings and local response times, then removes its fictional
files. It never scans a real library or measures provider latency/video encoding.

### Local video metadata

In **Settings → Libraries → Video file handling**, enable **Write NFO metadata for new movies and single episodes** to create a small XML file alongside each newly imported video, using the same filename stem. The option starts off. Jellyfin and Kodi can read local NFO metadata. Movie files can include their TMDB identifier. Episode files include the show name, season and episode number.

Existing videos, existing NFO files and combined multi-episode files are skipped. If a metadata write fails, the video can still import. Check the admin diagnostics for the affected operation. An interrupted import can leave a video without its optional NFO.

## Preview a library move

In **Settings → Library folders**, open **Preview a library move** and choose two
registered folders for the same media type. The preview checks file counts, size,
destination space, conflicting paths and approved write access. It skips linked
or special entries and marks capped results as partial. This is a read-only
check. Existing files, library mappings and future import destinations stay as
configured until you change them separately.

### Move an existing video title

Open a movie or show, then choose **More → Move video files**. Select an approved
library folder, review the files, and confirm the title. Each batch keeps
filenames and moves verified matching sidecars. Across filesystems, the app
copies and reads back each file before removing the original names. The
destination needs free space for the copies. Existing targets are never
overwritten. Update future
import routing separately when a title should keep receiving files in its new
folder. The destination must already be mounted where the media server can scan
it. Playback and active imports are checked before file changes.
