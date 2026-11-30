# Monitor new releases

Administrators can enable **Settings → Connections → New-release monitoring**.
It starts off. Automatic requests must also be resumed before it does any work.
Pausing monitoring leaves the existing six-hour missing-request search retry in
place. Pausing automatic requests stops both new monitoring and new submissions;
downloads already accepted by a client remain there.

Monitoring reads the configured Prowlarr connector's enabled, RSS-capable sources
whose Prowlarr app profile permits RSS. It honors that profile's minimum torrent
seeders. Configure providers and their credentials in Prowlarr; Stories on Hand
does not store or expose their settings. It reads bounded Newznab/Torznab feeds
through the same connector address, without redirects or external feed URLs.

The background worker checks one due source at a time, at most every 15 seconds,
with a minimum 15-minute interval for each source. Up to 100 sources are supported;
large source lists can take longer than 15 minutes to cycle. Each response is
limited to 4 MB and 200 entries. Failed sources retry on the next interval, while
normal requested-title searches continue. There is no historical feed backfill:
a busy source can publish more entries than a poll returns. Scheduled title
searches cover missing requests independently.

Each pass visits up to 20 waiting jobs, with a two-second matching budget and
rotating candidate pages. It only considers missing movies, individual requested
episodes, books and audiobooks. Manual jobs, active downloads, detached requests
and completed library copies are excluded. Ongoing shows still discover newly
aired episodes during their normal six-hour expansion cycle.

Feed candidates must pass the same title/year/episode, quality, custom-format,
language and reading-edition checks as a normal search. The normal acquisition
worker then checks current content permissions, removal suppression, actual
library inventory, disk space and profiles before submission. Failed releases
remain rejected after they reappear in a feed. Changing the connector discards
its cached authenticated links. Feed contents and source settings are never
included in administrator status responses or logs.

This implements **missing-request monitoring**, not automatic upgrades of an
existing library. Existing files are not renamed, removed or replaced. Separate opt-in [video policies](VIDEO_POLICIES.md) cover retained-copy upgrades
and exact single-season packs. They do not silently replace existing files.

Protocol references: [Prowlarr Newznab controller](https://github.com/Prowlarr/Prowlarr/blob/develop/src/Prowlarr.Api.V1/Indexers/NewznabController.cs),
[indexer resource](https://github.com/Prowlarr/Prowlarr/blob/develop/src/Prowlarr.Api.V1/Indexers/IndexerResource.cs),
[app profile resource](https://github.com/Prowlarr/Prowlarr/blob/develop/src/Prowlarr.Api.V1/Profiles/App/AppProfileResource.cs).
