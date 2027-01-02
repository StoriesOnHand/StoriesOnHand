# Development status

The [latest release](https://github.com/StoriesOnHand/StoriesOnHand/releases/latest)
covers movies, TV and anime. See [What’s New](https://demo.storiesonhand.com/settings?tab=updates)
for the deployed version and [release maintenance](docs/RELEASE_MAINTENANCE.md)
for the build and retention process.

## Supported workflows

- Plain-language administrator problem reports, grouped repeated errors,
  filterable history, matching on-screen/container-log references, optional
  safe technical details and links to affected Activity jobs.
- Guided first launch with a private one-time claim code, administrator creation,
  resumable service/folder/language steps and a paused final review.
  Existing configurations are preserved and are not forced through onboarding.
- Two optional media parents in the starter, per-client completed-download path
  mappings and automatic inventory of mapped video folders.
- Native Plex, Emby and Jellyfin inventory, approved folder mapping and automatic
  single-server matching with fallback. No media duplication is needed.
- Independent HD/4K requests, administrator profile/folder overrides and selected
  season scope with isolated worker identities.
- Single/multi-season and absolute-anime packs with verified episode maps.
  Fully aired seasons of returning shows are eligible.
- Quality cutoffs, feed-driven upgrades, bounded fallback searches, separately
  enabled verified replacement and optional video hardlinks.
- Background existing-file naming previews and reviewed existing-copy baselines,
  with durable recovery, playback checks and exact-title confirmation.
- Six delegated request/issue capabilities; other requesters remain private and
  advanced routing and other users’ history deletion stay administrator-only.
- Private browser Web Push, encrypted instance preferences, catalog defaults and
  proxy settings, bounded diagnostics and installed-version information.

## Deferred work and external constraints

Verify provider coverage, alternate episode ordering, real transfer recovery and
migration before retiring an existing manager. See the [video acceptance checklist](docs/V1_ACCEPTANCE.md).
