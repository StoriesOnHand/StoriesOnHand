# Development

Stories on Hand uses Python, React and SQLite for movies, TV and anime.
The container always starts in video mode. Legacy database adapters and test
fixtures support upgrade and recovery checks. Keep existing media and data
intact when migrating.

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

The published image targets Linux amd64 and arm64. The Dockerfile pins Python 3.13
on Alpine Linux. Both architectures must pass the native checks in
[Verify](../.github/workflows/verify.yml) before promotion. See
[release maintenance](RELEASE_MAINTENANCE.md) for versioning and retention.

For a source checkout first install the
Dockerfile native build prerequisites, run `sh scripts/build-vips.sh "$PWD/.venv/vips"`
after creating the environment and export `LD_LIBRARY_PATH="$PWD/.venv/vips/lib"`.
See THIRD_PARTY_NOTICES.md for library replacement and source access.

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

## Prebuilt GitHub images

Successful checks on the official repository's main branch trigger the public
GitHub Container Registry build. Standard public Linux runners build amd64 and
arm64 images, verify startup and the corresponding-source archive, run the offline
Linux suite, then promote `ghcr.io/storiesonhand/storiesonhand:latest`. No paid
review service, uploaded build artifact or external Actions cache is used. The
registry sign-in is GitHub's temporary job token; do not add personal keys.

Bump `APP_VERSION` in Dockerfile for a new numbered release. Existing numbered
builds are never intentionally replaced; a conflicting version stops publication.
The manual publisher can select `beta` for an experimental channel or `candidate`
to verify an image without moving either channel. Official installs use `latest`.
New GHCR packages initially require Public visibility in package settings; verify
an anonymous pull before recommending a new package to installers.
