# Stories on Hand API (`/api/v1`)

The versioned API is a key-authenticated subset of the application's JSON API.
Every route below is served by the same handler as its session equivalent and
returns the same payload shape.

## Authentication

Create a key in **Settings → API keys** (administrators only), or with an
existing administrator session:

```
POST /api/admin/api-keys        {"name": "Nightly sync", "scope": "admin"}
POST /api/admin/api-keys/7/rotate
DELETE /api/admin/api-keys/7
GET  /api/admin/api-keys
```

The token (`soh_…`) is shown **once** at creation/rotation. Only its SHA-256
hash is stored; the list never returns the token. Send it either way:

```
curl -H "X-Api-Key: soh_…" https://your-host/api/v1/library
curl "https://your-host/api/v1/library?apikey=soh_…"
```

- `scope: admin` — read and write.
- `scope: read` — GET/HEAD only; mutating calls get `403 {"message":"This API key is read-only."}`.
- A missing, wrong or revoked key gets `401 {"message":"Invalid API key."}`; a
  presented key is never silently downgraded to a cookie session.
- A key acts as the administrator who created it. If that account loses admin,
  admin routes refuse it on the next call.
- Key-authenticated writes need `Content-Type: application/json` with a JSON
  object body, like session writes, but no CSRF token or `Origin` header.
- `lastUsed` is updated on every authenticated call.

## Calendar clients (`/api/v3`)

Choose the **server URL** in the client, not a query parameter on the server
URL. For an installation at `https://your-host/soh`, use:

| Calendar | Server URL | Request the client sends |
|---|---|---|
| Movies (Radarr) | `https://your-host/soh/radarr` | `GET /soh/radarr/api/v3/calendar` |
| TV and anime episodes (Sonarr) | `https://your-host/soh/sonarr` | `GET /soh/sonarr/api/v3/calendar` |
| Both | `https://your-host/soh` | `GET /soh/api/v3/calendar` |

Omit `/soh` for a root installation. If the client has a separate URL Base
field, put the path there once and leave the host field free of paths. Use
a read key, preferably in `X-Api-Key`. The client can append its usual
`?start=2026-12-01&end=2027-01-31`, `includeSeries=true` or `unmonitored=true`
without adding `type`. The key name and user agent do not select a feed.

The shared calendar also accepts `type=movie` or `radarr` and `type=tv` or
`sonarr`. On a family URL, a conflicting or unknown `type` returns 400.
Only monitored entries appear by default. Without a stored movie monitoring
policy, a requested movie defaults to monitored; switching URLs does not
change that policy. `unmonitored=true` adds unmonitored entries in the same
family. `includeSeries=true` expands series details for episodes.

`episode?seriesId=…` uses the same episode titles and air dates as the
calendar. A numbered episode without a known air date still appears in the
episode list with an empty date. It stays off the calendar rather than
borrowing the series premiere date.

These are read-only calendar bases, not full replacement server URLs. Both
provide `system/status`, `health`, `qualityprofile`, `languageprofile`,
`rootfolder` and `tag` under `api/v3`. The movie base also serves `movie`
and `movie/{id}`; the episode base serves `series`, `series/{id}` and
`episode`. They support `?apikey=` too, but URLs can be logged. Use the
shared base for queues, history and other APIs. A client that cannot retain a
base path or send `type` cannot select a single family. Requests outside the
configured SOH mount return 404 rather than redirecting an API key.

## Endpoints

| Method | Path | Session equivalent | Purpose |
|---|---|---|---|
| GET | `/api/v1/library` | `/api/library` | Library index (filters: `kind`, `tab`, `page`, `q`, …) |
| GET | `/api/v1/requests` | `/api/requests` | Request list (filters incl. `kind`, `state`, `tag`) |
| POST | `/api/v1/requests` | `/api/requests` | Create a request (`{"catalogId": 1}` or the session payload) |
| GET | `/api/v1/requests/{id}` | `/api/requests/{id}` | Request detail |
| DELETE | `/api/v1/requests/{id}` | `/api/requests/{id}` | Cancel/remove a request |
| GET | `/api/v1/wanted/missing` | `/api/wanted/missing` | Missing/wanted list |
| GET | `/api/v1/wanted/cutoff` | `/api/wanted/cutoff` | Cutoff-unmet (upgrade) list |
| POST | `/api/v1/wanted/search` | `/api/wanted/search` | Queue search for missing/cutoff items |
| GET | `/api/v1/calendar` | `/api/calendar` | Calendar entries |
| GET | `/api/v1/tags` | `/api/tags` | Tags with request counts |
| GET | `/api/v1/queue` | `/api/admin/downloads/queue` | Queue of downloads this app owns |
| POST | `/api/v1/queue/action` | `/api/admin/downloads/queue/action` | Pause / resume / remove an owned download |
| POST | `/api/v1/jobs/{id}/{operation}` | `/api/admin/jobs/{id}/{operation}` | Job control (retry, pause, …) |
| GET | `/api/v1/backups` | `/api/admin/backups` | List backups |
| POST | `/api/v1/backups` | `/api/admin/backups` | Create a backup |

All `/api/*` routes (including `/api/admin/*`) also accept a key through the same
guard, so an admin-scoped key can drive routes that do not yet have a `/api/v1`
alias (profiles, history, organise/rename, list sync).

## Not yet covered

- `/api/v1` aliases for quality profiles, release history and organise/rename.
- An OpenAPI document.
- Per-key rate limits or IP allow-lists.

`docs/arr-parity/parity-matrix.md` tracks these as the remaining part of gap
plan item 1 (rows 110 and 112).
