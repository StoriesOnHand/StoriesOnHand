<p align="center"><img src="storiesonhand_web/static/stories-brand.svg#mark" alt="Stories on Hand" width="240"></p>

# One place for reading and watching

**Stories on Hand** brings reading and watching into one self-hosted application.

**Need help?** Read the [complete help guide](docs/HELP.md) or use the
[searchable online guide](https://storiesonhand.com/help). The floating **? Help**
button opens a guide inside the app, with topics for the page you are using.
Settings pages and the title menu also link directly to relevant help.

Stories on Hand is a self-hosted application for discovering, requesting and organizing
movies, TV, anime, books, audiobooks, manga, manhwa, comics and webtoons. It brings
personal recommendations, shared request status and native acquisition into one
interface, with a simple member experience and separate administrator controls.

**Status: early public release.** Stories on Hand is under active development and can
run alongside an existing media suite. It is not yet a complete replacement
for every workflow in Seerr, Shelfmark, Sonarr or Radarr. Keep those applications
until you have tested the paths you rely on. Review the documented limitations
before enabling acquisition against your libraries.

**Testing alongside your current suite:** pause Sonarr/Radarr acquisition or stop
their containers before Stories on Hand manages the same writable libraries.
**Keep the old applications installed, with their configuration, databases and
volumes, until you are satisfied with your own testing. Do not uninstall or delete
them just because Stories on Hand starts.** Keep Prowlarr and any download clients
that Stories on Hand uses available. Verify requests, imports, naming and playback
before deciding to retire the old managers.

**AI assistance:** AI tools contribute to this project's code, documentation,
design and some visual assets. Read the [AI disclosure](AI_DISCLOSURE.md).

![Discover on desktop](docs/images/discover-desktop.png)

## What it does

- One search and discovery surface for nine watching and reading categories.
- A [Free books & films catalog](docs/FREE_SOURCES.md) searches public-domain and
  openly licensed books and films, with no ads or subscriptions. Supported
  publisher editions can be requested directly into configured library folders.
- Personal recommendations from each account's own requests and feedback.
- Plex, Emby and Jellyfin sign-in, with explicit account linking and role controls.
- Automatic [Kavita and Grimmory reader accounts](docs/READER_ACCOUNTS.md), with
  administrator-selected libraries, existing-account proof and private sign-ins.
- Shared “Requested” markers without disclosing requester identities to members.
  Administrators can inspect request owners and filter by user.
- Existing-library matching and separate full/partial availability indicators.
  Guided setup recognizes existing category folders or previews new category
  folders before creating them, preserving existing files and quality overrides.
  Native Plex, Emby and Jellyfin inventory uses provider IDs and real files.
  [Folder mapping](docs/LIBRARY_LAYOUT.md) supports identical paths, translated
  container paths and a single healthy source with fallback to reduce scanning.
- Native release selection, Prowlarr search connector, Usenet/torrent preference,
  bounded download jobs, validation and explicitly enabled shared-library imports.
- Optional [new-release monitoring](docs/RELEASE_MONITORING.md) through Prowlarr for missing requests; no duplicate grabs of completed library copies.
- [Request approvals and seven-day budgets](docs/REQUEST_POLICIES.md), with
  transactional collection limits and administrator decisions.
- Opt-in [native video upgrades, runtime size definitions and season/anime packs](docs/VIDEO_POLICIES.md).
  Earlier copies are kept by default; verified replacement and video hardlinks
  are separate administrator choices. Existing qualities and filenames have a
  background review workflow before management is enabled.
- Independent HD/4K requests, administrator folder/profile overrides and
  [delegated request/issue permissions](docs/ADMINISTRATION.md).
- Personal language preferences, original/dual audio preferences and subtitle checks.
- Book series and author collections, chapter browsing and monitored partial series.
- Optional [built-in public reading sources](docs/NATIVE_READING.md), with native
  chapter archives, checked JPEG pages and no-overwrite library delivery. Direct
  source access is subject to website restrictions; existing connectors are kept.
- Book edition matching uses checked ISBNs, author evidence and internal EPUB
  metadata. Administrator reading profiles prefer EPUB or chaptered M4B with
  configurable formats, size limits and audiobook recording types. Individual
  pending requests can specify an ISBN or narrator without changing other users.
- Requested book series and author collections refresh in the native worker
  every six hours while acquisition is enabled. Missing and newly listed titles
  retain the request owner's content restrictions; monitoring can be paused.
  Incomplete or contradictory source metadata never proves a complete series.
- Series matching uses general edition/identifier reconciliation, both collection
  flags and optional bounded Wikidata corroboration for ambiguous volume slots.
  It works without title-specific publisher records; unannounced volumes and
  incomplete or contradictory metadata remain explicitly unresolved.
- Manhwa and webtoon source strips become ordinary CBZ pages, preferring quiet
  panel gutters, retaining full resolution and using quality-checked JPEG pages
  instead of large lossless PNGs. Existing JPEG pages are copied without another
  encoding pass; page boundaries and all image rows are retained. Artwork with
  no gutter may require a cut through a panel; no rows are discarded.
- Separate movie/TV/anime profiles, folder overrides and
  [reviewed TRaSH Guide imports](docs/CUSTOM_FORMATS.md) with native custom-format scoring.
- Administrator [movie/episode naming](docs/MEDIA_NAMING.md), season/specials
  folders, measured metadata tokens and live fictional previews. New imports
  keep subtitle pairs and never rename existing libraries or seeding sources.
- Administrator [library removal](docs/LIBRARY_REMOVAL.md) with a file preview,
  title confirmation and no-overwrite path checks. Requests and taste history
  remain; automatic acquisition stays off until explicitly resumed.
- Administrator Seerr history preview/import with verified account matches,
  preserved dates/seasons, repeat-import protection and no automatic downloads.
- Desktop carousel controls, touch swiping, glass buttons and responsive settings.
  The compact SH sidebar mark reveals a matching horizontal Stories on Hand logo
  when navigation expands, with keyboard and reduced-motion support.
- Show requests with individual season choices, optional specials, per-season
  library status and durable monitoring that preserves each member's selection.
- Movie collection previews, poster galleries, back navigation, trailers and cast.
- Private watchlists, owner-scoped issue reports and replies, administrator title
  blocking, account access controls and native job/maintenance visibility.
- [Private notifications](docs/NOTIFICATIONS.md), verified email and optional
  browser push/chat delivery, with separate administrator alert destinations.
- Encrypted instance preferences, catalog defaults, trusted-proxy controls,
  bounded diagnostics and installed-version information.
- Administrator problem history with plain-language explanations, effects and
  next steps, grouped repeats, filters and copyable references. Optional technical
  details omit raw messages, credentials and private service/media paths.
- [Filtered video discovery, episode browsing, cast filmographies and optional
  Plex watchlist sync](docs/VIDEO_DISCOVERY.md), with ordinary content permissions
  and request policies enforced.
- Activity groups episodes and chapters by title, with status/media filters,
  title search and ten-title pages. Completed jobs are hidden from the default view.
- Focused title sheets keep reading/requesting and collections visible; reporting,
  recommendation feedback and administrator tools live in a compact More menu.
- Optional reader shortcuts for Kavita, Grimmory and Audiobookshelf. Validated
  Grimmory inventory records can open a book or an ordered chapter list directly.
  Each reader retains its own sign-in and access controls; no administrator
  credentials are passed to a reader. Stories on Hand has no public account signup:
  members sign in through connected Plex, Emby or Jellyfin accounts.

![Shared request status](docs/images/requests-desktop.png)

<table><tr><td width="35%"><img src="docs/images/discover-phone.png" alt="Phone discovery"></td><td><img src="docs/images/account-settings.png" alt="Personal language and recommendation settings"></td></tr></table>

<p><img src="docs/images/account-menu.png" alt="Settings, role-based administration and explicit sign out" width="300"></p>

All screenshots show the actual interface with **fictional demo records and
accounts**, not a real household, library or deployment. They demonstrate the
interface; they do not prove live provider or download compatibility.

Search displays results as providers finish, so a slower reading source does not
hold back movies or books. Background work is bounded; typing cancels superseded
queued work, while separate tabs remain independent. Repeated metadata requests
share cached work, catalog pages commit together, and connection settings appear
before remote status checks finish. An external site's first verification or an
unavailable provider can still take longer; completed results remain usable.

## Start with Docker Compose

[Download the starter compose.yaml](https://storiesonhand.com/compose.yaml) or [view the file](compose.yaml). It uses three private folders beside the Compose file and includes two optional media roots: completed downloads and the library parent. Existing category folders can be recognized, or new ones created through the setup guide.

Requires Docker Engine/Desktop with Compose and Linux containers. The default
Compose file pulls `ghcr.io/storiesonhand/storiesonhand:latest`; no source build or registry
account is required. In an empty installation folder, download the public Compose
file and start the application:

```sh
curl -fL https://storiesonhand.com/compose.yaml -o compose.yaml
docker compose up -d
```

Open [localhost:18187](http://localhost:18187), or your HTTPS address. Read the
one-time code in private `./data/setup-code.txt`, then follow the browser guide:
create the administrator, connect media-server sign-ins and download services,
choose library folders, connect readers and review the result. The code is never
logged and is consumed after account creation. Downloads stay paused. Existing
installations keep their configuration and are not forced through first-run setup.

New guided installations keep administrator/encryption configuration in
`./data/settings.json`; older/CLI installations keep it in `./config/settings.json`.
Preserve the applicable private file for recovery. In-app database backups exclude
these keys, so restore that original configuration before starting a restored
installation. Do not commit private storage or print credentials.

The default configuration binds to loopback, uses isolated private folders and
keeps acquisition paused. Connect services under **Settings**, then review your
profiles and folders before enabling requests. Existing libraries/downloads are
read-only by default. See [installation](docs/INSTALL.md),
[Compose](compose.yaml) and the optional [library mounts](compose.libraries.example.yaml).
For an existing installation, follow [Import from Seerr](docs/MIGRATING_FROM_SEERR.md).
Reading history has a separate [Shelfmark migration guide](docs/MIGRATING_FROM_SHELFMARK.md).

For development or modified source, use a clean source checkout and the explicit
[build override](compose.build.yaml). It builds `storiesonhand:local` for both setup
and the application:

```sh
docker compose -f compose.yaml -f compose.build.yaml build
docker compose -f compose.yaml -f compose.build.yaml up -d storiesonhand
```

The starter uses plain image and port values with `pull_policy: always`.
`latest` follows the current public beta. The app shows **Beta** beside its
installed version. The optional `beta` image tag is reserved for experimental
previews; a moving tag is not a stability guarantee. To pin a build, replace
`latest` on both `image:` lines with a numbered release, such as `0.2.4-beta.10`.
Numbered tags remain immutable.
When updating an existing stack, preserve its existing private and media mounts.
Click the version badge or open **Settings → Version & updates** for release
notes and update status: green is current, yellow is a routine update, red
includes important or security fixes, and gray means the check is unavailable.
Checks are anonymous, bounded and cached; updates are installed through your
container manager. See the [update guide](docs/HELP.md#version-and-updates).
Do not switch an established installation to the fresh-install folder defaults. Source and release notices are available through
[the public source link](https://storiesonhand.com/source).

## Compatibility and current limits

Prowlarr manages indexers; Stories on Hand uses its connector. SABnzbd and qBittorrent
remain download clients. Playback/reading servers remain separate integrations;
DroppedNeedle and music management are outside the project's scope.

Guide activation supports native quality and custom-format selection. RSS checks
missing requests and eligible upgrades, stopping at configured cutoffs. Existing
copies can become upgrade baselines after an administrator reviews their measured
quality; replacement and hardlink imports are separate, opt-in policies. Complete
season packs require an exact, closed, fully aired season and fall back to
individual episodes when a pack cannot be safely matched. Per-minute limits
require catalog runtime. Unsupported rules and unreviewed drafts stay blocked.
Catalog coverage, translated editions, dubs,
subtitle metadata and complete reading-series totals depend on their providers.
Burned-in subtitle language cannot be verified automatically. Existing-library
matching needs correct path mappings and readable metadata; ambiguous books are
not marked present from a title alone. Comics without ComicInfo, unsupported
formats and missing identifiers can remain unmatched. Charts clearly distinguish
weekly rankings from current popularity and unsupported regional data.

On phones, settings sections fold into compact dropdowns. Desktop settings remain
expanded. The native acquisition engine and its file operations are bounded and
run separately from ordinary browsing.

Upgrading to `0.2.0-alpha.1` migrates request storage to support separate HD and 4K
requests while preserving their identities and history. An older application
image cannot read that new schema; do not downgrade to `0.1.0-alpha.1` against an
already migrated data volume.

See the [replacement review](REPLACEMENT_REVIEW.md),
[development detail](docs/DEVELOPMENT.md) and [public-release gate](PUBLIC_RELEASE.md).
Passing automated tests is not owner acceptance or permission to retire services.

## Development and support

```sh
python -m pip install -r requirements.txt
python scripts/check_repository.py
python -m unittest discover -s tests -q
node --check storiesonhand_web/static/app.js
```

Read [contributing](CONTRIBUTING.md) and [security](SECURITY.md). Use fictional
reproductions; never attach credentials, personal library data or unredacted logs.

## License and responsible use

Original Stories on Hand code is licensed **AGPL-3.0-only**. Imported components retain
their original licenses and notices. See [LICENSE](LICENSE) and [NOTICE](NOTICE.md).

Use Stories on Hand only when you have permission, a suitable license or another
valid legal basis for the specific activity. Search results, ownership of a copy
and access to a subscription do not grant unrestricted media rights. The project
does not endorse copyright infringement. This independent software is provided
without warranty under its license. Read the full [legal and responsible-use
notice](DISCLAIMER.md), also available at `/disclaimer` in an installed instance.


## Public website and isolated demo

The optional [public Compose example](compose.public.example.yaml) runs a project
website and the actual application interface backed by a fictional, read-only
catalog using the same prebuilt release. Set `PROJECT_REPOSITORY_URL` to your public
HTTPS source repository, then run `docker compose -f compose.public.example.yaml pull`.
The demo has no production configuration, database, media mounts, service
credentials or download connections; mutations are rejected by the server.
It illustrates the interface, not a functioning acquisition or playback service.
Both optional services use an internal Docker network without general Internet
egress or published host ports. Attach your HTTPS reverse proxy to the
`stories-on-hand-preview` network and route to `project-site:8080` and `demo:8080`.
Your personal installation is separate; the project site does not link to it.
Never mount your real application data or settings into the public demo.

TRaSH profile cards and previews include storage estimates. Published description
ranges take precedence; otherwise planning ranges show assumed runtimes and total
bitrates at the preferred quality. These are not TRaSH recommendations, promised
release sizes or new download limits, and do not change acquisition settings.
