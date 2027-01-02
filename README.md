<div align="center">
  <img src="assets/banner.png" width="100%" alt="Stories on Hand — Discover, request and organize your media on your own server.">
  <p align="center"><strong>Discover movies, TV and anime, then follow each request all the way to your library.</strong></p>
  <p align="center">
    <a href="https://demo.storiesonhand.com/settings?tab=updates"><img height="20" alt="Published app version" src="https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fstoriesonhand.com%2Fupdates.json&amp;query=%24.releases%5B0%5D.version&amp;prefix=v&amp;label=release&amp;labelColor=060c24&amp;color=5183fd&amp;cacheSeconds=300"></a>
    <a href="https://github.com/StoriesOnHand/StoriesOnHand/pkgs/container/storiesonhand"><img height="20" alt="Docker image on GHCR for AMD64 and ARM64" src="https://img.shields.io/badge/Docker-GHCR-5183fd?labelColor=060c24&amp;logo=docker&amp;logoColor=white"></a>
    <a href="LICENSE"><img height="20" alt="License: AGPL-3.0" src="https://img.shields.io/badge/license-AGPL--3.0-5183fd?labelColor=060c24"></a>
    <a href="https://discord.gg/fdKvVHny85"><img height="20" alt="Join the Stories on Hand Discord" src="https://img.shields.io/badge/Discord-Join%20us-5183fd?labelColor=060c24&amp;logo=discord&amp;logoColor=white"></a>
    <a href="https://github.com/StoriesOnHand/StoriesOnHand/stargazers"><img height="20" alt="GitHub stars" src="https://img.shields.io/github/stars/StoriesOnHand/StoriesOnHand?style=flat&amp;labelColor=060c24&amp;color=5183fd"></a>
    <img height="20" alt="Linux AMD64 and ARM64" src="https://img.shields.io/badge/Linux-amd64%20%C2%B7%20arm64-5183fd?labelColor=060c24">
  </p>
  <p align="center"><a href="https://storiesonhand.com">Website</a> · <a href="https://demo.storiesonhand.com/settings?tab=system">Live demo</a> · <a href="#quick-start">Quick start</a> · <a href="#documentation">Docs</a> · <a href="docs/PYTHON_UPGRADE.md">Upgrade from Python</a> · <a href="https://discord.gg/fdKvVHny85">Join Discord</a> · <a href="https://github.com/StoriesOnHand/StoriesOnHand/issues">Issues</a></p>
</div>

<p align="center"><a href="https://demo.storiesonhand.com/settings?tab=updates"><strong>What’s new</strong></a> · <a href="REPLACEMENT_REVIEW.md">Supported workflows and limits</a> · <a href="docs/V1_ACCEPTANCE.md">Release checks</a></p>

## Why Stories on Hand

Stories on Hand is a self-hosted video manager for households. Pick a title from the couch, see what’s available and follow each episode through search, download and import. Your media stays on your server.

You can use it alongside the media server and download client you already run. Bring your own media and sources. If you want to look around before installing, the [demo](https://demo.storiesonhand.com/settings?tab=system) uses fictional data.

<a id="features"></a>

## Features

| Everyday use | Managing your server |
| --- | --- |
| **Discovery and requests**<br>Browse movies, TV and anime, keep a watchlist, and follow each request through search, download, import and into your library. | **Household permissions**<br>Set request approvals, give members permission to help with requests and issues, and manage viewing restrictions within the app. |
| **Simple and Pro views**<br>Switch between Simple for everyday browsing and Pro for administration with the top toggle. | **Library tools**<br>Preview renames and moves before confirming, repair artwork and details, and match files to wanted items. |
| **TV, anime and season packs**<br>Choose seasons, include specials and follow future seasons separately. Anime packs use verified episode numbering. | **Imports from other apps**<br>Bring over settings from Sonarr or Radarr and request history from Seerr. Review the migration before switching. |
| **Subtitles**<br>Scan for full dialogue or forced subtitles, preview embedded captions and download subtitles. | **Downloads and monitoring**<br>See live download progress, monitor new releases and check job history when something needs attention. |

## Screenshots

[![Discover with a featured movie, active requests and this week’s releases](docs/images/1.0.11/discover-desktop.png)](docs/images/1.0.11/discover-desktop.png)

**Track a request** from approval to playback. Each row shows where the title is in the process and what happens next.

[![Requests with five progress markers, episode availability and next steps](docs/images/1.0.11/requests-desktop.png)](docs/images/1.0.11/requests-desktop.png)

| Discover | My Library | System |
| :---: | :---: | :---: |
| <a href="docs/images/1.0.11/discover-phone.png"><img src="docs/images/1.0.11/discover-phone.png" width="220" alt="Discover on a phone with filters and calendar access"></a> | <a href="docs/images/1.0.11/library-phone.png"><img src="docs/images/1.0.11/library-phone.png" width="220" alt="Library on a phone with availability filters and posters"></a> | <a href="docs/images/1.0.11/system-phone.png"><img src="docs/images/1.0.11/system-phone.png" width="220" alt="Pro system settings on a phone with grouped download controls"></a> |

*Captured in the [live demo](https://demo.storiesonhand.com) with fictional data. Select a screenshot to view it full size.*

## Quick start

> [!IMPORTANT]
> **Already installed?** Use the [Python upgrade guide](docs/PYTHON_UPGRADE.md) before changing images. Keep the old volumes intact. Rust databases require [separate migration review](docs/STATE.md).

For a **fresh install**, save [compose.yaml](compose.yaml) or [compose.hardened.yaml](compose.hardened.yaml) as `compose.yaml`. The hardened option adds a read-only root, temporary storage, resource limits and log rotation.

Use an empty directory on Linux. The first command prepares private folders for the container user (1000). On Docker Desktop, create empty data and testing folders with write access instead. Back up both folders together. The testing folder holds managed imports until you connect a library.

```sh
sudo install -d -m 700 -o 1000 -g 1000 data testing
docker compose up -d
docker compose exec -T storiesonhand cat /data/setup-code.txt
```

Existing installs should keep their Compose file, project name, settings, data and mounts. Back up first, then run `docker compose pull` and `docker compose up -d storiesonhand` in the original directory.

For a trusted LAN, remove `127.0.0.1:` from the port mapping, restrict access with your firewall and use HTTPS for remote sign-in.

Open [localhost:18187](http://localhost:18187), enter the private setup code and create your administrator. Verify your download client and library paths before enabling downloads. Use an HTTPS reverse proxy for remote access.

**Container** · `ghcr.io/storiesonhand/storiesonhand:latest`

[Host folder Compose](compose.yaml) · [Help](https://storiesonhand.com/help) · [Database and rollback](docs/STATE.md)

## Integrations

### What runs where

- **Stories on Hand** handles household requests, approvals, release dates, built-in indexers, quality profiles, folder routing and import tracking.
- **SABnzbd or qBittorrent** handles transfers. Usenet imports can start on completion. On a shared filesystem, torrents can appear in the library by hard link while the original seeds.
- **Your media server** handles playback. Keep the same media paths mapped in Plex, Jellyfin or Emby.

| Use | Works with |
| --- | --- |
| Playback and existing libraries | Plex, Jellyfin and Emby |
| Downloads | SABnzbd and qBittorrent |
| Indexers | Built-in indexers, Newznab and Torznab feeds; Prowlarr migration preview |
| Metadata | TMDB |
| Subtitles | SubDL and OpenSubtitles |
| Moving an existing setup | [Sonarr and Radarr](docs/MIGRATING_FROM_ARR.md), [Seerr](docs/MIGRATING_FROM_SEERR.md) |
| Notifications | Browser Web Push, email, Discord, Slack, Telegram, Pushover, Pushbullet, ntfy, Gotify and administrator webhooks |

See [installation](docs/INSTALL.md#connect-services), [notifications](docs/NOTIFICATIONS.md) and [supported workflows and limits](REPLACEMENT_REVIEW.md) for setup and known limitations.

## Documentation

| Getting started and maintaining | Using Stories on Hand | Moving from another app |
| --- | --- | --- |
| [Installation](docs/INSTALL.md) | [Help](docs/HELP.md) · [Online help](https://storiesonhand.com/help) | [Sonarr and Radarr](docs/MIGRATING_FROM_ARR.md) |
| [Upgrade from Python](docs/PYTHON_UPGRADE.md) | [Household administration](docs/ADMINISTRATION.md) | [Seerr](docs/MIGRATING_FROM_SEERR.md) |
| [Wanted, calendar and backups](docs/OPERATIONS.md) | [Request approvals and budgets](docs/REQUEST_POLICIES.md) | [Shelfmark](docs/MIGRATING_FROM_SHELFMARK.md) |
| [Database and rollback](docs/STATE.md) | [Library folders and existing files](docs/LIBRARY_LAYOUT.md) | [Supported workflows and limits](REPLACEMENT_REVIEW.md) |
| [Diagnostic codes](docs/ERROR_CODES.md) | [Quality, upgrades and packs](docs/VIDEO_POLICIES.md) | [Development](docs/DEVELOPMENT.md) |
| [Testing and release validation](docs/RELEASE_REVIEW.md) | [Notifications](docs/NOTIFICATIONS.md) | [Custom formats](docs/CUSTOM_FORMATS.md) |

More guides: [Video discovery and Plex watchlists](docs/VIDEO_DISCOVERY.md) · [Release monitoring](docs/RELEASE_MONITORING.md) · [Media naming](docs/MEDIA_NAMING.md) · [Removing titles](docs/LIBRARY_REMOVAL.md) · [Reader accounts](docs/READER_ACCOUNTS.md) · [Native reading](docs/NATIVE_READING.md) · [Reading engine](docs/READING_ENGINE.md) · [Free books and films](docs/FREE_SOURCES.md).

## Community and support

Join the [Stories on Hand Discord](https://discord.gg/fdKvVHny85) to ask questions, get help installing or share your library.

- **Setup help:** ask in **🤝・help**, or **🔧・install-and-setup** for installation questions.
- **Bug reports:** search first, then open a post in the Discord **🐛・bug-reports** forum or [open a GitHub issue](https://github.com/StoriesOnHand/StoriesOnHand/issues/new/choose). Read the pinned **📌 How to Report a Bug (read first)** post before posting in the forum.
- **Error codes:** if the app shows an error code, use its copy button and paste the code into your report. See [diagnostic codes](docs/ERROR_CODES.md) for what each one means.
- **Feature requests:** use the Discord **💡・feature-requests** channel or [GitHub Issues](https://github.com/StoriesOnHand/StoriesOnHand/issues/new/choose).
- **Private help:** open a ticket in **🎫・open-a-ticket**.
- **Security:** report vulnerabilities privately through [the security policy](SECURITY.md).

Please remove passwords, API keys, private addresses and personal library details from anything you post, including screenshots and logs.

## Technical notes

The notes below cover settings, household access, downloads and maintenance. Expand the section you need.

<details>
<summary><strong>Sharing the workload and household restrictions</strong></summary>

## Sharing the workload

| Task | Where to go |
| --- | --- |
| Give someone a hand with requests | **Settings → Household → member → Help with requests and issues**. Choose actions individually and review the changes before saving. |
| Follow up on a playback problem | Open **Reported Issues → Discussion**. Reporters and authorized helpers can reply. |
| Bring over Seerr limits | [Preview the migration](docs/MIGRATING_FROM_SEERR.md) and review each member’s movie, TV and 4K counts and see when verified usage next expires. |
| Check library performance | [Run the fictional library benchmark](docs/V1_ACCEPTANCE.md#library-paging-benchmark) to compare direct pages with continued browsing. |

Check viewing restrictions in each player before relying on them. Stories on Hand can filter its own library. Playback enforcement depends on the media server.

Discover loads titles alongside watchlist and request data. Other pages load when opened, so visitors can browse without downloading the full settings interface.

Library organization protects reported alternate editions and multipart videos during playback, including paused sessions.

**Restricted viewers** — Jellyfin catalog limits alone do not establish playback protection. See [viewing limits](docs/HELP.md#viewing-limits-and-jellyfin) before granting access.

My Library indexes episode references during refresh and checks file availability when a page opens.

</details>

<details>
<summary><strong>Settings, subtitles and downloads</strong></summary>

## Try the new settings

Disabled profiles stay separate during account linking, including scheduled sync. Seerr helper permissions require a unique account match at confirmation. Review rolling Seerr quotas before migration. The preview groups requests that expire together and shows upcoming changes in local time.

Admins can test a sample release name against a reviewed quality preset before activation. Scores are computed locally without contacting an indexer.

Guided setup defaults to automatic downloads for new approved requests after setup. You can opt out on the review screen. Existing settings and earlier saved requests are preserved.

[Personalize Discover](https://demo.storiesonhand.com/settings?tab=general) or [explore Wanted](https://demo.storiesonhand.com/wanted). The demo uses fictional requests and files.

[Open the demo](https://demo.storiesonhand.com/settings?tab=system) · [Settings guide](https://storiesonhand.com/help#find-a-setting) · [Indexer help](https://storiesonhand.com/help#indexers)

Open **Help** in Settings or **Sign-in help** on the login page for the bundled guide. Switch between Simple and Pro with the top toggle. In Pro, search Settings for **seeding**, **subtitles** or **duplicates** to jump straight to the controls. The demo uses fictional data.

**Choose seasons** when requesting TV shows and anime in Simple or Pro. Include specials when listed, follow future seasons separately, and check the selection in Requests. Season packs can match separate ranges across seasons and map numeric anime filenames to season folders using verified numbering.

**Rename or move existing videos** in [Library tools](https://demo.storiesonhand.com/settings?tab=system&panel=library-tools). Review the old and new paths for a video and its sidecars before confirming. Try the fictional Lighthouse example in the demo.

**Repair artwork and details** in Library tools. Search for a saved title, compare it with the same provider ID and choose which fields to refresh. Try “Lighthouse” in the fictional demo.

**Review an unmatched file** in [Library tools](https://demo.storiesonhand.com/settings?tab=system&panel=library-tools). Preview a folder, match a video to a Wanted item and try a filename preset for that copy. The public demo uses a fictional file.

Automatic subtitle scans check recent imports first, then matched library titles. Choose full dialogue, forced tracks, or both per server or title. The subtitle queue shows the last 20 status changes per job, explains match scores and can restore skipped matches for a single provider and keep the other exclusions.

**Release rules** shows the last check and result for each monitored indexer feed.

[Blocklist review](docs/HELP.md#seerr-blocklist-review) separates Seerr tag matches from manual blocks. Seerr migration offers [opt-in event drafts](docs/HELP.md#seerr-notification-drafts) and [per-member helper permission comparisons](docs/HELP.md#compare-seerr-helper-permissions). History imports never grant access.

In **Household**, admins can review linked Jellyfin permissions without changing the account. Unexpected permission changes after a Jellyfin or Emby catalog update prevent confirmation. Playback enforcement remains unverified. My Library loads import details on demand and reuses checks for shared episode paths and identical import records within one title lookup. See the [repeatable benchmark](docs/V1_ACCEPTANCE.md#shared-import-benchmark).

SABnzbd tracking checks the original name and category before reporting progress. Failed status reads preserve the previous progress.

If qBittorrent cleanup cannot be confirmed, the worker stops automatic retries. Open **Job history → Needs attention** to [review the fictional example](https://demo.storiesonhand.com/settings?tab=system&panel=history&job=29).

Use **Check qBittorrent** to review a cleanup reminder. Marking it reviewed records the admin decision and leaves automatic retries disabled.

Admins can preview embedded text captions before downloading an SRT. [Try a fictional title](https://demo.storiesonhand.com/discover?title=1) and choose **Find subtitles**.

Under **Inspect tracks**, choose **Inspect audio for transcription** to list audio locally. Sending a clip to the configured speech provider may transfer audio outside your server and incur charges.

In **Subtitles**, select **Translate an SRT excerpt** and **Load translation languages**. Paste up to 48 numbered cues (4,500 text characters total, 3,000 per cue). Choose both languages and confirm before sending text to LibreTranslate. Review the preview and download a separate SRT. Editing the selection clears permission and results. Timestamps stay local. Closing clears the excerpt.

For Blu-ray PGS captions, **Inspect tracks** offers local OCR for up to five minutes at a time. Choose an installed recognition language and check the sample before downloading.

Subtitle scans ignore embedded tracks flagged as commentary and reuse stream metadata for consecutive checks of the same video within one scan.

Subtitle scans recognize full and forced English tracks independently, including files with flags before the language code.

Pro admins can check why an imported torrent is still seeding in Job history without stopping it. Job history shows the original managed seeding minimum. Cleanup respects that duration across restarts and waits for longer per-torrent time limits reported by qBittorrent. Cleanup skips ambiguous tags and rechecks shared or detached references before retiring a source.

After a qBittorrent restart, Pro can resume tracking a shared torrent by its original hash. Shared torrents keep their existing ownership and tags.

**Job history** in Pro can reconnect a missing transfer when the client confirms the original release and download ID. It never submits a second download. It shows when a job searched, selected a release, downloaded or started importing. Open it from a linked error or [try the fictional history in the demo](https://demo.storiesonhand.com/settings?tab=system&panel=history&job=31).

Choose a section in **Settings** or search for a task by name. **General** keeps personal preferences together. **System** groups administrator tools under downloads, library and server maintenance.

Try **Settings → Indexers → Catalog → Alpine Archive → Test** for a simulated success. Choose **Direct indexers → Beacon Index → Test** to see how an access denial appears. Both examples run in your browser. Leave real credentials out of the demo.

<div align="center">
<a href="docs/images/1.0.11/system-desktop.png"><img src="docs/images/1.0.11/system-desktop.png" alt="System overview organized by downloads, library and server tasks"></a>
</div>

</details>

<details>
<summary><strong>Live download progress</strong></summary>

## Live download progress

The queue reads worker samples for qBittorrent and SABnzbd without reloading the whole catalog. Active tabs check about every two seconds during transfers. A missing client estimate appears as ETA unknown. Wanted shows the current quality, target and format scores when available.

</details>

<details>
<summary><strong>From watchlist to movie night</strong></summary>

## From watchlist to movie night

Select a media type in Watchlist, then enter a title, genre, studio or network and press Search. Results include saved titles beyond the first page. Household restrictions apply before pages are counted. Clear the search to see the full permitted list.

</details>

<details>
<summary><strong>Library moves, season packs, import and recovery details</strong></summary>

Folder moves retain a staging link until commit so recovery can distinguish a published copy from an unrelated file with identical contents.

Restart recovery updates inventory and job paths for verified files already moved. Unfinished entries retain their original paths.

The live library refreshes after partial moves. A new preview can move just the remaining subtitles.

TV season packs check explicit episode labels before import. Specials stay separate from regular seasons.

Sonarr and Radarr profile previews flag ambiguous quality groups and upgrade cutoffs before activation. Size-based custom formats require a verified positive byte count. Profile previews and requests share resolution checks for 4K, pixel dimensions and conflicting labels.

Feed matching groups repeated release IDs from the same provider and respects the configured video retry interval.

Automatic upgrades recheck pending manual choices and retry limits before saving candidates.

Scheduled quality upgrades select only fresh search results and preserve pending manual choices.

Import lists count each movie or show once per sync and report unverified matches.

Plex watchlist sync reports unverified titles and continues with verified entries.

Verified multi-season packs can include a single episode at a season boundary. Anime releases can list both season ranges and an absolute episode range when the verified numbers agree in order.

Anime searches and pack imports check mixed episode numbers against verified mappings.

Scored indexer flags are checked against the source application before profile activation.

Language scoring prioritizes provider track lists and checks audio separately from subtitles.

Automatic subtitle downloads can switch to another exact provider match after an outage.

The subtitle queue compares the original and verified file match scores after a new automatic upgrade. Both files stay available.

Automatic subtitle upgrades check for an existing verified alternate before contacting providers.

Interrupted folder moves leave unexpected replacements in place for review. After a second restart, cleanup resumes for verified moves only.

SABnzbd recovery checks queue and history counts before deciding whether a job is missing or ready to import.

Direct indexers keep their own results and retry schedules during catalog outages.

Seerr previews skip inconsistent manual blocklists while keeping request history available for review.

Helper permission suggestions require a unique member match and recognized Seerr permissions.

Notification drafts require a unique Seerr match at preview and save. The all-events email default is skipped.

Notification delivery checks the intended member, event selection and destination revision before sending queued notices.

Subtitle check history records release skips and provider or track resets without storing captions in the timeline.

SRT translation keeps cue timing local and removes formatting before submitting caption text.

Speech previews show the selected track, clip range and language. Each file requires its own inspection and approval.

Offline Python upgrades preserve the automatic request cutoff or set a missing cutoff after the last existing request. See the [upgrade and rollback guide](docs/PYTHON_UPGRADE.md).

</details>

<details>
<summary><strong>When a request stalls</strong></summary>

### When a request stalls

Open **Requests → Waiting** for release dates and retry times. Admins can use **Choose release** to review a specific episode. **Force download** overrides the retry timer for one selection. Home and air dates still apply. If a submission is uncertain, check the client before trying again.

</details>

<details>
<summary><strong>After upgrading a video server, privacy and maintenance</strong></summary>

## After upgrading a video server

In **Settings → System → Release rules**, check the active storage mode, setup status and movie home-release country. The database stores completed setup and library choices. These can override the original configuration file. Discovery region only controls recommendations.

An optional second country supplies a confirmed digital or physical date when the primary country has none. A known future date in the primary country still blocks acquisition. A cinema date alone never qualifies.

In **Settings → Indexers → Migration**, a saved Prowlarr connector appears read-only. Catalog providers take priority. To preview supported imports, mount a consistent copy of the old database at `/legacy/prowlarr/prowlarr.db` read-only. Keep this private database outside the repository. The app does not copy every remote provider automatically. Direct indexers support scheduled searches. Enabled Newznab and Torznab feeds also support monitoring. Check **Settings → System → Release rules** for the last feed check.

Review download processing and monitoring separately after upgrading. Older held requests require **Start request**. See [diagnostic codes](docs/ERROR_CODES.md) for grouped incidents and support reports.

### Optional TMDB server secret

To enable TMDB for the household, mount a private file at `/run/secrets/soh_tmdb` in the app container. Put one TMDB API key or read access token in the file and allow the application user to read it. Restart after changing the file. A saved TMDB connection or configured key takes precedence. Keep the secret outside the repository and Docker build context. Without a private key, the video app uses the shared Stories on Hand metadata service at https://storiesonhand.com/metadata/v1. It sends catalog queries (including search text, media identifiers, region and language) and a random process identifier for throttling. The service caches lookups in memory and forwards catalog requests to TMDB. Personal TMDB connections use TMDB directly. Set `STORIESONHAND_SHARED_METADATA=0` in the container environment and restart to disable the shared service. Basic discovery remains available.

This product uses the TMDB API but is not endorsed or certified by TMDB. The [TMDB logo](https://commons.wikimedia.org/wiki/File:Tmdb.new.logo.svg) is distributed separately under [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/).

### Remove a title from My Library

In Pro, hover over a poster or row, or use Tab to reach the trash button. On a touchscreen, tap the trash button directly. Review the files and any matching requests before confirming. Check the recovery period carefully. If the recycle bin is off, deletion is permanent. Simple mode and the public demo hide this action.

### Upgrade checks

Before publication, Linux builds check an upgrade from 0.9.105, restart the prepared copy and reopen the original store with the previous image. These checks use fictional data. Keep your original image, configuration and database together for rollback. See the [upgrade guide](docs/PYTHON_UPGRADE.md).

The upgrade check also verifies a separate media volume with a seeding hard link and English subtitle files. Keep the same container paths for your library and downloads when switching images. After restarting, confirm an existing title still appears in My Library before enabling automation.

### Browsing during library refresh

You can keep browsing My Library during a refresh. Reload after it finishes to see newly indexed titles. The release checks verify four sessions browsing 5,000 fictional movies during three refreshes. See the [benchmark and limitations](https://github.com/StoriesOnHand/StoriesOnHand/blob/main/docs/V1_ACCEPTANCE.md#concurrent-paging-during-refresh).

### Specials in season packs

Select the full Specials season to include it. With season packs enabled, a complete aired season can match an exact release such as `S00E01-E02 + S01E01-E02`. The files must identify each episode by season and number. A label like “plus specials” is too vague. Regular season searches still work separately.

### Explain a sample score

In Pro, open Settings → Quality and review a guide preset. Expand **Test a release name**, enter the sample and select its indexer flags. Leaving all flags unchecked simulates a release with no flags. Choose **Score sample**, then expand **Why other formats did not match** to see failed conditions. Testing leaves profiles and downloads unchanged. Actual releases with unknown flags still require verification. The public demo uses two fictional rules.

### When only the full subtitle arrives

Full and forced tracks have separate jobs. SubDL can supply a full track but cannot verify forced dialogue. Check the OpenSubtitles connection for forced tracks. A provider outage now reports the failure separately from a search with no matches. Automatic retries for that job respect longer provider delays up to seven days.

**Requests** · Upgrade checks read saved profiles without reseeding defaults. Retry messages distinguish language mismatches from failed validation.

**Subtitle checks** · Import, inspection and provider searches use the same embedded caption labels. Commentary and forced tracks leave the full dialogue search open.

**Episode review** · In Choose release, jump directly to blocked episodes and see why they stopped. Searching a blocked episode respects the retry timer and leaves the download decision with you.

**Search queue** · An interrupted search can retry after the cooldown if a restart closes the search pool or the database is busy saving results. Eligible requests take turns, even while a large series has episodes left to search. System diagnostics separates detached history from pending searches.

**Manual imports** · Open Wanted → Import file to browse downloads. You can close the picker while a folder loads. The demo provides read-only sample folders.

**Keyboard search** · Open search with Ctrl+K or ⌘K. Escape returns focus to the previous control.

**Guide compatibility** · Review a preset to see which custom formats prevent activation. A score of zero cannot bypass an unsupported condition.

**Quality profiles** · In Pro, open Settings → Quality → Updates to refresh TRaSH Guides manually or on a schedule. Review preset changes before applying them.

Wanted supports paged manual imports. Try both pages of the read-only Samples folder in the demo.

</details>

## Contributing

Discuss substantial changes before opening a pull request. Use fictional test data, and preserve imported license notices. Read the [contributing guide](CONTRIBUTING.md) and [development rules](AGENTS.md) before you start.

### Development

Use Python 3.13, Node 24, FFmpeg and Tesseract with English data.

```sh
python -m pip install -r requirements-server.txt
cd ui
npm ci --ignore-scripts
npm run lint && npm test && npm run build
cd ..
python -m unittest discover -s tests
```

Found a bug? [Open an issue](https://github.com/StoriesOnHand/StoriesOnHand/issues).
Use fictional examples and remove credentials, private addresses and personal
library records. Report security issues through [the security policy](SECURITY.md).
Development and test instructions are in [CONTRIBUTING.md](CONTRIBUTING.md).

[Build checks for main](https://github.com/StoriesOnHand/StoriesOnHand/actions/workflows/verify.yml): [![Build checks](https://github.com/StoriesOnHand/StoriesOnHand/actions/workflows/verify.yml/badge.svg?branch=main)](https://github.com/StoriesOnHand/StoriesOnHand/actions/workflows/verify.yml)

## License and responsible use

**AGPL-3.0-only.** Reused components retain their required licenses and notices:
[LICENSE](LICENSE) · [NOTICE](NOTICE.md).

Use only media and sources you are legally entitled to access. Stories on Hand
does not supply media or grant rights to third-party content, and does not endorse
copyright infringement. It is provided without warranty. [Full disclaimer](DISCLAIMER.md).

AI tools assist with code, documentation, design and some visual assets.
[AI disclosure](AI_DISCLOSURE.md).

[Third-party notices](THIRD_PARTY_NOTICES.md)
