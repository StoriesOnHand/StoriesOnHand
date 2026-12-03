# Wanted, calendar and backups

## Wanted

**Wanted → Missing** lists every requested movie, episode, book or chapter that
does not have a copy yet, with the engine's own reason (no matching release,
failed download, waiting for approval, manual hold). Members with the
*view requests* permission can see it; *manage requests* can search.

- **Search selected** / **Search all missing** queue a fresh search for items that
  are waiting, failed, blocked or paused. Items an administrator placed on a manual
  hold are left alone. Identity, quality, language and approval rules are unchanged.
- **Wanted → Cutoff unmet** lists available copies that an activated guide profile
  with upgrades enabled would still improve, using the same rule as the upgrade
  worker. **Check selected** schedules an immediate upgrade check; the existing
  copy is kept until a better one has been verified.

## Calendar

The calendar shows episodes and film releases for requested TMDB titles over a
two-week window: *Downloaded*, *Missing* (aired without a copy) or *Upcoming*.
Members see their own requests; *view requests* can switch to everyone's. Air
dates come from TMDB and are cached for six hours.

## Backups

Automatic backups are **off by default**. An administrator can enable a schedule
or explicitly create a backup under **Backups**. Existing saved schedules are
preserved during upgrades. The suggested schedule is daily, keeping the seven
newest. Each backup is
a `storiesonhand-YYYYMMDD-HHMMSS.tar.gz` in the `backups` folder inside the data
folder, containing a consistent SQLite snapshot and the encrypted connection and
notification settings. Change the schedule or create one now under **Backups**.

The administrator and session/encryption-key configuration is **not** included.
Guided installations keep it in private `/data/settings.json`; older and CLI
installations use `/config/settings.json`. Preserve the applicable original file
separately with your recovery materials, or the encrypted settings cannot be read.
Copy any backups you choose to create off the server.

To restore: stop the container, move the current data folder aside, extract the
archive into an empty data folder, and restore the original private configuration
to its original location **before starting again**. For a guided installation,
this means placing the original `settings.json` in the restored data folder.
For an older/CLI installation, keep the original `/config/settings.json` mount.
Without that configuration, setup refuses to replace an existing database.

## Check a Prowlarr download connection

Stories on Hand searches Prowlarr, retrieves the selected NZB or torrent from
that connection, then submits directly to the matching download client.
Prowlarr does not need a Stories on Hand entry under **Apps** for this workflow.
Manage and test indexers in Prowlarr, and configure both clients separately
under **Connections** in Stories on Hand.

A connected Prowlarr API does not mean every category has a searchable indexer.
For example, if your Prowlarr indexers only list Usenet for ebooks or audiobooks,
SABnzbd is the available client for those results. qBittorrent cannot download an
NZB. Look for at least one enabled search indexer supporting both the desired
category and protocol. In both download clients, check the app's configured
category and completed folder mapping before assuming an import issue is a
search problem.

## Download recovery

If SABnzbd is verifying, repairing, unpacking or running a post-processing
script, wait for **Completed**. Stories on Hand keeps the original job and
does not start another release while SABnzbd is processing it. qBittorrent
must finish checking or moving its files even when the transfer shows 100%.

If the client is temporarily offline, keep the current request. The worker
will check the same download again. When the client reports a completed
download but the import is blocked, check the completed folder mapping and
library permissions first, then use **Retry import**. It checks the existing
download again without searching or adding a new release. For a qBittorrent
error or missing files, fix the client first. Keep the client's source file
intact, especially if it is still seeding.

After an interrupted submission, use the administrator recovery check before
asking for another copy. Recovery looks for that exact job in the client and
never sends another submission. Do not confirm absence while the client
or its history is unavailable.

## Rolling back an application update

Pause acquisition before changing Docker tags. Let in-progress imports finish
and keep both the download clients and existing library mounts unchanged.
Check whether the previous and current versions support the same database
schema. If they do not, an image-only rollback is not supported. Use a
compatible pre-update recovery point with the original private settings.
Do not start an older app against newer data on a guess.

For an image-only rollback that has been verified for the exact version pair,
pin the previous numbered image in the existing Compose service and recreate
that service with the same mounts. Check health, account access, requests,
and the original client job IDs before resuming. Do not clear either client's
history or delete any media as part of rollback. Switch back to the moving
tag only when you intend to upgrade again.

## Manual import

**Wanted → Import file…** (administrators) browses the downloads folder and
imports a chosen file or folder into that missing item. The file goes through the
same identity, media (ffprobe), language, size and free-space checks as a normal
download, is copied and verified into the library with the normal naming, and the
original stays in the downloads folder. A file that fails is rejected and the item
returns to its previous state.

## Import lists

**Import lists** (administrators) turns public lists into requests:

- **Trakt**: `user/list-slug` or `user/watchlist`. Needs a free Trakt API
  application's Client ID, saved on the same page.
- **IMDb**: a list ID (`ls…`) or a user ID (`ur…`) for a public watchlist. Titles are
  resolved to TMDB through TMDB's find API.
- **TMDB**: a numeric list ID.

Enabled lists sync every six hours or with **Sync now**, which queues a bounded
background sync and returns immediately. New titles become the list
owner's requests, so quotas, approvals, content settings and duplicate checks
apply; titles that hit a limit are skipped, not forced. Removing a list keeps the
requests it created. Only the fixed Trakt, IMDb and TMDB hosts are contacted.

## Native MangaDex source

Enable **MangaDex** under the built-in reading sources. It uses MangaDex's
official API: English chapters hosted on MangaDex (external and unnumbered
chapters are skipped; when several groups translate a chapter, the first listing
is used), safe and suggestive content by default, erotica only with the
individual mature-reading grant, and never pornographic content. Each chapter is
re-verified (number and parent series) before its images are fetched from
MangaDex@Home over port 443. Other manga sources remain available through the
Suwayomi connector.
