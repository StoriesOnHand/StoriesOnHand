# Moving from an older Python installation

This guide covers recognized native Python v13 databases, including the Python base used before the Rust branch. Forgejo is a hosting service, so its name alone cannot identify the database format. For other schemas or Rust installations see [database admission](STATE.md).

## Standard old GitHub Python install

The app handles the upgrade at startup. Keep your existing project, data, config and media mounts. The original GitHub Python Compose file already uses the correct GHCR image on both services. If yours still names Forgejo, change those image references to `ghcr.io/storiesonhand/storiesonhand:latest`. No separate migration script or new flag is required.

1. Finish active transfers and pending release selections. Record the old image ID, stop the project and verify a private backup of data and configuration. Keep the previous image available.
2. In the existing Compose directory run

```sh
docker compose pull && docker compose up -d storiesonhand
```

3. Check the startup logs, sign in, and check users, requests, folders and clients. Review old jobs before enabling downloads and the release feed. Resume only what you want.

On the original stock layout (native v13, no explicit video flag), the container checks the database before starting workers, saves the database, settings and encrypted connection files in a private `/data/before-video-*` folder and switches to video mode. It keeps an existing request cutoff or sets it after the last old request. Downloads and the release feed pause once. The app records completion in SQLite so later restarts preserve your choices. Already migrated video databases retain their request cutoff and download policy. Converted databases keep their existing startup path.

If startup refuses the database, do not initialize a new one. Keep the logs private. Stop the new stack, restore the verified pre-update backup and run the previous image on both services. A backup stored inside the same data volume cannot protect against volume loss.

## Optional offline rehearsal for custom deployments

Compare these settings with the old Python stack. Keep the existing ports, networks, reverse proxy, media paths and client mappings. For Forgejo image references, change the image on both the app and any setup service. Video mode is now the image default. Existing video flags can stay in place. After preparing the copy, point both services at the candidate private directories. Keep media mounts off the setup service.

For an existing installation with prepared folders, one service is enough. This standalone example assumes the candidate directories described below already exist and UID 1000 can write data and testing. Use the same reviewed image for the check and the launch. Confirm the local tag still has the tested image ID before starting with `docker compose up -d --pull never storiesonhand`. Do not replace your existing custom mounts with these examples.

```yaml
services:
  storiesonhand:
    image: ghcr.io/storiesonhand/storiesonhand:latest
    restart: unless-stopped
    ports:
      - "127.0.0.1:18187:8080"
    volumes:
      - ./upgrade/candidate/config:/config:ro
      - ./upgrade/candidate/data:/data
      - ./testing:/testing
      # Restore your original media mounts after the private checks.
      # - /path/to/downloads:/downloads:ro
      # - /path/to/library:/library:rw
```

The example listens on the Docker host only. Keep your existing proxy and network configuration for remote access. The optional read-only downloads mapping supports reading completed files. Preserve your existing common filesystem mount for seeding hard links and any previously approved source cleanup.

## Before switching images

1. Record the current image digest, Compose settings, UID, environment and all volume paths. Keep the old image available locally.
2. Finish or reconcile active transfers and pending selections. Stop the old application and any other writers. Keep them stopped during the copy. Make and verify an independent backup of the entire configuration and data. Never remove SQLite sidecars to make a check pass.
3. Use a private empty output directory on a filesystem with space for the data and an extra database copy. The image runs as UID 1000. That user needs read access to both source directories and write access to the output directory.
4. Pull the reviewed release. Run the commands below in the directory containing the old Compose file. These examples assume the host directories are called `data`, `config` and `upgrade`. Substitute your actual absolute mount paths. If settings live in data, mount an empty private config directory. Do not mount media or downloads for the check.

```sh
docker pull ghcr.io/storiesonhand/storiesonhand:latest
image=$(docker image inspect ghcr.io/storiesonhand/storiesonhand:latest --format '{{.Id}}')
check_python() {
  docker run --rm --pull never --network none --read-only --tmpfs /tmp \
    --mount "type=bind,src=$PWD/data,dst=/data,readonly" \
    --mount "type=bind,src=$PWD/config,dst=/config,readonly" \
    --mount "type=bind,src=$PWD/upgrade,dst=/upgrade" \
    "$image" python -B -m storiesonhand_web.python_upgrade "$@"
}
check_python
```

Check the printed counts against the original app. If a check fails, leave the original mounts intact and restart the old installation. Do not initialize a blank database or edit the schema version. With the same shell and the original service still stopped, prepare the copy.

```sh
check_python --prepare
```

## Verify before enabling downloads

The command creates `upgrade/candidate/data` and `upgrade/candidate/config`. It refuses to overwrite an existing candidate. It verifies file contents, checks SQLite integrity and pauses acquisition and the release feed in the copy. The previous request cutoff is preserved. When no cutoff exists, only requests created after the copy qualify for automatic downloads. This applies even when video mode is set explicitly. Treat the candidate as private because it contains account and connection settings.

Run the tested image against those two new directories. Keep the same paths inside the container, environment and video-only setting. Review any paths embedded in your configuration. Test privately with external services isolated before giving the app network access or writable media mounts. Check sign-in, users, requests, library paths, profile names, indexers and download clients. The video build does not display reading features. A legacy Prowlarr connection alone does not configure the built-in indexers.

Recheck sign-in and counts after restarting. Confirm all existing media and download mappings before enabling new requests. Leave old requests on hold unless you deliberately start them. Keep one instance running at a time.

## Rollback

Stop the candidate. Restore the original Compose settings, image and untouched mounts. Restart the original service. Changes made only in the candidate will not follow you back. Never point the old image at the candidate database.
