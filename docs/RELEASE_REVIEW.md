# Testing and release validation

Tests and AI-assisted review reduce known risks, but
they are not a claim of independent human penetration testing, full feature parity,
or compatibility with every external provider and version.

## Writing the GitHub release

Keep the in-app summary brief. For each new version add a matching `docs/releases/X.Y.Z.md` in the same commit. The release job publishes that file after the verified multi-platform build and checks the published body.

- **## What changed** — Describe the user impact, who can use it and exactly where to find the controls.
- **## Fixes** — When applicable, explain the previous symptom, the correction and how to verify it. Do not claim unrelated fixes.
- **## Limits and recovery** — When relevant, document compatibility, irreversible actions, remaining issues and recovery options.
- **## Upgrade notes** — State any changes to settings, data or mounts. Say explicitly when no action is needed.
- **## How to check** — Give a safe example using the demo or test data. Link the comparison with the previous published tag.

Run `python -m unittest discover -s tests -p test_maintenance.py` before opening the release PR. Use public information only. Keep private deployments, credentials and household details out of release text.

## Version numbers and update channels

Each application update pushed to dev must increment the version. Update both APP_VERSION defaults in Dockerfile and add a dated entry at the top of assets/release_notes.json and storiesonhand_web/release_notes.json. Keep the two histories identical and retain the local archive. The public update feed serves at most 60 entries. Promote the same tested version to main. The latest image tag stays unchanged.

- The publisher accepts three numeric components, such as `0.8.0`. The app displays the release stage separately.
- A feature milestone advances MINOR and resets PATCH to zero. Subsequent updates increment PATCH, for example `0.8.0` to `0.8.1`.
- Once a version is stable, compatible fixes advance PATCH. An incompatible
  change must be called out with migration notes. Pre-1.0 changes that break
  compatibility start a new minor milestone. The first supported stable
  release will be `1.0.0`; after that, a breaking change advances MAJOR.
- `latest` is the recommended public build, labeled stable from 1.0 onward for numbered releases without a prerelease suffix.
  The optional `beta` tag is for experimental previews. A numbered tag pins
  an exact build, and published numbered versions are not reused.

## Current release checks

Each release is checked with fictional accounts, offline transports and temporary
media. The suite covers permissions, request ownership, language and content rules,
identity matching, naming, folder containment, download recovery, cancellation,
no-overwrite imports, restart behavior, reader provisioning and demo isolation.
Browser checks cover account-state races, updates, library pagination, cover
recovery, navigation and help. Settings are checked at phone, tablet and desktop
widths. The release checklist also requires both image architectures, an anonymous
prebuilt Compose installation/restart, secret scanning and a matching source offer.
Exact counts and results belong to the release notes and CI run for that revision.

The diagnostic-report changes received separate correctness and security reviews.
Reproduced failures included stale-account clipboard fallback, hidden last-page
reports, missing error references, intentional chapter cancellations reported as
failures, and a failed feed interrupting a healthy cached-book feed. Corrections
have focused regression tests. Reports retain fixed explanations, allowlisted
exception types and relative code locations; raw messages and private values are
excluded. History is bounded by age and group count.

## Controlled integration acceptance

Separately authorized isolated checks have completed native public chapter
retrieval, JPEG/CBZ validation and import for Toonily and WEBTOON. Repeated imports
kept existing targets and fetched nothing again. Disposable Kavita and Grimmory
instances scanned sample archives and served their first and last pages; chapter
navigation was checked in Kavita. Source restrictions and reader-version privacy
limits remain documented in the relevant feature guides.

A complete SABnzbd transfer of Blender's freely licensed Big Buck Bunny passed
repair/unpack, native audio/video validation and import into an isolated library.
Source and import hashes matched. A repeated import preserved the same file without
a duplicate. A small permitted public-file fixture checked qBittorrent submission,
transfer and piece hashes without external peers or trackers. Only owned test
jobs and temporary files were removed.

The offline download matrix runs the real Stories on Hand HTTP adapters against
loopback client fixtures for all nine media categories. It checks processing
states, client outages, app restart, byte-identical delivery and one import
without a second submission. Separate source fixtures interrupt and resume
chapter downloads from WEBTOON, Toonily and MangaDex and verify the final
archives. These checks are not live publisher or download-client availability
tests.

Verify rollback from the candidate checkout with the exact previous release
commit as the argument:

    python tests/check_download_rollback.py <previous-release-commit>

This opens the previous runtime, candidate and previous runtime again on the
same disposable paused installation and checks job identity, schema and
original download bytes. A changed schema needs a separate restore rehearsal
and cannot pass this image-only check.

Connector checks cover supported catalog/search operations, media-server library
reads, reader library lists and download-client queues/categories. Native subtitles
have their own provider adapters, queue and safe sidecar delivery.
Audiobookshelf has authenticated selected-library sync, verified local matching,
item links and explicit or opt-in import rescan notifications. These features
do not imply support for every Bazarr provider or Audiobookshelf account, progress
and metadata-editing workflow. Routine automated tests do not
contact real queues or download live media.

The subtitle adapters follow the [OpenSubtitles REST API](https://opensubtitles.stoplight.io/docs/opensubtitles-api/e3750fd63a100-getting-started)
and [Subvault/Gestdown download contract](https://docs.subvault.tv/reference/downloadsubtitle).
Audiobook metadata reads are checked against the deployed Audiobookshelf 2.38
[API routes](https://github.com/advplyr/audiobookshelf/blob/v2.38.0/server/routers/ApiRouter.js),
[batch metadata controller](https://github.com/advplyr/audiobookshelf/blob/v2.38.0/server/controllers/LibraryItemController.js)
and [book model](https://github.com/advplyr/audiobookshelf/blob/v2.38.0/server/models/Book.js).
Contract fixtures include minified library pages, unordered expanded-item batches,
playable and excluded tracks, and changed or incomplete remote inventories.
Gestdown's [download controller](https://github.com/Belphemur/AddictedProxy/blob/dfd2b171e4bd677bb8e9f7bcb15d4bae1bcf52fd/AddictedProxy/Controllers/Rest/SubtitlesController.cs)
also defines individual cataloged season-pack entries. Whole archive packs remain
excluded. Credential-free OpenSubtitles file redirects are limited to the two
supported HTTPS download hosts; credentialed API requests cannot cross origins.

## Performance and limitations

An offline 5,000-file inventory and 3,200-release-cache benchmark used about 67 MiB
peak process memory on Windows. An illustrated-source sample produced a verified
33 MB JPEG archive from 66 source images in 32 seconds with 229 MB peak memory in a
one-CPU, 1 GB container. These are measured examples, not universal resource bounds.
Archive work, scans, retries and concurrency have explicit limits. External source
latency, challenges, incomplete metadata and large libraries can still cause delays.

See [replacement boundaries](../REPLACEMENT_REVIEW.md), [reader accounts](READER_ACCOUNTS.md),
[native reading](NATIVE_READING.md) and the [release checklist](../PUBLIC_RELEASE.md).
Keep existing managers and their data until the workflows you use are verified.
