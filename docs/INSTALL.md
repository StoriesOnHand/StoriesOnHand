# Installation

## First run

Use current Docker Compose with Linux containers. The standard installation pulls
the prebuilt `ghcr.io/storiesonhand/storiesonhand:latest` image.

Use an empty directory on Linux. The first command prepares private folders for the container user (1000). On Docker Desktop, create empty data and testing folders with write access instead. Back up both folders together. The testing folder holds managed imports until you connect a library.

```sh
curl -fL https://storiesonhand.com/compose.yaml -o compose.yaml
sudo install -d -m 700 -o 1000 -g 1000 data testing
docker compose up -d
docker compose exec -T storiesonhand cat /data/setup-code.txt
```

For a read-only root, bounded temporary storage, resource limits and rotated logs, download [compose.hardened.yaml](../compose.hardened.yaml) as `compose.yaml` instead. Both variants drop all capabilities, block privilege escalation and run video mode by default.

Open http://localhost:18187 and enter the private code to create the administrator. Sign in again before connecting services. The code is consumed on setup. For real media, uncomment the optional read-only downloads and writable library mounts and check permissions for UID 1000. Keep these paths separate from the private folders.

For a trusted LAN, remove `127.0.0.1:` from the port mapping, restrict access with your firewall and use HTTPS for remote sign-in.

Existing installs should keep their Compose file, project name, settings, data and mounts. Back up first, then run `docker compose pull` and `docker compose up -d storiesonhand` in the original directory. Keep the original settings file with the database backup. For older Python installs, follow [the upgrade guide](PYTHON_UPGRADE.md) first.

The default address is http://localhost:18187 with loopback binding. HTTP is
supported only on loopback for local setup. For other devices, use HTTPS through
a reverse proxy, set the actual HTTPS application URL during initialization, and
expose only the intended private listener. To change the host port, edit `18187`
in the `ports:` line; keep the container port `8080`. To choose a different
reviewed prebuilt release, change the `image:` tag. Use `latest` for
the current stable release. The optional `beta` tag is reserved for experimental previews.
Use a numbered tag such as `0.2.4-beta.10` to pin an older build.
Run `docker compose pull` to fetch updates. The starter needs no `.env`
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

## Existing libraries

The starter includes commented `/downloads` and `/library` mounts. Change the
left-hand host paths, uncomment the lines you need, and give user/group 1000
read access to completed downloads and write access to the library parent.
The library guide recognizes existing category folders or previews new ones
before creating them. It never moves or renames your existing media.
Keep acquisition paused until category folders and path mappings are reviewed.
Keep existing folder mappings on upgrade. See the [library layout guide](LIBRARY_LAYOUT.md) and verify each path inside the container. Use your media server connection to match existing titles.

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
