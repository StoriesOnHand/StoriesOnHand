# Development

Stories on Hand is a Python application with a browser interface. Download clients,
Prowlarr, playback servers and readers remain independent connected services.

## Layout

- `storiesonhand_core/`: shared catalog, requests, identities and policy rules.
- `storiesonhand_web/`: Flask routes, workers, integrations and browser assets.
- `tests/`: fictional accounts, offline transports and temporary media fixtures.
- `scripts/`: source checks, resource benchmark, migration and source packaging.
- `docs/`: installation, operation and feature guides.
- `licenses/`: required notices for retained third-party material.

The application does not run or import another media manager. Unused reference
application trees are excluded. Required license notices and provenance are kept.

## Run and verify

Use Python 3.13 and an isolated virtual environment. Install `requirements.txt`,
then run the checks in [CONTRIBUTING](../CONTRIBUTING.md). FFmpeg/ffprobe are needed
for video metadata checks; the distributed image includes them. Node is needed for
browser-script checks. [compose.build.yaml](../compose.build.yaml) is the explicit
local source-build override; ordinary users pull the prebuilt image.

## Data and worker safety

Use fictional accounts and temporary files when developing. Never point tests at
an operator's application database, download queue or library. New acquisition
starts paused. Shared-library imports require explicit writable mounts and settings.
Source downloads and seeding files are preserved; publication never overwrites an
existing library target. Long network, validation and hashing work runs outside
short database transactions. Recheck current permissions and job identity before
committing results. Keep concurrency, scans, retries and archive work bounded.

Existing installations retain their private configuration, database and mounted
folders. Some internal storage names are intentionally preserved for compatibility;
changing a product label does not authorize renaming an operator's data.

## Dependencies and reuse

Keep version pins and applicable license notices. Any reused material must have
clear provenance and compatible terms. Never copy provider credentials, runtime
configuration or private operational notes into code or fixtures. Provider artwork
identifies integrations and does not imply affiliation or endorsement.

Review [replacement boundaries](../REPLACEMENT_REVIEW.md), [security](../SECURITY.md)
and the [release checklist](../PUBLIC_RELEASE.md) before proposing a release.
