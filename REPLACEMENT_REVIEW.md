# Replacement boundaries

## Video management in 1.0

Stories on Hand manages requests, discovery, monitoring, downloads, imports and subtitles for movies, TV and anime. Keep your media server and download clients. Before retiring another manager, compare your workflows with the table below and rehearse the switch with disposable files.

| Area | Tested coverage | Limits |
| --- | --- | --- |
| Accounts | App permissions, private requests, delegated actions and visibility remain mandatory. An isolated Jellyfin 12.4.0 account returned the expected folder, playback and download permissions. Removing the identity link stopped the lookup. | Plex title metadata and Emby policy checks use fixtures. They do not certify entire servers. Check playback and age controls in the player separately. |
| Downloads | Isolated SABnzbd 5.2.0 processed a fictional NZB on a local NNTP fixture. The adapter reported 100%, returned the import path and the file matched all 200,000 expected bytes. Offline qBittorrent checks cover transfer recovery. | The SABnzbd test ends at import handoff. Separate tests exercise library publication. No claim of live provider or tracker availability. |
| Subtitles | A loopback HTTP fixture checked OpenSubtitles selection and file delivery for both English tracks of one episode, rejecting unrelated language and track variants. Worker tests cover fallback and opt-in verified upgrades without overwriting originals. | Provider availability, account quotas and production credentials require local verification. PGS OCR and speech conversion are bounded. Translation covers pasted SRT excerpts. |


## Video release review

Use the video build for movies, TV and anime.

| Reference | Covered in this release line | Remaining validation or limits |
| --- | --- | --- |
| [Sonarr](https://wiki.servarr.com/sonarr/settings) and [Radarr](https://wiki.servarr.com/radarr/settings) | Requests, release timing, profiles, destination selection, queue matching, imports and recovery | Rehearse migration and seeding with each client and filesystem. Hard links require compatible storage. Cinema dates alone never authorize a download. |
| [Prowlarr](https://wiki.servarr.com/prowlarr/indexers) | Built-in catalog, saved connector discovery, direct Newznab and Torznab feeds | Imported catalog entries start disabled. Re-enter masked credentials manually. Review limits, tags and application profiles before enabling. Other direct providers use scheduled searches. FlareSolverr checks service readiness only. |
| [Profilarr](https://github.com/Dictionarry-Hub/profilarr) | Profile and custom-format import with validation and scoring | Unsupported conditions need review. Automatic synchronization with every upstream profile database has not been verified. |
| [Seerr](https://github.com/seerr-team/seerr) | Roles, requests, approval rules and history migration | Only verified usage carries over. Administrator grants stay local. Test the exact source version. |
| [Bazarr](https://github.com/morpheus65535/bazarr) | Embedded subtitle inspection, supported subtitle providers, cleanup and recovery | Some providers require credentials. Provider coverage, bitmap formats and in-place subtitle replacement are limited. |

### Checking a migration

1. In Settings, open Indexers and preview the saved Prowlarr connection. Import a compatible provider into the catalog. Review and test it before enabling. The first active catalog provider puts the saved connector on standby.
2. Check the release country in System. The setup wizard suggests a country from instance settings or the browser. A fallback country still requires a confirmed home release.
3. In System, download `effective-settings.json` for setup and import mode. It contains no account settings or credentials. The database takes precedence over bootstrap defaults.
4. In Errors & Logs, unreviewed incidents include historical reports. Check the latest status and time before retrying a job. Reviewing a report never retries a transfer.



## Remaining work for 1.0

- **Library operations.** Verify in-place naming, edition conflicts, folder moves and recovery on supported filesystems. Library tools now exposes the rename and move previews for existing videos. Manual imports can preview a filename preset for one video.
- **Monitoring.** Requests now support season selection with an independent future-season option. Test alternate episode orders, specials, packs across seasons and anime numbering.
- **Downloads.** Check failed transfers, retries, hardlinks, seeding cleanup and client restarts. Test a temporarily missing transfer and verify only the exact original can reconnect. Job history retains up to 10,000 changes across surviving jobs.
- **Provider coverage.** Verify direct indexers, custom formats, subtitle upgrades and service-specific limitations.
- **Release acceptance.** Test supported upgrades, permissions, rollback, mobile accessibility and large libraries.

See the [1.0 acceptance checklist](docs/V1_ACCEPTANCE.md) for the complete video release gates.

| Workflow | Implemented | Boundaries |
| --- | --- | --- |
| Seerr-style requests | Video categories, personal discovery, media-server sign-in, linked identities, per-member quotas/approvals, selected seasons, collections, private issues/notifications, shared status with hidden owners, admin user filters, migration previews/history | Independent HD/4K requests, six delegated request/issue capabilities, browser Web Push, instance preferences and bounded diagnostics are implemented. Advanced folder/profile changes and deletion of others’ history stay administrator-only. |
| Television and anime | Aired-episode expansion, additive season scope, ongoing monitoring, per-episode library status, failed-copy handling, native custom-format scoring and runtime limits, optional RSS, upgrades and verified season packs | Single/multi-season and absolute-anime packs require an exact verified episode map and aired scope. Returning-show seasons can qualify. Since 0.9.38, searches can also try consecutive verified anime episode ranges. Conflicting absolute ranges disqualify a season match. Earlier copies stay by default; replacement, hardlinks and existing-name changes require separate explicit controls and playback/permission checks. |
| Movies | Identity/year checks, collection requests and monitoring, native client dispatch, guide profiles, automatic destinations/naming, runtime-size rules, manual versions and opt-in upgrades | Existing source quality can be reviewed and adopted as a measured, explicit baseline. Unreviewed source quality is never guessed from resolution alone. Upgrade monitoring and earlier-copy replacement are separate choices. |

## Manager-by-manager check

The upstream links describe the workflows used for comparison. The named tests exercise the Stories on Hand implementation with isolated data. A passing fixture does not certify a particular installation or every provider.

| Manager | What to exercise in Stories on Hand | Difference to check on your server |
| --- | --- | --- |
| [Sonarr](https://wiki.servarr.com/sonarr/library) | Monitor one episode, import a multi-episode pack, inspect the season path and apply a per-profile PROPER/REPACK rule. See `test_season_packs`, `test_season_requests` and `test_video_revisions`. | Whole-library moves have a read-only preview. Verified video titles can move between approved writable folders, including across filesystems. Interactive import is limited to approved staging paths and known acquisition jobs. Video list intake covers TMDB, Trakt and IMDb. |
| [Radarr](https://wiki.servarr.com/radarr/library) | Request a collection or a specific cut, apply the regional release window, preview the name and check a corrected release at the quality cutoff. See `test_collection_requests`, `test_video_editions`, `test_release_timing` and `test_video_revisions`. | Separate requests support parallel cuts at the same quality. Cross-volume title transfers verify copies before removing originals. Whole-library execution remains a gap. |
| [Seerr](https://docs.seerr.dev/using-seerr/users/editing-users/) | Import verified members’ requests and optionally lists and HD/4K request restrictions. Apply movie and shared TV/anime season limits and confirm the stricter local rule still wins. See `test_history_migration`, `test_request_visibility` and `test_request_policy`. | Imported rules never grant roles or quota exemptions. Reported lifetime usage and rolling usage reconciled against dated requests can transfer. Unverified rolling usage is flagged. Administrative entitlements stay local. Finite series limits require explicit season or episode selections. Reviewed season additions to already-approved requests need an administrator. Validate the migration against actual supported Seerr releases before cutover. |
| [Bazarr](https://wiki.bazarr.media/Additional-Configuration/Settings/Subtitles/) | Search a missing or removed subtitle, preview cleanup, skip a wrong release and restore it. Opt in to find hash-verified alternates for recent managed SRTs. See `test_subtitles`, `test_subtitle_timing` and `test_subtitle_routes`. | Verified alternates keep the original sidecar. The player may require choosing the alternate manually. Configured providers support explicit short-clip speech-to-SRT and text translation. Broader score-based upgrades, full-track automation and provider coverage remain gaps. |

## Subtitle and edition checks

Native subtitle acquisition uses Gestdown and optional administrator-owned
OpenSubtitles/SubDL API keys. It has language/forced/HI preferences, exact-release or
hash-based automatic selection, manual alternatives, embedded/existing subtitle
detection, paged status, bounded retries and no-overwrite SRT sidecars. The wider
Bazarr provider ecosystem and in-place replacement of subtitle files remain gaps. Local OCR supports bounded Blu-ray PGS windows, not all bitmap formats. New SRT downloads support bounded delay/frame-rate conversion, a
three-cue preview and explicit save without a second provider download. Video folders
can override server languages; explicit title preferences take precedence.
A manual alternate-subtitle search requires review and saves a separate SRT. Existing
files are never overwritten. SubDL forced-only matching is unavailable because
its documented response does not prove that flag. Keep Bazarr installed until
the providers you use are accepted.

Movie cut intent is explicit and locked after acquisition starts. Selected cuts
need release/filename evidence; unknown editions never count as theatrical.
Imports add Plex-compatible edition markers. Each named cut has a separate request within HD or 4K.

## Selection and import contract

- Ordinary requests choose an approved destination and effective profile. Native jobs dispatch directly to download clients.
- Identity, language, quality, file limits and supported custom formats remain
  enforced when trying alternate searches. A broader query never disables matching.
- Confirmed failed copies are excluded and retried within bounds. Ambiguous client
  submission is quarantined rather than automatically submitted again.
- Single/multi-season and absolute-anime packs are validated as an exact episode
  set before publication. Incomplete, extra or ambiguous episodes fall back to individual jobs.
- Delivery starts paused on new installs, uses isolated folders by default and
  requires explicit approved writable mounts for shared libraries. Source downloads
  and seeding files are preserved. New library targets never overwrite existing files. Verified earlier managed copies may be retired only through the separately enabled upgrade policy; filename changes have a background preview, exact-title confirmation and recovery journal.
- Review the files and matching request selections before confirming removal.
  Check recycle bin retention first. A zero-day window disables recovery.

## Choosing which managers to retire

For a new installation, keep your download clients and the applications
that play the media. Configure a writable test library, complete a request,
and open the resulting file in your own player. Pause the former manager for that
library while evaluating automatic imports.

| If you rely on this workflow | What to verify before switching |
| --- | --- |
| Release monitoring | Pick a regional movie release window and per-protocol delays, then check the next eligible time. Test custom scoring and repacks against your own profiles. |
| Television packs | Confirm canonical numbering in the destination, including combined files and specials. Review ambiguous scene numbering manually. |
| Bulk changes | Preview the affected titles and their destination or quality settings. A change to the destination for future imports does not relocate existing media. |
| Subtitle automation | Test a new sidecar, a title override and a manual two-point timing preview. PGS OCR and speech conversion require supported inputs. Translation works on pasted SRT excerpts. Full-track automation and other bitmap formats remain outside this release. |
| Download clients | SABnzbd and qBittorrent have native dispatch. Transmission, Deluge and NZBGet require additional adapters. |

## Verification and release

Automated checks use fictional accounts, generated images/media and temporary
libraries. A separate demo contains fictional, read-only data. Clean installation,
restart, authorization, file safety, source packaging and responsive UI checks are
separate from real provider/operator acceptance. See the
[release review](docs/RELEASE_REVIEW.md) and [release gate](PUBLIC_RELEASE.md).

Keep existing application data until the owner has accepted the replacement.
Testing never authorizes stopping, deleting or migrating connected services.
Documented unsupported workflows and external-source access limits remain visible;
a public source repository does not make them complete.
