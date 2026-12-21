# Deploying the Rust server in place of the Python service

The Rust binary (`soh-server`) is a drop-in replacement for the Python
container on the same `/data`, `/config/settings.json`, library mounts and
network. Sessions, Fernet-encrypted stores (`*.enc`), password hashes and
SQLite ids are compatible; no data conversion is required.

## Image

`Dockerfile.rust` builds `storiesonhand-rust:local` from a pre-built release
binary:

```
cargo build --release -p soh-server
# staging dir: target/release/soh-server, assets/, Dockerfile.rust
docker build -f Dockerfile.rust -t storiesonhand-rust:local .
```

Runtime matches the Python compose hardening: uid 1000, read-only root with
`/tmp` tmpfs, `no-new-privileges`, `cap_drop: ALL`, 512 MB, 1 CPU, 128 pids.
Healthcheck uses `soh-server --healthcheck` (raw TCP GET /health).

## Environment

| variable | default | note |
| --- | --- | --- |
| `STORIESONHAND_CONFIG` / `SOH_CONFIG` | `/config/settings.json` | same file the Python image reads |
| `SOH_BIND` | `0.0.0.0:8080` | compose maps `192.168.50.96:18187:8080` |
| `SOH_ASSETS_DIR` | `/app/assets` if present, else `assets` | SPA built from the existing frontend |
| `STORIESONHAND_VERSION`, `STORIESONHAND_REVISION` | `development`, `unknown` | surfaced in version endpoints |

## Verification sequence

1. Build the image on the NAS and tag it separately (`storiesonhand-rust:local`).
2. Start a candidate container on a spare port (`192.168.50.96:18188:8080`)
   with the production `/config` read-only and a **temporary copy** of `/data`,
   same library mounts.
3. Check `/health` 200, `/` serves the SPA, `/api/session` returns the expected
   anonymous shape with `instance`, login with an existing session cookie or
   owner login works, and admin pages load.
4. Stop and remove the candidate container.
5. Edit the compose service image to `storiesonhand-rust:local` (or the new
   registry tag), `docker compose up -d`, then verify `/health`, login, a
   library browse, and the logs.
6. Rollback: restore the previous image line and `docker compose up -d`; the
   Python image and data are unchanged.

## Known runtime dependencies

- `ffmpeg`/`ffprobe` are installed in the image for embedded subtitle
  discovery/extraction and timing adjustment.
- Optional tools/providers (Whisper speech-to-text, Plex/Jellyfin/Emby
  connections, SMTP, Web Push subscriptions, TMDB/Trakt/Hardcover/IMDb/LLM
  keys) are configured through the existing admin settings; when missing the
  API returns typed 501/503 errors rather than fabricating results.
