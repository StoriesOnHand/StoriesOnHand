# Stories on Hand 1.0 acceptance checklist

1.0 means an operator can migrate off the managers below without losing their
workflows, permissions, history or media. A feature name, screenshot or successful
unit test alone is not parity. Each workflow needs a reproducible test, verified
behavior on supported versions, and a documented path from the existing setup.
Maintain a versioned, feature-by-feature inventory as upstream apps change.

| Replacement target | Workflows that must pass before 1.0 |
| --- | --- |
| Sonarr, Radarr | Full import and monitoring lifecycle for single titles, episodes, seasons, packs, anime and collections. Alternate ordering, specials, editions, corrections and upgrades. Complete quality, custom-format and size policies, list intake, calendar, queue and client recovery. Match, rename, move and reclaim existing libraries safely, including hardlinks and cross-volume files. |
| Seerr | All request, approval, quota, blocklist, issue, discovery, watchlist and notification workflows, with delegated administration and privacy. Retain matched identities, request history and per-user entitlements on migration. Confirm playback handoff and availability against each supported server. |
| Shelfmark and book managers | Edition, language and narrator choice, ISBN and duplicate repair, complete author and series monitoring, provider fallbacks, delivery, format conversion and Calibre interoperability. Migrate existing requests and preferences. |
| Suwayomi | Supported publisher catalog/search, language/source choice, migration, chapter monitoring, incremental refresh, chapter selection, archives and offline reading. Verify chapter ordering, retry/recovery, source coverage and tracker/progress migration. Arbitrary third-party extensions require a supported, isolated replacement contract and cannot bypass provider restrictions. |
| Kavita, Grimmory | Shared library permissions, library scans and maintenance, EPUB styling and navigation, PDF and comic/vertical readers, editions/volumes, shelves, bookmarks, annotations, progress, device support and accessibility. Fixture coverage includes reviewed EPUB batches with exact edition matching, Grimmory notes, shelves and EPUB section starts, Kavita CBL series imports, and EPUB/PDF/CBZ delivery via OPDS. Unattended whole-library migration, exact foreign positions and anchors, ordered issue lists and direct device sync remain open. Verify real exports, phone readers and e-readers. |
| Bazarr | Per-language and per-library profiles, embedded and sidecar detection, missing/forced/HI and upgrades, provider fallback, integrations, retiming, history, blacklist, cleanup and restore. Verify OCR, transcription and translation workflows that are in the supported feature inventory. |
| Audiobook management | Match editions, narrator and series, edit metadata, process covers and chaptered audio, and support migrations and device workflows. Fixture coverage includes native playback, offline use, conflict-checked sync, and reviewed Audiobookshelf progress imports for mapped single-file and verified multipart recordings. Verify real devices and unresolved or unmapped recordings before retiring a dedicated audiobook player. |

Prowlarr, download clients and Plex/Emby/Jellyfin are retained backends in the
management release. A separate project can replace video players, transcoding
and playback sync. Scope version-specific, plug-in and subscription-dependent
upstream workflows in the acceptance inventory rather than claiming support
for an unavailable provider or undocumented API.

## Open acceptance work by replacement

Use the [manager-by-manager review](../REPLACEMENT_REVIEW.md) for the current
implementation and fixture tests. The backlog below is a minimum release gate,
not an exhaustive parity claim. Inventory each supported upstream release's
documented workflows and verify them before marking a target complete.

| Replacement | Open work or verification needed |
| --- | --- |
| Sonarr and Radarr | Verify the queued, recoverable bulk folder moves on supported filesystems. Expand alternate ordering, cross-season/anime packs and curated profile conditions. Exercise imports, hardlinks, corrections, upgrades, list intake and client recovery against real supported clients. |
| Seerr | The preview and confirmed policy import passed against an isolated Seerr 3.5.2 instance with fictional linked users and explicit, inherited, unlimited, and lifetime quotas. Fixture coverage includes lifetime carryover and rolling usage reconciled against dated movie requests and TV seasons. Unsupported or unverifiable rolling usage, delegated/admin role mapping, notification preferences and tag block rules do not transfer. Verify requests and restricted playback handoff on each retained media server. |
| Shelfmark and book managers | Broader source/edition coverage, all supported delivery and authentication options, Calibre ecosystem interoperability, and representative unattended author/series upgrades. Keep unsupported formats and authentication methods explicit. |
| Suwayomi | Replace the remaining external-source workflows using authorized publisher interfaces. Verify source migration and tracker/progress transfer. Test chapter sorting, offline imports, out-of-order updates and recovery without bypassing provider restrictions. |
| Kavita and Grimmory | Reviewed EPUB migration proposes exact byte matches. Unattended whole-library migration, exact foreign anchors, ordered issue lists, accessibility and device sync are open. Verify independent identity restrictions against the reader and OPDS, plus real mobile/e-reader and upgrade behavior. |
| Bazarr | Expand provider coverage and safe score-based upgrades. Supported PGS OCR, configured-provider speech-to-SRT and translation are bounded, explicit operations. Broader bitmap formats, full-track automation and installed-provider acceptance are open. Verify history, forced/HI language preferences, blacklist and restore with real subtitle files. |
| Audiobookshelf workflows | A desktop browser test exercises saved multipart audio, cold offline playback, sign-in changes and sync conflicts. Verify real mobile browsers and transfers between devices, plus library metadata and chapter edits and wider progress migration, before retiring the audiobook server. |

Fixture and live integration results are separate gates. A feature is not
considered verified just because it has a page, a connector, or a passing
mocked test. Use documented behavior and protocol contracts as references
without copying another application's implementation.

## Audience and permissions release gate

- Keep official certification, country, provider advisories, local age review
  and imported metadata as distinct evidence. Age policies cannot turn an
  unknown rating or a category label into a child-safety guarantee.
- Resolve ratings against exact provider IDs or editions. When a series or
  collection has varied ratings, verify the selected volume, season, episode or
  film where evidence exists. Track inheritance and disagreements explicitly.
- Test age-limited identities across discovery, direct links, artwork,
  recommendations, issue and request history, notifications, imports, native
  book and chapter delivery and all external catalog endpoints.
- Review and approve each connector mapping. Export title metadata separately
  from linked-account policy. Use read-back to verify the installed version and
  test actual playback/visibility with a restricted test account, not just a
  successful write. Report unsupported mappings and conflicts. Never silently
  loosen restrictions or overwrite unrelated metadata, access or library locks.
- Verify folder grants, unlinking, revoked device access and independent server
  policies. Media already downloaded to another app cannot be recalled.

Current handoffs cover missing official Plex title ratings and conservative
linked Jellyfin/Emby video ceilings. Jellyfin title NFO export is a preview.
Existing server-specific rating overrides, other regional schemes, and
per-title local age and category rules are not synchronized by these handoffs.

## Extra value beyond parity

- One permission-aware catalog, request queue and management interface for
  movies, episodes, books, audiobooks and illustrated reading.
- Explain why a title matched, which source supplied its rating, why a release
  was selected, where it will be stored and which player can see it.
- Preview imports, folder rules and deletions. Keep recommendation history,
  preserve seeding, support a configurable recycle window and recover safely
  after restarts. Surface per-transfer progress, ETA and useful error references.

## Final release gate

- Demonstrate the complete workflow on fictional libraries with fresh install,
  migration, upgrades and rollback, across Linux amd64 and arm64.
- Verify actual supported backends and representative phone/desktop clients.
  Exercise large libraries, concurrent operations, transient provider failures,
  access changes and power loss. Publish resource budgets and measured results.
- Independently review authorization and filesystem boundaries, dependencies,
  permissions, accessibility, privacy and data migration. Track defects to
  resolution. Document unsupported cases without promising perfect upstream parity.
- Publish a prebuilt install, release notes, a practical recovery guide, and
  an opt-in cutover checklist. Pause legacy services before replacing their
  writes. Preserve their data until the operator verifies the new setup.
