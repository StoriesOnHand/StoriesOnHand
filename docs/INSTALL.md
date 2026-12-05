# Installation

## First run

Use current Docker Compose with Linux containers. The standard installation pulls
the prebuilt `ghcr.io/storiesonhand/storiesonhand:latest` image.
The starter runs one service. Docker keeps the app's private data and test
imports in named volumes. The only optional host folders are completed
downloads at `/downloads` and your library at `/library`. Pick or create
category folders inside the app.

No source checkout, local build or registry account is needed. Create an empty
installation folder and run:

```sh
curl -fL https://storiesonhand.com/compose.starter.yaml -o compose.yaml
docker compose up -d
docker compose exec -T storiesonhand cat /data/setup-code.txt
```

Open `http://localhost:18187` (or your HTTPS address) and enter the one-time
code to create your administrator. Keep that code private.
In Dockge, use the starter to create a **new** stack. The same setup code is
available in the Stories on Hand container terminal at `/data/setup-code.txt`.
Choose the media types your instance will show: movies and shows, reading, or a
custom selection. This is an administrator setting for everyone, available later
under **Settings → Instance & diagnostics → Media types**. Existing requests,
downloads and files are kept when types are hidden.

The guide continues through services, download paths, library folders, readers,
language and a final review. Steps can be skipped and resumed in Settings.
The code is consumed after account creation and is never printed to logs.
Downloads remain paused until you explicitly enable them.

The service runs as UID/GID 1000 with a read-only container filesystem.
Uncomment only the two mount lines you need and replace the host paths. The
app user needs read access to downloads and write access to the library
only if you enable imports. Docker keeps private settings in `/data/settings.json`
inside the data volume. Do not delete that volume when updating.

**Prefer host folders?** Use [the host-folder Compose](../compose.yaml).
Its short-lived `setup` service prepares fresh `./config`, `./data` and
`./testing` folders. For that layout, you can also find the setup code in
`./data/setup-code.txt`. Older and CLI installs may use `./config/settings.json`.
Preserve the applicable original file for recovery; in-app database backups
deliberately exclude those keys. Restore it before starting a restored database.
Keep its mounts away from existing media.
For an established installation, preserve every existing mount and skip setup;
changing from old named volumes or custom paths to the starter defaults creates
a different, empty installation.

The default address is http://localhost:18187 with loopback binding. HTTP is
supported only on loopback for local setup. For other devices, use HTTPS through
a reverse proxy, set the actual HTTPS application URL during initialization, and
expose only the intended private listener. To change the host port, edit `18187`
in the `ports:` line; keep the container port `8080`. To choose a different
reviewed prebuilt release, change the `image:` tag (both lines in the host-folder Compose). Use `latest` for
the current public beta. The application displays **Beta** with its installed
version; the `beta` image tag is optional and reserved for experimental previews.
Use a numbered tag such as `0.2.4-beta.10` to pin an older build.
`pull_policy: always` checks the selected tag on startup; a
numbered tag still stays on its immutable build. The starter needs no `.env`
file. Never put credentials in Compose or commit your runtime configuration.

Behind a reverse proxy such as Traefik or Caddy, every visitor arrives from the
proxy's address. Open **Settings → Instance & diagnostics**, set **Trusted reverse
proxy hops** to the number of proxies in front of Stories on Hand (usually `1`) and
add the proxy's Docker network or address under **Trusted proxy IP networks** (for example
`172.16.0.0/12`). Sign-in rate limits then apply to each real visitor instead of
everyone behind the proxy. Forwarded headers from any other address are ignored.

## Build modified source

For source development, obtain a clean reviewed checkout through
[the public source repository](https://storiesonhand.com/source). Use the explicit
build override for every command:

```sh
docker compose -f compose.yaml -f compose.build.yaml build
docker compose -f compose.yaml -f compose.build.yaml up -d
```

This builds and uses `storiesonhand:local` for both services. The override never
pulls that local image from a registry. The build itself needs access to its
pinned base image and package dependencies. Preserve an existing configuration
and skip setup when updating a working installation.

## Connect services

Sign in, open Settings, and configure catalog services, Prowlarr, download clients
and media-server connections. Saved credential overrides are encrypted in the
data volume. Runtime settings and the data volume must remain private and persist
across restarts. Account linking requires verification; matching names are not proof.

Review quality profiles and category folders before resuming acquisition. Catalog
API keys are not bundled. Reviewed TRaSH profiles can activate supported native scoring; unsupported or
unreviewed drafts remain blocked. No application is removed or reconfigured automatically.

## Movie, TV and anime setup

TMDB is required for movie, TV and anime search, discovery and posters. Your
Plex, Emby or Jellyfin sign-in does not supply its API credential. During the
**TMDB & downloads** setup step, choose **Get a TMDB key**, sign into TMDB,
open **Settings → API**, and request API access if needed. Copy the **API Read
Access Token** or **API key**, choose **Connect TMDB**, then test and save it.
The same instructions are available under **Settings → Connections → TMDB**.

Use [TMDB API settings](https://www.themoviedb.org/settings/api) and
[TMDB's registration guide](https://developer.themoviedb.org/docs/getting-started).
TMDB recommends a desktop browser for API registration. Accept its terms yourself;
keep your credential in the connection form, not in shared reports.

Setup cannot silently finish with video search missing. A reading-only setup can
explicitly choose **Continue without movie, TV & anime search for now** on Review,
then **Finish without video search**. This keeps video search unavailable until
TMDB is connected; it does not change acquisition, library permissions or accounts.

## Existing libraries

The starter includes commented `/downloads` and `/library` mounts. Change the
left-hand host paths, uncomment the lines you need, and give user/group 1000
read access to completed downloads and write access to the library parent.
The library guide recognizes existing category folders or previews new ones
before creating them. It never moves or renames your existing media.
Keep acquisition paused until category folders and path mappings are reviewed.
Leave these media mounts out of the one-time setup tool.

For older installations whose configuration already uses `/existing`, the optional
`compose.libraries.example.yaml` retains their separate library/download mounts
with existing absolute host directories, read-only and without creating missing
host folders. It mounts `EXISTING_LIBRARY` at `/existing`, `READING_LIBRARY` at
`/library/reading` (reading matching can also scan registered folders under `/existing`)
and `DOWNLOADS_FOLDER` at `/downloads`. Copy `.env.example` to `.env`, set the
three paths, then combine the two Compose files. Its `/existing` mount requires
the original `engine.existing_root=/existing` configuration. It is a legacy
layout example, not a fresh-install shortcut. New installations should use the
two parent mounts in the starter. Never add host-library mounts to the setup service.

Background matching uses native Plex/Emby/Jellyfin provider IDs and file existence,
plus EPUB identifiers/title+author and CBZ ComicInfo series metadata. Configure
folder mappings under **Settings → Library folders → Match existing libraries**
from each media server's container paths to Stories on Hand's mounted paths.
Identical approved paths need no translation. Registered reading category folders
are included in automatic metadata scans; you need not configure them twice.
Additional reading roots can be supplied in private runtime configuration.
An optional `manifest_file` can supply bibliographic records exported read-only
from an existing library manager. Its records contain kind, title, authors, ISBNs,
provider refs and absolute paths inside the mounted library; unknown fields are
discarded and outside/missing files are rejected. Never include users or progress.
Only bibliographic metadata is read; user reading/watching history is not imported
by the library matcher. Administrator refresh/status is under Settings → Library folders.

Example runtime fragment (no credentials):

```json
{
  "library_inventory": {
    "enabled": true,
    "interval_seconds": 600,
    "path_mappings": {"jellyfin": {"/media": "/library/video"}},
    "reading_roots": [
      {"kind": "book", "path": "/library/reading/ebooks"},
      {"kind": "manga", "path": "/library/reading/manga"}
    ]
  }
}
```

See the [library layout guide](LIBRARY_LAYOUT.md). Path mappings must be verified against the actual mounts. Reading roots must stay
inside the configured library root. Files without sufficient metadata remain
unmatched rather than guessing from similar names. Automatic mode scans one
healthy video server with fallback; select all servers for distinct collections.
Plex-only installations use the native Plex adapter. Audiobook matching supports adjacent metadata.json records and actual
audio files; it does not scrape personal listening progress.

## Importing new files

### Download-client paths and hardlinks

Stories on Hand finds a finished download from the path the client reports.
Under **Settings → Connections**, each SABnzbd/qBittorrent connection has its own
**Client's completed-download parent** and **Same folder inside Stories on Hand**.
For example, map the client's `/data/downloads` to `/downloads`, or its Windows
`D:\\Downloads` to `/downloads`. These must be the same physical files mounted
in the app. One client can use different paths from the other. The app rejects
paths outside the selected parent and never changes a download source.
Older installations without an explicit mapping retain their
`<engine.client_media_root>/downloads` to `engine.downloads_root` mapping.
Keep Stories on Hand's download category inside that completed-download parent.

Imports copy files and verify them by hash unless video hardlinks are enabled.
**Hardlinks only work when the downloads folder and the library are inside one
mount.** Separate bind mounts of the same disk or ZFS dataset still fail with
`EXDEV`, and Stories on Hand then falls back to a full copy, doubling the space
used while a torrent seeds. To use hardlinks, mount the common parent once and
point the engine paths inside it:

```yaml
    volumes:
      - ./data:/data                   # keep the application's existing private data
      - /path/to/media:/media          # downloads and library on one separate mount
```

```json
"engine": {"downloads_root": "/media/downloads", "existing_root": "/media",
           "library_root": "/media/library", "library_write_roots": ["/media/library/movies", "/media/library/tv"]}
```

Keep `/data` mapped to the private application data directory; do not replace that
mount with the media folder. Match the library folder names in the example to
your configured folders, and preserve the existing `/config` and `/testing` mounts.
Then enable **Prefer hardlinks for video imports** in the library video policy. The engine
still falls back to a verified copy whenever a hardlink is not possible.

Keep the read-only mounts until you deliberately enable shared-library delivery.
It requires `engine.import_mode=shared-library`, approved `library_write_roots`,
matching configured category folders and writable mounts for those folders only.
Downloads and original inventory mounts stay read-only. The default uses the
isolated testing volume. Never mount live application databases into Stories on Hand.

## Updates and release checks

Change both image versions in your Compose file, then run
`docker compose pull` and `docker compose up -d storiesonhand`. Preserve the private
config/data volumes and skip setup on an existing installation. For a source
build, rebuild with the explicit override above and bring up the application
with the same two Compose files. These commands replace only this application.
Do not run
`down -v` on a working deployment unless you intend to destroy its saved data.
No updater should automatically retire your existing media services.

Owner sign-ins are server-side sessions. Signing out ends that session
everywhere it was copied, and changing the owner password hash in the private
settings ends every owner session at the next start. After upgrading from
0.2.3-alpha.1 or earlier, the owner signs in once more; media-server accounts
stay signed in.

Imports keep at least 100 GB free on the destination by default. On a smaller
disk, set `engine.minimum_free_gb` in the private settings to a lower reserve.

Before distributing a binary/container or running modified AGPL software for
others, provide the corresponding source and notices required by its license.
Do not distribute a privately layered development image: rebuild from clean
source and recheck the complete release contents and history first.

Signed-in users can download a sanitized corresponding-source archive through
Your account → Source for this build. It excludes Git, credentials and runtime
data. The license is available at `/license`. Regenerate the offer from the exact
reviewed source whenever deploying a modified build.

## Moving an existing install to GHCR

If your stack still uses the older `storiesonhand.com/storiesonhand/storiesonhand`
image address, change only its image address to
`ghcr.io/storiesonhand/storiesonhand:latest` on each Stories on Hand service.
Keep the existing private configuration, data and media mounts, environment and
port mappings. Do not replace them with fresh-install folder defaults. Pull and
redeploy through your existing container manager, such as Dockge. This registry
change does not require creating another administrator or importing your data again.

### Separate staging for manual file imports

Optionally mount an incoming folder with `/path/to/incoming:/imports:ro`. A folder
mounted there appears as **Import staging** in the administrator’s **Wanted →
Import file** picker. The file is validated against the selected job and copied
into its configured library. The source is kept. Keep the staging folder
separate from the downloading, test and library mounts. Advanced configurations
can use `engine.manual_import_root` to select another absolute mount path.
