# Stories on Hand

> **Python UI development branch.** This is the original 0.7.0-beta.6 Python
> server with a signed-in video hub for movies, TV and anime. The older
> installation and feature guide below describes the base release, not a
> published image of this branch. Do not point a test build at existing data.

For a source build, use Node 24 and run `npm ci --ignore-scripts`,
`npm run lint`, `npm test` and `npm run build` from `ui/` before starting
Python or running `python -m unittest discover -s tests` at repository root.
The Dockerfile builds the client automatically. Authentication uses the existing
session and CSRF checks. Transfers reflect loaded requests, not a separate
downloader console. Advanced setup remains on the Python administration pages.

In **Releases**, request managers can choose an active request or episode and
select **Search indexers**. Search requires Prowlarr, which still manages the
indexers and their credentials. The protocol list shows configured download
clients, not a live health check. Search alone does not queue a download.
When acquisition is enabled, confirm a matching release to submit it through
SABnzbd (Usenet) or qBittorrent (torrent). A pending selection is not a receipt.
If submission is unconfirmed, select the affected request or episode in
**Releases** and choose **Check download client**. A unique matching record
resumes tracking without a new upload. If no match appears, inspect the queue
and history before confirming absence. This returns the job to manual review;
select a release again only if you intend to retry.

![Stories on Hand](docs/images/stories-wordmark.png)

**Your reading and watching, together.**

Discover, request and organize movies, shows, anime, books, audiobooks, manga,
manhwa, comics and webtoons from one self-hosted app.

[Try the demo](https://demo.storiesonhand.com) · [Website](https://storiesonhand.com) · [Install](docs/INSTALL.md) · [Help](docs/HELP.md)

![Stories on Hand — Discover](docs/images/discover-desktop.png)

## What you can do

- **Find your next story.** Search across reading and watching, get personal recommendations, and browse completely free public-domain and openly licensed titles.
- **Request what you want.** Choose individual seasons, movie collections or book series. Follow progress and see what is already in your library.
- **Read books and comics.** Open matched EPUB, PDF and CBZ files in Stories on Hand, or browse and download them in compatible phone apps through a private OPDS catalog. Kavita and Grimmory remain optional.
- **Bring your existing setup.** Connect Plex, Emby or Jellyfin for sign-in and library matching.
- **Manage acquisition in one place.** Use Prowlarr with SABnzbd or qBittorrent, native quality profiles, naming, folder setup, monitored requests and matched subtitle sidecars.
- **Show only what you use.** Administrators can show movies and shows only, reading only, or selected media types for everyone. Unused browsing sections disappear; saved data stays intact.
- **Keep administration separate.** Control approvals and permissions, protect requester identities, and diagnose problems with plain-language error reports.

<details>
<summary>More screenshots: requests and mobile</summary>

![Requests and library availability](docs/images/requests-desktop.png)

<img src="docs/images/discover-phone.png" alt="Discover on a phone" width="300">

</details>

Screenshots use the actual app with fictional demo titles and accounts. The
read-only demo has no downloads, playback or connected services.

## Install

**Public beta.** Keep your existing management apps installed and preserve their
configuration and data. Pause or stop Sonarr/Radarr before Stories on Hand manages
the same writable folders. Verify your requests, imports, naming and playback
before retiring anything.

Requires Docker with Compose and Linux containers. From an empty installation folder:

```sh
curl -fL https://storiesonhand.com/compose.starter.yaml -o compose.yaml
docker compose up -d
docker compose exec -T storiesonhand cat /data/setup-code.txt
```

Enter the one-time code at **[localhost:18187](http://localhost:18187)**, then
follow the guided setup. Acquisition starts paused.
For **movies, TV and anime**, the guide asks you to connect **TMDB** using an API
key or API Read Access Token from [your TMDB API settings](https://www.themoviedb.org/settings/api).
The guide shows where to get it and tests it before saving. Choose **Reading only**
under Media types to hide video browsing; TMDB is not required in that mode.

Use an HTTPS reverse proxy for access from other devices.

The Compose file pulls **`ghcr.io/storiesonhand/storiesonhand:latest`**. No source
build, registry login or paid service is required to install the app. Prebuilt
images support Linux amd64 and arm64. Your external providers may have their own
requirements or costs.

- [Starter Compose](compose.starter.yaml) — one service, private Docker volumes, optional library and downloads folders.
- [Installation and updates](docs/INSTALL.md) — permissions, HTTPS, pinned builds and recovery.
- [Existing folders](docs/LIBRARY_LAYOUT.md) — recognize category folders or preview new ones.
- [Sonarr and Radarr naming migration](docs/MIGRATING_FROM_ARR.md) · [Seerr migration](docs/MIGRATING_FROM_SEERR.md) · [Shelfmark migration](docs/MIGRATING_FROM_SHELFMARK.md).

**Already installed?** Keep your existing mounts and data when updating. Do not
replace them with a fresh install's folders. `latest` follows the current public
beta; numbered tags pin a build. The optional `beta` tag is for experimental
previews. The app's version badge links to update status and release notes.

The app runs without root. Use [the host-folder Compose](compose.yaml) if you
prefer to keep private data in folders you manage directly. Keep your original
private settings with your backups because it contains your encryption keys.

## What stays connected

Stories on Hand manages discovery, requests and acquisition. **Keep Prowlarr,
your download clients and Plex/Emby/Jellyfin.** The built-in reader covers EPUB
text. Keep external reading servers for formats and workflows you still use.
Stories on Hand does not provide media subscriptions.

Native subtitle management supports Gestdown, OpenSubtitles and SubDL, with timing
previews, per-folder language profiles and non-destructive alternate SRT downloads. Movie requests can specify a cut; reviewed catalog
episode groups or manual numbers handle alternate show orders while keeping
delivered files canonical. Audiobookshelf
supports selected-library sync, verified file matching, direct item links and
optional rescan notices, previewed metadata edits and personal listening-progress snapshots.
Administrators can request multiple cuts at the same quality. Additional subtitle providers,
in-place replacement and broader audiobook account management are not supported. Provider
coverage and identifiers affect matching; ambiguous records may need review.
See the [current replacement scope and limitations](REPLACEMENT_REVIEW.md).

## Help and contributing

The app's **? Help** button opens guidance for the current page.

[Complete help](docs/HELP.md) · [Administrator guide](docs/ADMINISTRATION.md) · [Naming](docs/MEDIA_NAMING.md) · [Troubleshooting](docs/OPERATIONS.md)

Found a bug? [Open an issue](https://github.com/StoriesOnHand/StoriesOnHand/issues).
Use fictional examples and remove credentials, private addresses and personal
library records. Report security issues through [the security policy](SECURITY.md).
Development and test instructions are in [CONTRIBUTING.md](CONTRIBUTING.md).

## License and responsible use

**AGPL-3.0-only.** Reused components retain their required licenses and notices:
[LICENSE](LICENSE) · [NOTICE](NOTICE.md).

Use only media and sources you are legally entitled to access. Stories on Hand
does not supply media or grant rights to third-party content, and does not endorse
copyright infringement. It is provided without warranty. [Full disclaimer](DISCLAIMER.md).

AI tools assist with code, documentation, design and some visual assets.
[AI disclosure](AI_DISCLOSURE.md).
