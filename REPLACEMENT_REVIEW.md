# Replacement boundaries

Stories on Hand provides native discovery, requests, acquisition and new-file
library delivery. It is an early release with explicit compatibility limits,
not a blanket claim of parity with every mature media manager.

| Workflow | Implemented | Boundaries |
| --- | --- | --- |
| Seerr-style requests | Nine categories, personal discovery, media-server sign-in, linked identities, per-member quotas/approvals, selected seasons, collections, private issues/notifications, shared status with hidden owners, admin user filters, migration previews/history | Independent HD/4K requests, six delegated request/issue capabilities, browser Web Push, instance preferences and bounded diagnostics are implemented. Advanced folder/profile changes and deletion of others’ history stay administrator-only. |
| Books and audiobooks | Work/edition/ISBN/author evidence, internal EPUB validation, M4B/recording preferences, complete paginated catalog series, future catalog monitoring, approved folders and native reader accounts | Catalog totals and translations depend on providers. Native reader permissions cover whole libraries, with explicit grants for restricted profiles. Stock Kavita versions that log invitation tokens require safe-version verification before automatic invitations. |
| Television and anime | Aired-episode expansion, additive season scope, ongoing monitoring, per-episode library status, failed-copy handling, native custom-format scoring and runtime limits, optional RSS, upgrades and exact single-season packs | Single/multi-season and absolute-anime packs require an exact verified episode map and aired scope. Returning-show seasons can qualify. Earlier copies stay by default; replacement, hardlinks and existing-name changes require separate explicit controls and playback/permission checks. |
| Movies | Identity/year checks, collection requests and monitoring, native client dispatch, guide profiles, automatic destinations/naming, runtime-size rules, manual versions and opt-in upgrades | Existing source quality can be reviewed and adopted as a measured, explicit baseline. Unreviewed source quality is never guessed from resolution alone. Upgrade monitoring and earlier-copy replacement are separate choices. |
| Illustrated chapters | Existing connector integration plus original optional public-page adapters, incremental chapter lists, pinned identities, compact JPEG CBZs, canonical-source recognition and restart cleanup | Two public chapters per native source passed isolated download/import/JPEG/identity checks. Existing connector archives from both sources also passed cached retrieval/import. Access varies by chapter/client/installation. Existing connectors are retained. Restricted/paywalled/challenge-only pages are never bypassed. |
| Free sources | Searchable Standard Ebooks and explicitly licensed Archive films; native supported EPUB/MP4 import, attribution and source confirmation; optional Gutenberg metadata | No ads, trials or subscriptions. Gutenberg EPUB imports recheck declared rights, book identity, language and an actually offered file on an official mirror. Provider availability and jurisdiction-specific rights still apply. |

## Manager-by-manager check

The upstream links describe the workflows used for comparison. The named tests exercise the Stories on Hand implementation with isolated data. A passing fixture does not certify a particular installation or every provider.

| Manager | What to exercise in Stories on Hand | Difference to check on your server |
| --- | --- | --- |
| [Sonarr](https://wiki.servarr.com/sonarr/library) | Monitor one episode, import a multi-episode pack, inspect the season path and apply a per-profile PROPER/REPACK rule. See `test_season_packs`, `test_season_requests` and `test_video_revisions`. | Whole-library moves have a read-only preview. Verified video titles can move between approved writable folders, including across filesystems. Interactive import is limited to approved staging paths and known acquisition jobs. Video list intake covers TMDB, Trakt and IMDb. |
| [Radarr](https://wiki.servarr.com/radarr/library) | Request a collection or a specific cut, apply the regional release window, preview the name and check a corrected release at the quality cutoff. See `test_collection_requests`, `test_video_editions`, `test_release_timing` and `test_video_revisions`. | Separate requests support parallel cuts at the same quality. Cross-volume title transfers verify copies before removing originals. Whole-library execution remains a gap. |
| [Seerr](https://docs.seerr.dev/using-seerr/users/editing-users/) | Import matched users’ history, test another member’s visibility and apply separate rolling title limits per category and member. See `test_history_migration`, `test_request_visibility` and `test_request_policy_api`. | TV allowance counts shows. Explore and Where to watch use account-level defaults for language and streaming country. Local members sign in after accepting administrator invitations. Administrators can update delegated permissions for several members together. |
| [Bazarr](https://wiki.bazarr.media/Additional-Configuration/Settings/Subtitles/) | Search a missing or removed subtitle, preview cleanup, skip a wrong release and restore it. See `test_subtitles`, `test_subtitle_timing` and `test_subtitle_routes`. | Existing SRT files can be previewed, retimed and downloaded as corrected copies. Repeated misses are retried less often. Automatic upgrades, speech recognition, translation and broader provider coverage remain gaps. |
| [Shelfmark](https://github.com/calibrain/shelfmark) | Import matched history, check editions, Calibre inventory and transfer a private reading shelf. See `test_reading_history`, `test_reading_identity`, `test_calibre_inventory` and `test_reading_shelves`. | Numeric Hardcover lists can opt into ebook requests. Hardcover reading-status shelves, additional sources and OIDC/proxy/Calibre-Web authentication remain gaps. |
| [Suwayomi](https://github.com/Suwayomi/Suwayomi-Server) | Compare the publisher identity, switch one supported series, monitor the next chapter and check the CBZ in your reader. See `test_native_cutover`, `test_mangadex` and `test_native_chapter_scope`. | Mihon/Suwayomi backup titles can be reviewed and added to shelves for supported publisher URLs. Extension execution, reading-progress migration and external trackers remain gaps. Connector chapter lookup tries known alternate titles with exact matching. |

[Chaptarr](https://github.com/Chaptarr/chaptarr) and Readarr are book-management
references. Stories on Hand already matches books by work and edition, monitors
series and author collections, validates EPUBs and offers opt-in conversion of
new MP3/FLAC imports into chaptered M4Bs. Existing-library audio edits, automatic
cover embedding and other conversion formats remain separate. The upstream
Chaptarr roadmap also includes planned workflows; compare
published features separately from its roadmap. See
[edition matching, series monitoring and delivery boundaries](docs/READING_ENGINE.md).
Prowlarr, download clients, media servers and readers remain connected backends.

## Native subtitles and audiobook libraries

Native subtitle acquisition uses Gestdown and optional administrator-owned
OpenSubtitles/SubDL API keys. It has language/forced/HI preferences, exact-release or
hash-based automatic selection, manual alternatives, embedded/existing subtitle
detection, paged status, bounded retries and no-overwrite SRT sidecars. The wider
Bazarr provider ecosystem, in-place replacement of existing subtitle files and OCR remain gaps. New SRT downloads support bounded delay/frame-rate conversion, a
three-cue preview and explicit save without a second provider download. Existing
files are never overwritten. SubDL forced-only matching is unavailable because
its documented response does not prove that flag. Keep Bazarr installed until
the providers you use are accepted.

Movie cut intent is explicit and locked after acquisition starts. Selected cuts
need release/filename evidence; unknown editions never count as theatrical.
Imports add Plex-compatible edition markers. Each named cut has a separate request within HD or 4K.

Alternate television numbering is administrator-reviewed and bound to canonical
episode IDs. Catalog groups propose numbers; they never activate themselves.
Saving alternate season numbers switches release-pair matching to that order;
unmapped pair releases wait for review. Reviewed absolute numbers and daily dates
are independent; duplicate alternate pairs/absolute numbers/dates are rejected.
Season counts never establish anime absolute numbers. Output folders and episode
names remain canonical. A verified season pack can contain a single file for
multiple consecutive episodes. For example, S01E01-E03 and S01E01E02E03 each
identify episodes 1 through 3. The importer stores one file and credits all three
episodes. Conflicting, overlapping, and alternate-numbered ranges require review.

Audiobookshelf is an authenticated library source with approved library selection,
background metadata sync, exact edition checks, verified local audio-file mapping,
public item links and explicit or opt-in import rescan notifications. It retains
its own accounts, permissions, playback, progress, metadata editing and conversion.
It is not a new player or a silent account migration. These controls start off.

## Selection and import contract

- Ordinary requests choose an approved destination and effective profile. Prowlarr
  remains the indexer connector; native jobs dispatch directly to download clients.
- Identity, language, quality, file limits and supported custom formats remain
  enforced when trying alternate searches. A broader query never disables matching.
- Confirmed failed copies are excluded and retried within bounds. Ambiguous client
  submission is quarantined rather than automatically submitted again.
- Single/multi-season and absolute-anime packs are validated as an exact episode
  set before publication. Incomplete, extra or ambiguous episodes fall back to individual jobs.
- Delivery starts paused on new installs, uses isolated folders by default and
  requires explicit approved writable mounts for shared libraries. Source downloads
  and seeding files are preserved. New library targets never overwrite existing files. Verified earlier managed copies may be retired only through the separately enabled upgrade policy; filename changes have a background preview, exact-title confirmation and recovery journal.
- Administrator deletion requires a file preview and exact title confirmation.
  It retains requests, recommendation history, unrelated files and download sources,
  and suppresses reacquisition until an administrator deliberately resumes it.

## Identity, privacy and connected readers

Accounts can originate from connected Plex, Emby or Jellyfin identities or from an
administrator's one-time local invitation. Names/emails alone never merge people.
Existing-account linking requires proof. There is no public account registration.
Ordinary members never receive other requesters'
identities or private issue conversations. Content restrictions apply on the server,
including persisted catalog records, direct links, notifications and acquisition.

Stories on Hand can read matched DRM-free EPUB text itself and save progress
by account and edition. A private OPDS catalog provides standard EPUB downloads
to compatible reading apps with revocable device credentials. It does not sync
external reading progress. Administrators can open matched inventory files.
Members can open files from their own requests, from a reading folder an
administrator granted them, or from a per-title allow. A grant never overrides
an age limit, a category limit, or a per-title deny. Revoking a grant or an
allow signs that member's OPDS devices out. PDF, illustrated formats, full EPUB typography,
bookmarks, annotations, OPDS search discovery, and device integrations beyond
basic OPDS remain separate milestones. No existing reader or sign-in is retired.

Kavita/Grimmory are optional connected readers. Default grants create ordinary
native members asynchronously; limited profiles require reviewed whole-library
access. Native credentials are encrypted and write-only in ordinary settings.
Existing native administrators retain independent privileges. See
[reader accounts](docs/READER_ACCOUNTS.md) for tested version/privacy boundaries.

## Remaining work for a complete replacement

See the [1.0 acceptance checklist](docs/V1_ACCEPTANCE.md) for the full
manager-by-manager release gates.

1. **Readers.** Add configurable folder access, faithful EPUB rendering and contents, PDF and CBZ/mobile
   chapter readers, bookmarks and notes, and opt-in migration of shelves and
   progress. Test real Android/iOS OPDS apps. Add external progress or e-reader
   sync only through explicitly supported protocols.
2. **Library operations.** Queued whole-folder moves now page every file, copy
   and verify before deleting an original, refuse overwrites and active playback,
   and recover after a restart. A staging folder can be matched to wanted items
   and imported as one confirmed batch. A library-wide duplicate and edition
   report groups paths by provider id or ISBN and does not delete or merge files.
   Still open: interactive renaming of unknown files, metadata and cover repair,
   and a full grab/import/failure history.
3. **Acquisition parity.** Finish advanced movie and series monitoring, tricky
   episode ordering and pack matching, publisher-specific manga and webtoon
   coverage, and better failure/retry recovery across the retained clients.
4. **Books, audiobooks and subtitles.** Close the Calibre editing/conversion
   gaps, audiobook metadata/device and progress workflows, and subtitle providers,
   automatic upgrades, OCR/transcription/translation if in scope.
5. **Release acceptance.** Verify fresh install, migration, upgrade and recovery,
   complete lawful fixture transactions with configured connectors, mobile and
   keyboard use, permissions and performance on large libraries. Mark unsupported
   workflows clearly before asking anyone to uninstall the former managers.

Prowlarr, download clients and Plex/Emby/Jellyfin remain backends. Replacing
video playback is a separate project. Reader age-access changes remain on hold.

Existing-library recognition uses native Plex, Emby and Jellyfin provider IDs,
actual files and bounded bibliographic metadata. Identical approved container
paths need no translation; different views of the same physical folder use an
administrator mapping. Automatic mode uses one healthy server with fallback,
reducing duplicate scans. Unidentified or ambiguous books and chapters remain
unmatched; similar names are not sufficient evidence. Reader age-access
improvements are explicitly on hold; existing reader restrictions are preserved.

## Choosing which managers to retire

For a new installation, keep Prowlarr, your download clients and the applications
that play or read the media. Configure a writable test library, complete a request,
and open the resulting file in your own player. Pause the former manager for that
library while evaluating automatic imports.

| If you rely on this workflow | What to verify before switching |
| --- | --- |
| Release monitoring | Pick a regional movie release window and per-protocol delays, then check the next eligible time. Test custom scoring and repacks against your own profiles. |
| Television packs | Confirm canonical numbering in the destination, including combined files and specials. Review ambiguous scene numbering manually. |
| Bulk changes | Preview the affected titles and their destination or quality settings. A change to the destination for future imports does not relocate existing media. |
| Calibre | Inventory reads approved libraries. Calibre database edits, device push and ebook conversion are separate workflows. |
| Subtitle automation | Test a new sidecar, a title override and a manual two-point timing preview. OCR, automatic translation and the broader third-party provider catalog remain gaps. |
| Native illustrated reading | Test each publisher you use, including the language and the latest chapter. Native source support is per publisher. An arbitrary third-party extension cannot be imported as a native adapter. |
| Download clients | SABnzbd and qBittorrent have native dispatch. Transmission, Deluge and NZBGet require additional adapters. |
| Reader and player access | Verify the receiving application's library scan and account permissions. Those applications continue to provide playback, reading and user progress. |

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
