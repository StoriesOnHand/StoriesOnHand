# Stories on Hand 1.0 acceptance checklist

## Video management in 1.0

Stories on Hand manages requests, discovery, monitoring, downloads, imports and subtitles for movies, TV and anime. Keep your media server and download clients. Before retiring another manager, compare your workflows with the table below and rehearse the switch with disposable files.

| Area | Tested coverage | Limits |
| --- | --- | --- |
| Accounts | App permissions, private requests, delegated actions and visibility remain mandatory. An isolated Jellyfin 12.4.0 account returned the expected folder, playback and download permissions. Removing the identity link stopped the lookup. | Plex title metadata and Emby policy checks use fixtures. They do not certify entire servers. Check playback and age controls in the player separately. |
| Downloads | Isolated SABnzbd 5.2.0 processed a fictional NZB on a local NNTP fixture. The adapter reported 100%, returned the import path and the file matched all 200,000 expected bytes. Offline qBittorrent checks cover transfer recovery. | The SABnzbd test ends at import handoff. Separate tests exercise library publication. No claim of live provider or tracker availability. |
| Subtitles | A loopback HTTP fixture checked OpenSubtitles selection and file delivery for both English tracks of one episode, rejecting unrelated language and track variants. Worker tests cover fallback and opt-in verified upgrades without overwriting originals. | Provider availability, account quotas and production credentials require local verification. PGS OCR and speech conversion are bounded. Translation covers pasted SRT excerpts. |


The release covers movies, TV shows and anime. Use the migration checks below to verify the workflows, permissions, history and media you rely on. A feature name, screenshot or successful
unit test alone is not parity. Each workflow needs a reproducible test, verified
behavior on supported versions, and a documented path from the existing setup.
Maintain a versioned, feature-by-feature inventory as upstream apps change.

| Replacement target | Workflows covered by the 1.0 acceptance checks |
| --- | --- |
| Sonarr, Radarr | Full import and monitoring lifecycle for single titles, episodes, seasons, packs, anime and collections. Alternate ordering, specials, editions, corrections and upgrades. Complete quality, custom-format and size policies, list intake, calendar, queue and client recovery. Match, rename, move and reclaim existing libraries safely, including hardlinks and cross-volume files. |
| Seerr | All request, approval, quota, blocklist, issue, discovery, watchlist and notification workflows, with delegated administration and privacy. Retain matched identities, request history and per-user entitlements on migration. Verify linked identity access and app availability using fixture accounts within the scope above. |
| Bazarr | Per-language and per-library profiles, embedded and sidecar detection, missing/forced/HI and upgrades, provider fallback, integrations, retiming, history, blacklist, cleanup and restore. Verify OCR, transcription and translation workflows that are in the supported feature inventory. |

Download clients and Plex/Emby/Jellyfin are retained backends in the
management release. A separate project can replace video players, transcoding
and playback sync. Scope version-specific, plug-in and subscription-dependent
upstream workflows in the acceptance inventory rather than claiming support
for an unavailable provider or undocumented API.

Bulk move regression tests cover identical destination conflicts before copying and after publishing, including preservation of unrelated staging files.

An isolated restart after the first source unlink tests import history, inventory paths, moved count, seeding link preservation and an unfinished subtitle across two recovery passes.

Linux fixtures verify the in-memory inventory after a second unlink fails, after restart recovery and after retrying the remaining subtitle alone.

A Linux anime fixture checks both release numbering systems together, rejects a conflicting file before publishing and verifies the corrected canonical paths. The cross-season Linux media fixture rejects extra season-zero files and contradictory TV labels before library publication, then imports the corrected pack. A separate case opts into Season 00 and imports an explicitly labeled mixed pack to Season 00 and Season 01 folders. Expansion tests retain the regular-only fallback. Generic extras, absolute-only specials and ambiguous mappings are unsupported.

Synthetic Sonarr and Radarr previews cover duplicate tier and member IDs, invalid cutoff types, nested or disabled group members and unknown rules. Custom format tests verify negated size conditions at both boundaries and refuse unavailable byte counts.

Synthetic feed checks verify duplicate GUIDs within and across providers, a failure during assessment, retry expiry without timer extension and recovery from a transient source failure.

Synthetic upgrade checks cover a manual selection, a changed job, a newly blocked candidate and a failure cooldown during verification. A reused release ID cannot overwrite the current copy’s quality evidence.

Synthetic scheduled upgrade searches cover a pending manual release, new block, failure during provider lookup, baseline identifier reuse and successful selection from fresh results alongside cached choices.

0.9.86 tests in test_operations.py cover duplicate list entries, cross-type IDs, mismatched and excluded titles, partial outages and saved failure status using fictional data.

0.9.87 fictional Plex watchlists exercise partial catalog failure, blocked titles, recovery, page retry timing and disconnect during an outage in test_plex_watchlist.py.

0.9.88 test_season_packs.py covers a single episode alongside another season’s range, alternate search labels, exact scoring, import and rejection of ambiguous files.

0.9.89 tests cover conflicting anime season and absolute labels in release scoring and pack reconciliation. Boundary labels are removed before child quality checks.

0.9.90 tests in test_arr_migration.py and test_custom_formats.py cover source-specific indexer flags, review-only imports, missing evidence, explicit empty lists and negated conditions.

0.9.91 tests cover partial audio tags, provider precedence, separate subtitle labels, title words and one language scan across multiple scoring rules.

0.9.92 fictional subtitle tests verify exact provider fallback, wrong-language and forced-track exclusions, retry delays and restart interruption.

0.9.93 subtitle tests cover invalid scores, unknown hearing flags, alternate files appearing during search, and edits during identical downloads.

0.9.94 bulk move tests cover identical replacements after interruption, source identity changes and a second interruption before catalog commit.

Isolated client recovery checks used a preexisting fictional file with qBittorrent 5.2.4 and a paused fictional submission with SABnzbd 5.2.0. Recovery found the same submission after restart. Filtered SABnzbd counts matched the returned rows. Regression tests reject inconsistent counts in queue and history. Live downloads were excluded.

Isolated mixed-feed tests cover catalog outages, direct feed recovery and minimum seeder changes between polls. Quality policy tests check upgrade cutoffs and minimum scores separately.

## Workflow evidence and installation checks

Use the [manager-by-manager review](../REPLACEMENT_REVIEW.md) for the current
implementation and fixture tests. Before switching services, verify the installation and external providers you use against the checks below. Inventory each supported upstream release's
documented workflows and verify them before marking a target complete.

| Replacement | Open work or verification needed |
| --- | --- |
| Sonarr and Radarr | Two Linux temporary filesystems passed queued moves, recovery and retry, including a worker exit after the recovery commit. Verify deployment-specific filesystems separately. Verified alternate ranges with concurrent absolute anime labels across two seasons. Fictional movie and series profile checks cover resolution and Blu-ray source scoring, 4K variants, explicit pixel dimensions and conflicting labels. Exercise imports, hardlinks, corrections, upgrades, list intake and client recovery against real supported clients. |
| Built-in indexers and quality profiles | Verify catalog imports, provider tests, direct search, feed updates, quality cutoffs and supported custom formats. Document unsupported rules. |
| Seerr | The preview and confirmed policy import passed against an isolated Seerr 3.5.2 instance with fictional linked users and explicit, inherited, unlimited, and lifetime quotas. Fixture tests cover lifetime usage and rolling usage that reconciles with dated requests. A temporary SQLite migration with synthetic Seerr responses also verifies simultaneous expirations after confirmation. An isolated Seerr 3.5.2 server with four fictional movie requests (two simultaneous, one later, one already expired) reported 3, 1 and 0 units after advancing request ages by zero, five and seven days. Stories on Hand matched those totals using the original API records. Explicit and inherited TV limits of five seasons per seven days on the isolated server reported 5, 2 and 0 used at the same checkpoints. A separate SQLite confirmation test verified that three seasons become available at the first expiry and the initial import makes no new charges. Verified helpers have per-member request and issue permission suggestions with separate administrator confirmation. An isolated Seerr 3.5.2 API returned the expected permission masks for nine fictional accounts including restricted, helper and administrator roles. Local tests cover shared member matches, stale previews, unknown flags and delegated approval without requester identity or release access. No live permissions were changed. Explicit event masks for four delivery methods can transfer as private drafts. Isolated Seerr 3.5.2 returned an implicit all-events email mask when only Pushbullet and Pushover were set. This ambiguous email choice is excluded. Tests cover shared matches before reading and at save. Mock transport tests cover member isolation, destination edits during delivery, disabled members, queued owner mismatches and category changes. No messages left the test process. Tag match counts and samples are preview-only. An isolated Seerr 3.5.2 database with two manual blocks and one tagged movie returned only the two manual titles for manual and one for blocklistedTags. Unsupported and empty filters returned HTTP 400. Fictional adapter tests cover mixed responses, repeated pages and conflicting samples. Unverified usage, administrative roles, destinations and tag block rules do not transfer. Fictional linked accounts retained imported request ownership and private issue replies. Disabled groups stayed separate during manual linking and directory sync. Verify requests and app handoff permissions on each retained media server. |
| Bazarr | Verify your chosen providers and opt-in upgrade policy. Supported PGS OCR, configured-provider speech-to-SRT and translation are bounded, explicit operations. The translation panel supports pasted SRT excerpts only. Translation tests cover overlapping cues, exact millisecond timing, formatting removal and out-of-order starts. An isolated browser verified that editing text or changing language clears approval and that only cue text is sent with language and connection choices. Inspect tracks requires fresh permission per speech clip. Speech inspections are bound to the selected title, file version and page. Route tests reject mismatched selections before probing or provider contact. An isolated React browser check verified that track, language, start and duration edits clear the preview and permission, switching files resets inspection, and submission consumes consent. Other bitmap formats and full-track automation are unsupported. Check external provider availability on each installation. Isolated English forced and SDH sidecars verify independent exclusion, restart, restoration of eligibility and history. Route tests cover provider resets. |

Playback guard fixtures cover paused alternate editions on Emby and Jellyfin, multipart Plex videos, incomplete session counts and missing mappings. Actual playback in media clients is an optional owner check outside the 1.0 release criteria.

Fixture and live integration results are separate gates. A feature is not
considered verified just because it has a page, a connector, or a passing
mocked test. Use documented behavior and protocol contracts as references
without copying another application's implementation.

## Audience and permissions release gate

Watchlist fixtures put 65 hidden movies ahead of 49 permitted movies with identical save timestamps. Check both pages, search across pages, direct detail and cover access, and separate account ownership.


- Known external playback limitation from isolated Jellyfin 12.4.0 testing. A fictional restricted
  account showed just the allowed fixture after policy read-back, but playback
  isolation for the unrated fixture failed. The repeat test also failed for an over-limit title. The handoff now requires acknowledgment of its catalog-only scope. Keep the warning visible and never infer playback protection from catalog results. No production
  media, user credentials or server policy were used for this check.
- Isolated SABnzbd 5.2.0 confirmed paused queue progress, exact submission
  recovery and missing-ID reporting using a fictional offline NZB. Completion
  against a live provider remains outside this check.
- Isolated qBittorrent 5.2.4 confirmed managed and shared completion, incorrect
  identity refusal and the import hold using a pre-existing fictional file
  with networking disabled. An isolated restart retained a one-minute limit and
  completion timestamp. Live tracker behavior remains unverified.

- Keep official certification, country, provider advisories, local age review
  and imported metadata as distinct evidence. Age policies cannot turn an
  unknown rating or a category label into a child-safety guarantee.
- Resolve ratings against exact provider IDs or editions. When a series or
  collection has varied ratings, verify the selected season, episode or
  film where evidence exists. Track inheritance and disagreements explicitly.
- Test age-limited identities across discovery, direct links, artwork,
  recommendations, issue and request history, notifications, imports and all external catalog endpoints.
- Review and approve each connector mapping. Export title metadata separately
  from linked-account policy. Use read-back to verify the installed version and
  test catalog visibility with a restricted fixture account after each write. Report unsupported mappings and conflicts. Never silently
  loosen restrictions or overwrite unrelated metadata, access or library locks.
- Verify folder grants, unlinking, revoked device access and independent server
  policies. Media already downloaded to another app cannot be recalled.

Current handoffs cover missing official Plex title ratings and conservative
linked Jellyfin/Emby video ceilings. Jellyfin title NFO export is a preview.
Existing server-specific rating overrides, other regional schemes, and
per-title local age and category rules are not synchronized by these handoffs.

## Extra value beyond parity

- One permission-aware catalog, request queue and management interface for
  movies, TV shows and anime.
- Explain why a title matched, which source supplied its rating, why a release
  was selected, where it will be stored and which player can see it.
- Preview imports, folder rules and deletions. Keep recommendation history,
  preserve seeding, support a configurable recycle window and recover safely
  after restarts. Surface per-transfer progress, ETA and useful error references.

## Jellyfin permission review

The admin review reports linked policy flags only. Fixture coverage checks unknown and malformed fields, administrator exclusion, viewer refusal, response privacy and zero policy writes. Read-back fixtures reject added permissions, dropped fields, malformed unrated lists and numeric substitutions for flags. No flag proves playback protection.

### Optional owner playback check

The installation owner can use a restricted test account and fictional allowed, unrated and over-limit titles in their chosen player. Record the server and player versions, catalog visibility and playback results separately. Do not use private media. This check does not gate 1.0. App authorization, catalog filtering, linked account verification, active-session file protection and independent security review remain required.

## SABnzbd restart recovery

An isolated SABnzbd 5.2.0 process restarted with a paused fictional NZB, no servers and networking disabled. The 0.9.62 adapter recovered the same ID and refused to submit a duplicate. Run `python -B -m unittest discover -s tests -p test_download_completion.py` for simulated queue-to-history handover, incomplete responses, category changes and import readiness. Real provider completion remains unverified.

## Subtitle track recovery

Verified automatic upgrades retain the original and store the new match score. Queue tests check that only completed comparisons are shown and file digests stay private.

The fictional SRT workflow in `tests/test_subtitles.py` writes full English SDH and forced English files beside the same temporary video. It restarts the worker between tracks, rejects a different language, preserves a skipped provider match across rescans, restores that match through the subtitle action and checks that neither file is downloaded again. The separate route suite exercises admin authorization and CSRF. Live provider acceptance remains open.

The FFmpeg fixture in `test_real_embedded_tracks_share_probe_and_ignore_commentary` creates a silent local Matroska clip with English commentary, English forced, English hearing-impaired and French dialogue tracks. Each pair of English requests runs one ffprobe. A manual rescan probes again. A fresh worker honors the changed hearing preference and preserves the file. Provider calls are mocked.

The extraction fixture in `test_subtitle_routes.py` verifies separate English SDH, English forced and French commentary streams with distinct text. Each sample and export must match the selected index. The test checks private caching, filename flags, source integrity and rejection of a changed video.

React Inspect tracks exposes bounded local PGS recognition. Route tests reject text tracks, missing language models and invalid windows. The isolated Linux test suite uses actual Tesseract on synthetic image cues. Test a representative licensed disc collection before claiming broad layout support.

## Managed seeding after worker restart

Pro history exposes a read-only status check for imported managed transfers. Isolated tests cover stalled and stopped states, extended limits, missing or conflicting receipts and detachment during a lookup. The public demo uses a fictional stalled transfer.

An isolated qBittorrent 5.2.4 instance opened a pre-existing nine-byte fictional file without networking. A second process reopened its state with the original completion timestamp and one-minute limit. The client showed 29 seconds while stalled, even after the minimum elapsed. Stopping the temporary fixture via the client updated the counter to 81 seconds. Only the one-minute check passed, and the thirty-day check stayed closed. No transfer was removed. This verifies timer continuity, not automatic stop timing. Regression tests also require a longer positive client limit to pass both time checks.

Run `python -B -m unittest discover -s tests -p test_video_workflows.py` with the test dependencies. A fresh worker reopens a temporary database with a shorter default. The fictional transfer must still satisfy the original duration, stopped state and complete hard-link checks. Detached jobs, duplicate tags and shared receipts added during a client read prevent cleanup. A mocked client receives one cleanup request across consecutive restarts. This fixture simulates elapsed time and does not verify real tracker behavior.

A separate restart fixture reads the committed attempt from another connection during the mocked cleanup. A timeout, HTTP 503 and negative HTTP 200 body all stop further attempts. Job history flags review without returning the transfer hash. A successful response clears that flag.

The admin review tests in `tests/test_activity.py` cover absent, present, contradictory and unavailable client results. Only matching hash and tag observations or two empty results allow acknowledgment. An actor-bound receipt expires after five minutes. The original attempt survives acknowledgment. Stale, duplicate, member and invalid CSRF submissions fail.

## Active transfer checks

Isolated tests cover six concurrent jobs, completion behind two active transfers, private ETA and progress samples, manual series preparation at capacity, and an eligible upgrade behind two thousand newer records. Refresh intervals are targets. Client timeouts and ongoing imports can delay updates.

## Shared torrent restart recovery

Run `python -B -m unittest discover -s tests -p test_missing_transfer.py`. A fresh worker reopens the fixture database and checks a simulated qBittorrent queue. Missing, duplicate, changed and unusable transfers stay blocked. A unique match reconnects once without a submission or client write. Separately, a network-isolated qBittorrent 5.2.4 process restarted with the same temporary state. The 0.9.57 adapter recovered its owned tag and confirmed both owned and shared status against one pre-existing fictional file. There were zero downloaded bytes. The published 0.9.60 admin endpoint also reconnected an isolated shared transfer after a real client restart. Invalid CSRF, member access and a second reconnect were refused. The tag stayed unchanged and one file remained.

## Import history benchmark

Run `PYTHONPATH=. python -B tests/check_availability_history.py` to measure request setup with up to 50,000 fictional jobs. This excludes file checks and browser rendering.

## Shared import benchmark

Run `PYTHONPATH=. python -B tests/check_shared_imports.py` with server dependencies. The fixture measures 15 lookups for 200 episodes sharing ten files across configured paths and completed imports. It then empties one file of each kind and verifies 160 units remain. Local timing excludes database setup, inventory refresh, remote storage and rendering.

## Episode inventory benchmark

Run `PYTHONPATH=. python -B tests/check_episode_pages.py` from the app root with the server dependencies installed. This measures seven first-page loads using 5,000 shows, 50,000 episode mappings and nonempty fictional files reused across pages. Set SOH_FIXTURE_SPAN to 1, 2 or 10 for separate episodes, pairs or a single file per season (default). It checks availability for each of the first 48 shows. The benchmark excludes inventory creation and does not represent remote disk latency.

## Library paging benchmark

Run `PYTHONPATH=. python -B tests/check_library_pages.py` with the server dependencies installed.
The 0.9.45 Windows fixture verified all 94 pages of 4,500 visible movies among
5,000 records with every tenth movie blocked. Every item references the same
small local file. The numbers below are medians of three Flask test client
requests including response parsing, excluding setup, browser and network time.

| Page of 48 | Direct page number | Continuing the list |
| --- | ---: | ---: |
| 1 | 56 ms | 52 ms |
| 10 | 437 ms | 74 ms |
| 50 | 1961 ms | 49 ms |

The first page uses the same request for both columns. Continued pages resume
after the last visible title. Each request still checks access and file
availability. A provisional local target is under 250 ms for continued pages
in this fixture. Network storage, concurrent users, client rendering, restricted
accounts with uncached metadata and ARM hosts need separate measurements.

## Concurrent paging during refresh

Run `PYTHONPATH=. python -B tests/check_concurrent_pages.py` with the server dependencies installed.
Four separate sessions of one fictional owner each follow 94 pages. Three
manifest refreshes run alongside them. The fixture uses 5,000 distinct tiny
movie files and blocks every tenth title. Every page must return the expected
IDs in order with the correct continuation. SQLite integrity must pass.
Both native Linux builders check correctness before staging. Timing is reported
separately because runner speed varies.

| Local fixture on 0.9.107 | Pages overlapping a refresh | Median | p95 | Slowest | Refresh range |
| --- | ---: | ---: | ---: | ---: | ---: |
| Windows | 376 of 376 | 86 ms | 97 ms | 144 ms | 2.91–3.13 s |
| Linux amd64, two CPUs, 512 MiB limit, tmpfs | 296 of 376 | 72 ms | 99 ms | 138 ms | 1.80–1.91 s |

These are single runs including Flask response parsing and excluding setup,
network and browser rendering. Both met a provisional p95 target of 250 ms.
The manifest stayed constant. This does not measure user-specific policies,
changing membership, real network storage or metadata fetches.

## Video upgrade rehearsal

The packaged video hub suite runs on each native Linux release builder. Its isolated fixture signs in to a fresh install, adds an existing request, removes the startup marker and cutoff to simulate the older layout, runs preflight and stages a copy. Two candidate starts check request visibility, paused automation, retry settings, job count and SQLite integrity. The test compares original database bytes and returns to the original store. This uses the candidate binary for both stores. Before staging each native image, run `bash scripts/rehearse_video_upgrade.sh --pull-baseline` and `bash scripts/rehearse_video_upgrade.sh candidate`. This starts version 0.9.105 with fictional data, simulates a missing cutoff, stages a copy with the candidate, reopens that copy in another container and returns to the old image and original database. Each application container runs offline. A second disposable Docker volume holds the library and downloads. The original image indexes a fictional movie linked to a seed file plus two subtitle sidecars. Each boot must find only the library path without reindexing, reject the download path and preserve the files, contents, hard links, ownership and modes. This covers Docker volumes on native Linux runners. Network filesystems and physical power loss require separate verification.

## Keyboard navigation

Run tests/check_import_keyboard.cjs on fresh GET-only demo pages with delay false and true. Verify read-only sample navigation, Escape, focus return and dismissal while a folder is still loading.

Run the exported function in tests/check_search_keyboard.cjs with a fresh Playwright page and the origin of a GET-only fictional demo at phone, tablet and desktop widths. Check both modes for initial focus, reverse tabbing, Escape, focus return, shortcut reopening and an accessible close button.

## Final release gate

- Demonstrate the complete workflow on fictional libraries with fresh install,
  migration, upgrades and rollback, across Linux amd64 and arm64.
- Verify supported backend integrations and the Stories on Hand UI on phones and desktops.
  Exercise large libraries, concurrent operations, transient provider failures,
  access changes and power loss. Publish resource budgets and measured results.
- Independently review authorization and filesystem boundaries, dependencies,
  permissions, accessibility, privacy and data migration. Track defects to
  resolution. Document unsupported cases without promising perfect upstream parity.
- Publish a prebuilt install, release notes, a practical recovery guide, and
  an opt-in cutover checklist. Pause legacy services before replacing their
  writes. Preserve their data until the operator verifies the new setup.

## Repeatable Linux media checks

Run from the app root in a disposable Linux environment with FFmpeg, FFprobe,
the Python dependencies, and a writable /dev/shm on a different filesystem
from the temporary directory. The suite uses fictional media and a temporary database.

```sh
python -B -m unittest discover -s tests -p test_linux_media.py -v
```

All tests must pass without skips. The pack test generates four 720p files per case, checks alternate TV and absolute anime numbering against actual season folders, verifies source bytes and rejects conflicting labels before publication. One simulates an interruption after copying
250 videos and 250 subtitle files to a second filesystem. It verifies recovery,
retry, destination bytes, preservation of the download links and database integrity.
A child process exits after recovery commits but before staging cleanup. Two restarts must preserve the download and destination, remove the verified staging link and retain a healthy database. The subtitle check builds a short MKV and checks English dialogue, forced, SDH and French
track detection, including external sidecars. These checks do not measure live
provider availability, player preferences or physical power loss.

A fictional MKV with an English forced title and no disposition must trigger only the full dialogue search when both tracks are requested. Track inspection tests cover commentary, language conflicts and SDH labels.

Upgrade checks must succeed on a read-only connection while another writer holds a transaction.

Episode checks distinguish first searches from newly eligible retries and verify detached history stays outside the pending counts. Blocked episode review checks confirm a second lookup respects the retry timer and neither lookup submits a download. Search interruption checks cover closed pools, busy result rollback and unexpected failures before submission. Queue rotation checks a new movie alongside 174 fictional episodes without submitting a download.

Guide compatibility checks flag unknown conditions, source or resolution values outside supported ranges, unsupported pattern syntax and unsupported indexer flags. Zero-point overrides never bypass these checks. Quality checks cover administrator access, stale reviews, scheduled refresh, disabled schedules and last-good catalog retention in test_guide_api.

Check manual import with 1,003 files across three pages. Verify keyboard focus stays on the selected preset when its preview loads.
