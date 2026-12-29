# Moving from an older Python installation

This guide covers recognized native Python v13 databases, including the Python base used before the Rust branch. Forgejo is a hosting service, so its name alone cannot identify the database format. For other schemas or Rust installations see [database admission](STATE.md).

## Quick copy for the old GitHub Python stack

Use this on a local Linux Docker host with the original two services, stock `compose.yaml`, `./config`, `./data` and no other overrides. Custom layouts should use the manual steps below. Finish transfers, stop all writers and verify an independent backup first. Keep the previous Compose file and image. Save [upgrade-python.sh](../scripts/upgrade-python.sh) alongside your old Compose file. From that folder run

```sh
docker compose stop && sh upgrade-python.sh
```

This tags the previous image for rollback, pulls latest and checks the old database. The isolated upgrade mounts the original folders read-only and creates a paused copy. It writes a separate Compose override for both services. No service starts. If it stops with an error, keep the originals and follow the manual checks below. Never delete database sidecars.

Compare the printed counts. For the first start, isolate external services and review media mounts as described below. Save the original Compose file outside the project before making the override permanent. Check that the image still matches the tested copy and start it with

```sh
test "$(cat compose.python-copy.id)" = "$(docker image inspect ghcr.io/storiesonhand/storiesonhand:latest --format '{{.Id}}')" &&
  docker compose -f compose.yaml -f compose.python-copy.yaml up -d --pull never storiesonhand
```

Keep using both files together. After verification, if no override exists, rename `compose.python-copy.yaml` to `compose.override.yaml` for automatic use with plain `docker compose`. Check the resolved paths with `docker compose config` privately. A manager that explicitly loads only one file needs the override merged into its stack. Running the old file alone can reopen the original database. For rollback stop the new stack with both files, then use only the original file with the printed original image ID for both services and `--pull never`.

## Does my Compose file need to change?

Compare these settings with the old Python stack. Keep the existing ports, networks, reverse proxy, media paths and client mappings. For Forgejo image references, change the image on both the app and any setup service. Merge the video-only setting into the existing environment. After preparing the copy, point both services at the candidate private directories. Keep media mounts off the setup service.

For an existing installation with prepared folders, one service is enough. This standalone example assumes the candidate directories described below already exist and UID 1000 can write data and testing. Use the same reviewed image for the check and the launch. Confirm the local tag still has the tested image ID before starting with `docker compose up -d --pull never storiesonhand`. Do not replace your existing custom mounts with these examples.

```yaml
services:
  storiesonhand:
    image: ghcr.io/storiesonhand/storiesonhand:latest
    restart: unless-stopped
    environment:
      STORIESONHAND_VIDEO_ONLY: "1"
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

The command creates `upgrade/candidate/data` and `upgrade/candidate/config`. It refuses to overwrite an existing candidate. It verifies file contents, checks SQLite integrity and pauses acquisition and the release feed in the copy. The previous request cutoff is preserved. Treat the candidate as private because it contains account and connection settings.

Run the tested image against those two new directories. Keep the same paths inside the container, environment and video-only setting. Review any paths embedded in your configuration. Test privately with external services isolated before giving the app network access or writable media mounts. Check sign-in, users, requests, library paths, profile names, indexers and download clients. The video build does not display reading features. A legacy Prowlarr connection alone does not configure the built-in indexers.

Recheck sign-in and counts after restarting. Confirm all existing media and download mappings before enabling new requests. Leave old requests on hold unless you deliberately start them. Keep one instance running at a time.

## Rollback

Stop the candidate. Restore the original Compose settings, image and untouched mounts. Restart the original service. Changes made only in the candidate will not follow you back. Never point the old image at the candidate database.
