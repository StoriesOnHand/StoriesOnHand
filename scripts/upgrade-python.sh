#!/bin/sh
# Run from the old stock Compose directory after stopping all writers.
set -eu
umask 077
fail() { echo "$*" >&2; exit 1; }
[ "$#" -eq 0 ] || fail "Run without arguments from the old project directory."
[ -f compose.yaml ] && [ -d config ] && [ -f data/gather.sqlite3 ] || fail "Expected compose.yaml, config and data/gather.sqlite3. See docs/PYTHON_UPGRADE.md for custom paths."
case "$PWD" in *','*|*'"'*) fail "Use the manual upgrade for this path.";; esac
project() { docker compose -f compose.yaml "$@"; }
stopped() {
  running=$(project ps -q --status running --status restarting --status paused)
  [ -z "$running" ] || fail "Stop the old project and all writers first."
}
stopped
old=$(project ps -aq storiesonhand)
[ -n "$old" ] || fail "No existing container. Check the project directory."
mount_path() {
  docker inspect --format "{{range .Mounts}}{{if eq .Destination \"/$1\"}}{{.Source}}{{end}}{{end}}" "$old"
}
for folder in data config; do
  [ "$(mount_path "$folder")" = "$PWD/$folder" ] || fail "Custom mounts detected. Use the manual upgrade."
done
for target in upgrade compose.python-copy.yaml compose.python-copy.id; do
  [ ! -e "$target" ] && [ ! -L "$target" ] || fail "Existing upgrade output. Nothing overwritten."
done
services=$(project config --services | sort | paste -sd ' ' -)
[ "$services" = "setup storiesonhand" ] || fail "Custom project. Use the manual upgrade."
image=ghcr.io/storiesonhand/storiesonhand:latest
previous=$(docker inspect --format '{{.Image}}' "$old")
docker image tag "$previous" "storiesonhand-rollback:$(echo "$previous" | cut -c8-19)"
docker pull "$image"
tested=$(docker image inspect --format '{{.Id}}' "$image")
stopped
mkdir -m 700 upgrade
# The container's default UID may differ from the operator's.
docker run --rm --network none --read-only --user 0:0 --cap-drop ALL --cap-add CHOWN \
  --mount "type=bind,src=$PWD/upgrade,dst=/upgrade" "$tested" python -B -c 'import os; os.chown("/upgrade",1000,1000)'
docker run --rm --network none --read-only --tmpfs /tmp --user 1000:1000 --cap-drop ALL \
  --mount "type=bind,src=$PWD/data,dst=/data,readonly" \
  --mount "type=bind,src=$PWD/config,dst=/config,readonly" \
  --mount "type=bind,src=$PWD/upgrade,dst=/upgrade" \
  "$tested" python -B -m storiesonhand_web.python_upgrade --prepare
stopped
set -C
cat >compose.python-copy.yaml <<'YAML'
services:
  storiesonhand:
    image: ghcr.io/storiesonhand/storiesonhand:latest
    environment:
      STORIESONHAND_VIDEO_ONLY: "1"
    volumes:
      - ./upgrade/candidate/data:/data
      - ./upgrade/candidate/config:/config:ro
  setup:
    image: ghcr.io/storiesonhand/storiesonhand:latest
    environment:
      STORIESONHAND_VIDEO_ONLY: "1"
    volumes:
      - ./upgrade/candidate/data:/data
      - ./upgrade/candidate/config:/config
YAML
docker compose -f compose.yaml -f compose.python-copy.yaml config --quiet
echo "$tested" >compose.python-copy.id
echo "Original image $previous. Tested image $tested."
echo "Copy ready. Keep the old app stopped. Follow docs/PYTHON_UPGRADE.md to switch folders."
