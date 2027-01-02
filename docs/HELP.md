# Stories on Hand help

## Getting started

Find a movie or show in **Discover**. Open the title to check the year, release date and whether your household already has it.

1. Choose **Watchlist** to save an idea for later, or **Request Title** to ask for it.
2. Open **Requests** to follow the title. For a show, check individual episodes.
3. Once it appears in **Library**, open your household’s media player to watch.

Setting up the server? Start with the [administrator checklist](#administrator-setup-checklist). Already made a request? [Check what’s holding it up](#request-status-and-troubleshooting).

In **Pro → Wanted → Import file**, open a folder with Enter. Use **Up a folder** or **Downloads** to go back. Escape or Cancel closes the picker even while a folder loads. An import you already confirmed must finish before closing. If confirmation fails, check the request before retrying.

Press **Ctrl+K** on Windows or **⌘K** on Mac to search. Use **Tab** and **Shift+Tab** to move through results, **Enter** to select and **Escape** to return. Finish an open request or file dialog before opening search.

Select a media type in Watchlist, then enter a title, genre, studio or network and press Search. Results include saved titles beyond the first page. Household restrictions apply before pages are counted. Clear the search to see the full permitted list.

During a download, open **Live queue** for progress and the time remaining reported by your downloader. Estimates may be unavailable while queued, stalled, checking or unpacking. For foreign shows and movies, original audio with full subtitles in the requested language works without a dub in Original and Dual modes. Forced-only subtitles do not cover dialogue. Inspect tracks to check embedded captions. A forced, signs-only or commentary label keeps that track from suppressing the search for full dialogue. If an earlier scan counted such a track as full, rescan the title manually. Existing files remain in place. An **Audio or subtitle language mismatch** means a copy did not meet the requested language policy. Check the request language and the release tracks. The next attempt time is the earliest allowed retry.

In **System → Diagnostics**, expand **Search queue** to see queued, searching and waiting jobs. Searches interrupted by shutdown or a busy result write wait for the usual retry interval. Existing blocks still need review. Detached records are history and do not run. Within a request, equally ranked jobs use the oldest update first so retries leave room for untouched episodes. Queued requests take turns so one large series cannot fill the entire search queue. Active download slots, release dates and retry intervals still apply. The worker checks active transfers between regular work cycles. Slow clients, file checks or searches can delay a sample. When preparing a manual series request, leave the picker open to see new episodes appear. In **Wanted**, select up to 500 visible items to search. **Cutoff unmet** compares the current quality and score with the profile target.

## Sign in

Open your household’s server address. The public project website hosts this guide and cannot sign you into your household.

Choose a sign-in method offered by your administrator. If your usual provider is missing, ask the administrator to check its connection. Use the same account on your phone and computer so your watchlist and requests stay together.

## Seerr blocklist review

Expand **Blocklist review** in a Seerr history preview. Review the number of manual blocks and up to 20 recent tag matches by media type and TMDB ID. Unknown means the source did not provide reliable results. Check Seerr before switching. Import selects manual titles only. Dynamic rules and matches stay in Seerr. Mixed responses, repeated manual titles or conflicts with the tag sample skip the manual list. Refresh the preview after checking the source. Movies and shows with the same number remain distinct.

## Seerr notification drafts

Before previewing Seerr history, check **Read notification choices** to look up explicit event settings for matched accounts. Select members and check **Offer selected members their notification preferences** before importing. Existing drafts are preserved. Shared matches are skipped even when you select only one account. Seerr can return all email events by default, so anyone who deliberately chose every email event must select them again here.

Open **Personal delivery**, choose email, Telegram, Pushbullet or Pushover, and select **Use Seerr events in draft**. Review the broader local categories before saving. For example, approvals and declines share one category. Addresses, keys and channel IDs do not transfer. Importing a draft leaves existing delivery settings unchanged.

## Compare Seerr helper permissions

Open a verified match in the Seerr import preview and expand **Compare Seerr helper permissions**. A Seerr match marks a comparable permission. Checkboxes show current Stories on Hand access. Use **Add matches to draft** to include suggested permissions without removing existing ones. **Reset draft** restores the last saved choices. Review each proposed change, choose **Save permissions** and confirm the member and changes. Save before you start the import. If the preview expires or another account now matches the member, run a fresh preview and check the match again. This takes effect immediately and independently of the history import. Canceling the import will leave saved permissions in place. Only the local administrator can grant access. Source administrator, settings and user management roles are excluded. If two Seerr accounts match one member or the permission flags are unknown, review helper access manually. Existing access stays unchanged.

## Review Seerr quota dates

In the Seerr import preview, expand **Review request limits** for a matched member. **Next expiration** shows the first group of carried-over movies or seasons that stops counting. **Later expirations** shows up to five more groups in local time. This is a preview of verified imported usage only. TV limits count seasons, including a new season with only one selected episode. For example, if three of five counted seasons expire today, two remain in use. Lifetime limits have no expiration. New requests may consume the newly available allowance.

## Viewing limits and Jellyfin

In **Settings → Household**, select an active, linked member and choose **Check Jellyfin access**. This reads library scope, playback, downloads and Live TV permissions without playing media or saving changes. Unknown means the server did not supply a usable answer. All libraries includes future libraries. The demo shows the warning for this scope when playback is enabled. If policy confirmation fails after a save, review permissions directly on the server before retrying. The change may already have applied. Review [Jellyfin user permissions](https://jellyfin.org/docs/general/server/users/adding-managing-users/) and restrict access to approved libraries. Check again after changes.

Household limits filter what a member sees in Stories on Hand. Sending limits to Jellyfin updates catalog settings. A successful confirmation only verifies the saved settings. **Playback remains unverified.** Keep restricted viewers away from libraries containing unsuitable material. For sensitive collections, use a separate server that only has access to approved files until playback isolation has been independently verified. Review existing device sessions and offline copies separately.

## Missing episodes in My Library

Refresh library matching after adding or moving episodes. My Library rebuilds the episode list when the inventory refreshes. Each page checks for a nonempty video under an approved folder. Check your folder mappings if an episode still appears missing.

## A folder move stopped midway

Check the moved count and both folders. A video may have moved while its subtitle remains in the original folder. Preview the remaining files again to reunite them. Verified moves update inventory and import records automatically.

If only subtitles remain, select the same source and destination, preview the filenames and confirm the move. Check that the subtitle and video now share a folder. The library refreshes after recovery without a manual scan.

## Checking an interrupted Usenet transfer

If SABnzbd reports a different job count than it returns, Stories on Hand waits for a consistent response. Check the queue and history in SABnzbd and let the next status check run before submitting another copy.

## Reviewing interrupted folder moves

If recovery reports files needing review, compare both folders before retrying. A replacement with identical content can still be a different file. If the server restarts again after recording recovery, it retries cleanup for verified moves. It leaves staging files for unresolved entries in place. Keep these until you have verified your copies. Preview the remaining move again.

## Protecting existing subtitles

Opt-in upgrades keep the original file and use a separate .verified.srt name. If that path is occupied, the app skips the upgrade. It checks again after the search. A changed original stops publication, even if the download matches an earlier copy.

## When a subtitle download fails

In **Subtitle queue**, filter by **available** to compare saved upgrades. A release name match scores 80/100 and a verified video hash scores 100/100. These scores measure file matching only. Check translation and timing during playback. Earlier saves without recorded scores have no comparison.

For missing subtitles, the app tries one exact match per provider, up to three providers. It keeps your language, forced track and hearing preferences. Manual choices, timing previews and upgrades stay on the selected file. If every attempt fails, the longest provider retry delay applies.

## Audio and subtitle evidence

Explicit track lists take priority over release names. A Japanese audio track with English subtitles does not count as English audio. If an audio tag is unknown, a rule requiring proof that a language is absent cannot score the release. Known tracks can still confirm a language is present.

## Reviewing indexer flag rules

Profile imports recognize FreeLeech, HalfLeech, DoubleUpload, Internal and Scene. Other scored flag conditions leave the profile in review. Check the condition number in the preview and revise the source profile before importing again. If a provider omits flags entirely, releases cannot be scored against flag rules. An explicit empty list confirms there are no flags.

## Conflicting anime episode numbers

If a file says S02E02 and Episode 014, the verified mapping must connect both numbers. Check the series numbering when a result is skipped. An ordinary S02E02 label works without an absolute number.

## Matching packs across seasons

A pack labeled S04E12 + S05E01-E02 matches exactly those three release episodes. A dash across two seasons leaves the first season’s end unclear, so the app skips it. For import, use separately numbered files for each release season.

## Plex watchlist retries

If a title cannot be verified, the next watchlist cycle checks it again. Other titles still follow your content limits and blocked titles stay blocked. A failed Plex page retries from the same position after fifteen minutes.

## Checking an import list sync

If the result shows unavailable or unverified titles, retry the sync later. The app skips titles when the catalog cannot confirm the ID, media type or name. Other verified titles can still be requested. Repeated entries count once per media type and ID. A list service outage appears in the last result.

## Scheduled upgrade searches

A scheduled search leaves your existing file in place when you choose a release or a failure starts a cooldown. Older results may still appear in the list. Automatic selection uses only eligible results returned by the latest search.

## A better release appeared while you were choosing a copy

Your pending manual choice takes priority. If the job changes while an upgrade is being checked, the automatic check discards the new candidates. The current library file stays available. Review your selection in Requests before choosing another copy.

## A feed result arrived during cooldown

A recent search, submission or failure can keep a request waiting. Feed checks leave the timer unchanged. Once it expires, a fresh match can queue the request if the release date and permissions allow it. The normal polling interval for each feed is 15 minutes.

## A quality profile needs review

Open **Settings → Quality → Guide presets** and select a preset. **Activation paused** lists missing scores and the first incompatible condition in each affected format. Enter any missing scores and select **Review changes**. Choose a different preset if a rule is unsupported. Zero points still require a valid condition. An update leaves the active profile unchanged until you approve it.

Use **Test a release name** before changing a profile. Standard dimensions like **1920x1080** match **1080p**. **4K** and **3840x2160** match **2160p**. If a release lists both 4K and 1080p, choose one with a clear resolution.

Inspect the import preview for duplicate quality IDs, a cutoff outside the enabled tiers, nested groups or disabled members inside an enabled group. Correct the source profile and preview it again. Draft scores remain visible. Unsupported conditions do not contribute partial scores. If a format uses file size, choose a release reporting its size in bytes.

## A TV pack contains extra episodes

Check the season and episode labels on each file against the requested release. If a regular pack includes extra specials or contradictory numbers, choose a matching release. Request specials separately. Reviewed alternate numbering uses the release numbers for these checks.

## Destination changed during a move

Review both folders before retrying. A replacement file stops the move even when its contents match. Recovery leaves uncertain copies and staging files for review. Resolve the conflict and create a fresh preview.

## Playback prevents a move or rename

Stop playback, including paused sessions, and retry the preview. Check that every reported Plex part and every Emby or Jellyfin edition maps to a local library file. If Plex reports more sessions than it returns, reconnect to the server and retry when the full list is available.

## Test a quality preset

In Pro settings, open Quality and choose a guide preset. If unscored formats should have no effect, choose **Set missing scores to zero**. This keeps the existing scores. Review changes and resolve any blockers. Expand **Test a release name**, enter a filename, size and language codes, then choose **Score sample**. This uses the reviewed preset without activating it. Indexer flags, availability and final import checks can change the actual selection.

## Discover and search

If you left a tab open during an upgrade and a page fails to load, save any edits in other tabs and choose **Reload** in the affected tab. This fetches the current interface.

Select **All** before searching across movies, TV and anime. Try a distinctive part of the title if a full name gives no matches. For titles with apostrophes, try a word on either side of the punctuation. Use the year to distinguish remakes.

Browse categories such as Asian movies or Korean dramas when enabled. Searching for a title in Discover is different from searching for a downloadable release.

## Title details

**In Library** means the server knows about a copy. **Available on request** means you can ask for one. Check the year, format and episode before requesting. A future release can be saved while it waits for its date.

## Requests

Open **Requests**, clear title and category filters, then look for the title. The live queue shows transfers, so a saved request can be missing from the queue.

- **Saved** means the request is recorded. When available, use **Start request** to start that specific item.
- If approval is required, an administrator must review it first.
- If a request predates automatic downloads, enabling future requests alone leaves it on hold.

If the action is missing, check account permissions and ask an administrator to review [download processing](#automatic-requests-monitoring-and-upgrades).

## Seasons, collections and full series

In Simple or Pro, select **Request** on a TV show or anime. Keep **All regular seasons** for the full series including future seasons. To limit your request, select **Choose seasons** and tick the seasons you want. Specials are listed separately when the provider has them. Check **Also follow new seasons** to add seasons released after the highest listed season. Unchecked existing seasons stay out of this request.

Check the selection in **Requests**. This does not change another member’s choices. Release dates, approvals and download rules still apply. If the provider has no season list, cancel and try again later or request the whole series.

In **Requests**, select **Show episodes** below a series. You can also open its details or expand the row in Library list view. Select a season to show its episodes. Select it again to collapse it. You can leave several seasons open together.

For a partially available show, choose **Request missing episodes** and leave the seasons you want checked. Select **Confirm request**. This adds to your own request, skips existing files and leaves specials out. Upcoming episodes wait for their air dates. If the missing episodes are already requested, check **Requests** for a saved request that needs **Start request**.

The series total counts regular episodes. **Specials** have their own section. Episode numbers and file status remain visible when a season has a saved episode count but title information is unavailable. Use **Retry** to reload the details.

Check which seasons and episodes are included before confirming. A season can contain both imported and unaired episodes. Review each episode separately before retrying a series. For a movie collection, check each movie’s availability and home release date.

## Release calendar

Open **Calendar** from Discover or **Release calendar** just below Discover to check upcoming dates. A movie’s theater premiere can precede its home release by months. Automatic searches wait for a confirmed digital or physical release in the configured region. With a personal TMDB connection, an active streaming or rental listing for the same released movie in that region can fill a missing date. A future home date still takes priority. TV and anime use individual air dates.

A missing date is a reason to wait. Repeated searches cannot supply a confirmed date.

## Choose a release

Administrators can review candidates before starting a download.

1. Open **Requests** and choose **Choose release** on the request.
2. Select the movie or the exact episode. **Search now** refreshes results without starting a download. If episodes are blocked, use **Review** to jump to the next one and read its reason. Blocked searches respect the configured retry interval. Searching alone leaves the block in place until you choose a release.
3. Compare the release name, quality, size and source. Expand **Format score** for scored results to see which rules added or subtracted points. Older searches may omit the minimum until you refresh. Clear any text filter if the list looks empty.
4. Select **Force download** and confirm only the release you want.

Force download skips the retry cooldown once. Release dates, permissions and duplicate checks still apply. An active or completed job cannot be forced again. If no candidates appear, check [indexers](#indexers) and [quality profiles](#quality-profiles-hd-and-4k).

## Request status and troubleshooting

Read the five markers on a request from left to right. A check means the step finished. The outlined marker shows the current step.

- **Requested** (Sent on a narrow screen) means Stories on Hand has the request. Use **Waiting** to find requests that need approval.
- **Approved** means the request can move forward when a release meets your rules. Check the status message for any delay.
- **Downloading** (Download) shows the transfer stage. Look below the markers for each file’s progress and the download client’s ETA when available.
- **Importing** (Import) means the app is adding files to your library.
- **Available** (Ready) means the title is in your library. For **Partially available** shows, use **Show episodes** to see which episodes are missing.

Use **Needs attention** to find problems. If an error code appears, choose **Copy** and include the code when asking for help. Check the status message before retrying.

- **Missing from Requests** — Clear the search and media filters. Check the requesting account and whether the title is already in Library.
- **Waiting for release** — Check the home release or episode date in the [calendar](#release-calendar).
- **No results** — Test an indexer and compare the profile with available releases. Check the next retry time.
- **Sent but missing from the queue** — Check the download client’s history before submitting again.
- **Completed but missing from Library** — Check [import paths and permissions](#completed-downloads-and-imports).

## Library

Use **Library** to check what the server has already matched. Confirm the title, year and episode. If a file is visible here but absent in the player, verify that the player can read the same destination and refresh its library.

## Notifications and profile menu

Changing a notification destination starts a fresh delivery window. Earlier queued notices remain in your inbox and are not forwarded to the new destination.

Open your profile to check the signed-in account. Check **Issues** for problems that need attention. If a request belongs to a different household member, ask the administrator to check its status.

## Rename or move existing videos

In Pro, open **Settings → System → Library tools → Rename or move existing videos**. Find the saved title and check its year and provider ID. Choose **Rename using saved rules** to preview filenames, or choose a configured folder to preview a move that keeps filenames. A move leaves the destination for future imports unchanged.

Check every proposed path, including subtitles. Close the preview to leave files untouched. To proceed, enter the exact title and choose **Apply reviewed changes** within ten minutes. Preview again if more files remain. The app checks for collisions and active playback before changing files.

If a check takes time, reopen Library tools in the same browser tab to resume tracking. **Dismiss tracking only** leaves the background task running. Check the actual files before repeating an interrupted operation.

## Repair artwork and details

In Pro, go to **Settings → System → Library tools → Repair artwork and details**. Search for a saved movie, series or anime. Check the year and provider ID, then compare the poster, backdrop, synopsis and audience score. Select each field you want and click **Save selected fields**. A preview expires after ten minutes. If someone edits the record, check it again before saving.

The app uses the same TMDB or Cinemeta record. It skips missing provider values. This updates the saved catalog entry only. It does not rematch files, change age ratings or release dates, or write to a media server. Later provider refreshes can supply newer details.

## Follow a job

If SABnzbd restarts, give its queue time to reload. A failed status check keeps the last known progress. If you see **SABnzbd queue entry changed**, compare the original job name and category with the transfer in SABnzbd. Check both Queue and History before starting another copy.

If a shared torrent disappeared during a qBittorrent restart, wait for its queue to finish loading. In **Settings → System → Job history**, find the blocked job under **Needs attention** and check for the original transfer. Only one usable torrent matching the saved release hash can reconnect. If the check fails, inspect the client for missing files or duplicate entries before trying again.

In Pro, open **Settings → System → Job history**. Search by title or enter a job number with the # sign. When an error includes a job number, use **Job history** on that entry to go straight there. Filter by **Needs attention** to see blocked or failed jobs. Expand a row for the most recent changes first. A selected release still needs to download and import before the job is available.

If the client stopped listing a download, expand its blocked job and choose **Check and resume tracking**. The app checks the original release and transfer identity. If they match and the client confirms the transfer, tracking resumes. Otherwise check the client queue and history. Shared torrents need separate review.

Use **Refresh** to check progress. This view cannot start a search or retry a download. Tracking begins with 0.9.24 and keeps up to 10,000 changes across surviving jobs. A job from before the update can show its current status with no timeline.

## Find a setting

Open **Help** in Settings or **Sign-in help** on the login page to reach this guide. Use **Find a setting** to jump to a task. On desktop, choose a section from the list on the left. On a phone, tap a section in the grouped list to open it. Under **General**, expand **Discover categories** to search across groups and select shortcuts. Open **Discovery preferences** to adjust recommendations and region. In **System**, expand a group to see its tools. Administrators can switch between **Pro** and **Simple** at the top. Simple shows General and What’s New. Return to Pro for server controls.

Open **Settings → System** and choose a task. Use the task selector to switch or **System overview** to return.

- **Downloads & automation** covers release dates, indexer feed status, retry cooldown, seeding, import lists and blocked titles.
- **Library & migration** covers file naming, library tools, subtitles, Sonarr and Radarr transfers and Seerr history.
- **Server & maintenance** covers instance settings, notifications, backups and diagnostics.

Under **Library tools**, check for duplicates to compare paths without deleting files. For a folder import, preview the source and review every page. The typed confirmation imports matched files across all pages. For an ambiguous file, choose **Match manually**, find a Wanted item and check its destination before clicking **Import this match**.

For a video with an unclear name, select **Filename for this import**. Choose Portable for a short name, Plex or Jellyfin / Emby for server naming rules, or keep your library settings. Click **Preview** beside the Wanted title and check the video and subtitle paths. Changing the preset clears the preview. Confirm only after checking the episode number and destination. The preset affects just this copy. The source file and global naming rules stay unchanged.

Open **Settings → Errors & Logs** to copy a redacted report. Check the current job or feed status before retrying. An open report can refer to a past failure.

## Administrator setup checklist

Choose your Discover shortcuts during the review step of guided setup or on your first visit to Discover. In **Settings → General → Discover categories**, search for a category, check individual boxes or use **Enable all** and **Disable all**. These choices are personal. Hiding a shortcut leaves titles in search and in the library.

Regional drama categories cover China, Japan, South Korea, India, Taiwan and Thailand. Without a metadata key, the regional selections use a short list of titles verified against provider metadata. A title can be missing when the provider lacks country or genre information.

1. Sign in as the owner. Use **Pro** to access administrative controls.
2. Connect the media server and download client. Test them individually.
3. Configure [indexers](#indexers), [library folders](#folders-and-existing-library-matching) and [quality profiles](#quality-profiles-hd-and-4k).
4. Review the household, release region, retry interval and storage policy.
5. Check existing transfers before enabling automatic downloads. Review [recycle bin retention](#deletion-and-blocking) before removing files.

## Installation and updates

An offline upgrade leaves downloads and release feeds paused in the prepared copy. Verify the request list, folders and clients before enabling them. If the old database had no automatic download cutoff, earlier requests remain on hold.

For a new installation, download the starter Compose file from the project homepage. Save it as `compose.yaml` in its own directory. Use an empty directory on Linux. The first command prepares private folders for the container user (1000). On Docker Desktop, create empty data and testing folders with write access instead. Back up both folders together. The testing folder holds managed imports until you connect a library.

```sh
sudo install -d -m 700 -o 1000 -g 1000 data testing
docker compose up -d
docker compose exec -T storiesonhand cat /data/setup-code.txt
```

Existing installs should keep their Compose file, project name, settings, data and mounts. Back up first, then run `docker compose pull` and `docker compose up -d storiesonhand` in the original directory.

For a trusted LAN, remove `127.0.0.1:` from the port mapping, restrict access with your firewall and use HTTPS for remote sign-in.

Open `http://127.0.0.1:18187` on the Docker host. The starter binds to that host. For phone access, use your household’s configured HTTPS address. Keep private configuration, data and testing storage separate from media.

Already using Stories on Hand? Follow [version and updates](#version-and-updates) instead.

### Removing items from Wanted

Select one or more rows under Missing or Cutoff, then use **Remove selected** at the top. Future searches stop for these items until restored. Files, requests and active transfers are unchanged. Open **Removed**, select the same tab and choose **Restore selected** to bring items back. Requires permission to manage requests.

### Finding your way around

In Discover, **Continue your requests** shows recent active titles. Open Requests to check the current stage, download progress and any available error code. For a series, choose the whole show, selected seasons or individual episodes from one page. Use Watchlist to save a title without requesting it. Undo is available briefly after a change.

In Pro, open **Dashboard** for approvals, recent requests, configured services and free space on the app data drive. On phones, open Settings and choose **Open dashboard**. A configured connection still needs a successful connection test.

## Guided first launch

Follow the setup screen to create the owner account. If prompted for a setup code, find `setup-code.txt` in the mounted data directory. Keep it private. Check that you can sign back in before adding household members.

If setup appears on a server that already has users, stop. Check the original data and config mounts before creating anything.

## Connections

Use **Connections** in the administrator settings. Enter an address reachable from the app container. Inside a container, `localhost` normally points to the app itself. Use the service name on a shared Docker network or the correct server address.

Test the connection, save it, then reopen it to verify the settings. Some providers require their own credentials. A personal TMDB key is optional for browsing.

## Indexers

**When a feed goes offline**

A catalog discovery failure affects catalog sources. Direct indexers keep their own status and polling schedule. If a catalog profile changes, earlier results are discarded when the change is detected. Allow up to 15 minutes for the next scheduled poll.

Open **Settings → Indexers**. Use **Catalog** for built-in providers, **Direct indexers** for an API endpoint, or **Migration** to review Prowlarr sources. **FlareSolverr** checks service health only.

Choose **Test** and wait for **Test passed** or **Test failed** beside the button. Editing a field clears the result. A test does not save your changes. Use **Save indexer** or **Verify & save** when ready.

If the provider denies access, verify the API address, account permissions and key privately. For **SOH-FEED-DIRECT**, open **Settings → System → Release rules** and look for the affected direct indexer. A successful capability test does not guarantee every feed request will succeed.

In the public demo, try **Catalog → Alpine Archive** for success or **Direct indexers → Beacon Index** for access denied. These examples are simulated locally.

Use **Find an indexer** to search the built-in catalog. Choose a provider you have permission to use, complete its required fields and test it. Check that it supports the media type you want and that the matching download client is connected.

Open **Settings → System → Release rules** in Pro to see the last check for each monitored feed. **Pending** means the first check is still due. **Responding** means the feed returned a readable response, even if no titles matched. **Failed** means the most recent check failed. Use the indexer connection test before changing credentials. A feed check does not start a download.

The catalog and your configured indexers are different lists. A provider listed in the catalog still needs a working configuration.

## Folders and existing-library matching

In **Library folders**, add the path as seen inside the container. Choose the correct media type. Keep completed downloads separate from the permanent library.

For example, a host folder mounted at `/library` might contain `/library/Movies` and `/library/TV`. Verify the suggested destination on a new administrator request. If it is wrong, check the folder type and default before confirming.

## Custom format compatibility

Sonarr and Radarr imports support release title, group, edition, resolution, source, size, language and single indexer flag conditions. Release type applies to Sonarr and quality modifier to Radarr. Unknown conditions, extra fields, invalid expressions and unsupported values keep a scored profile in draft. Check the condition number in migration review against the source format. Zero-point formats do not affect scoring. A high score cannot override missing episode identity or release dates.

## Quality profiles, HD and 4K

A quality profile controls which releases qualify. Start with a resolution your devices can play. Check the suggested folder and profile in the request options. Administrators can choose a different available profile for a specific title.

If searches return results but none qualify, compare resolution, size and language requirements before changing a shared profile.

In Pro, open **Settings → Quality → Updates**. Manual only is the default. Choose daily, weekly or every 30 days and save to check immediately and repeat at that interval. Use **Check now** for a single refresh. Checks contact GitHub and keep the previous presets on failure. Choose Manual only and save to stop recurring checks.

Open **Guide presets**, select Movies, TV shows or Anime, and compare a preset with your saved profile. Review scores and limits before applying changes. **My profiles** controls which profile each category uses. A refresh never changes active profiles or downloads. The demo simulates the schedule without network access.

## Languages and editions

Check the audio language and edition in the release details. A subtitle track does not change the audio language. When a specific edition matters, review the release manually before confirming.

## Subtitles

Expand **Check history** to see the last 20 changes for that track. Clearing skips makes those releases eligible for a fresh search. It does not restore deleted files or change other tracks.

In **Settings → Connections → OpenSubtitles**, enter your API consumer key, test the connection and choose **Verify & save**. The test checks access without downloading subtitles. An account password is not an API key.

Automatic scans check recent imports first, then matched library titles. Each scan verifies the file and its permissions again before scheduling work.

Choose **Full dialogue**, **Forced only** or **Full and forced** for the server or a specific title. For English, separate files use `.en.srt` and `.en.forced.srt`. Forced tracks translate selected scenes and may be absent. OpenSubtitles is required for online forced-track searches. Full dialogue and forced tracks are checked independently.

In the subtitle queue, **Verified file match** means the provider matched the video hash. **Release name matches** means the names agree. For **Check timing**, preview the subtitles before selecting them. Similar video sources and resolutions help order the choices but cannot confirm synchronization.

In the subtitle queue, expand **Check history** to see the last 20 status changes in your local time, newest first. Older jobs start with their last known status. Repeated updates that leave the status unchanged do not add entries.

In **Settings → System → Subtitles**, compare matches before choosing a track. A verified file hash scores 100 and a matching release name scores 80. Other results start at 30 and gain or lose 20 for source and 10 for resolution when both sides have tags. These points help sort choices. Partial matches always need review. Preview timing if the editions differ.

On a title page in Pro, choose **Find subtitles**, then **Inspect tracks**. Select **Preview captions** to read the first 480 characters of an embedded text track. Check the actual dialogue when language labels are uncertain. **Download SRT** reads the selected track again and saves a separate file in your browser. The video stays unchanged. Image tracks need OCR. The demo offers fictional previews only.

Under **Inspect tracks**, choose **Inspect audio for transcription** to list audio locally. Sending a clip to the configured speech provider may transfer audio outside your server and incur charges. Choose an audio track, a start time in seconds and a length of 1 to 120 seconds. Leave the language blank for detection or enter a two-letter code. Check the track, time range and language shown above the permission box. Inspect each file separately. Check the permission box and select **Send clip and transcribe**. Changing any field clears permission and the preview. Review the transcript and download the separate SRT. The demo uses fictional dialogue.

In **Subtitles**, select **Translate an SRT excerpt** and **Load translation languages**. Paste up to 48 numbered cues (4,500 text characters total, 3,000 per cue). Choose both languages and confirm before sending text to LibreTranslate. Review the preview and download a separate SRT. Editing the selection clears permission and results. Timestamps stay local. Formatting tags are removed before sending. Cues may overlap but must be in start-time order. Closing clears the excerpt.

For Blu-ray PGS tracks, expand **Read image captions (OCR)**. Enter the start time in seconds and a duration of 1 to 300 seconds. Choose the installed language matching the caption text. The standard image includes English. Choose **Convert section to SRT**, check the sample and download the separate file. Changing the window clears the result. Timestamps follow the video. Complex layouts may require another tool. The app does not replace the video or install the converted file.

A subtitle stream marked as commentary does not satisfy an embedded subtitle request. The scan checks the language, forced flag and hearing preference. Consecutive checks can share one video probe. Rescan the title to refresh stream metadata.

Subtitle scans recognize both `Movie.en.forced.srt` and `Movie.forced.eng.srt`. A file named `Movie.sdh.en.forced.srt` counts as forced English with hearing assistance. Use `Movie.en.sdh.srt` for full English captions. A leading `hi` is Hindi. Keep the video and subtitle names identical before the language and flags.

In **Settings → System → Subtitles**, expand **Skipped matches** under a queue item. Choose a provider to let that provider’s skipped matches appear again for this job, or choose **Restore all skipped matches**. Both options queue a fresh check. Refresh the queue if another administrator has changed the selection.

Check the player’s subtitle menu first. For external subtitle files, verify that the player can see the file alongside the matching movie or episode. Check the language, episode and timing. If using a subtitle provider, verify its connection and any required credentials.

## Episode numbering

My Library checks import records for matching titles as you browse. If several episodes share one file, losing that file can change the whole season to partially available. Restore access to the file and reload the title to recheck the affected episodes.

In Pro, open a show and choose **Review episode order → Number several episodes**. Select a consecutive range on the current page. For example, to match episodes 50–55 with season 2 episodes 1–6, enter season 2 and start at 1. For anime numbered across seasons, choose continuous numbers instead. Verify names and air dates against the release.

**Fill for review** changes the form only. **Save this page** applies the reviewed mappings. Alternate season numbering affects the entire show. Episodes without release mappings can no longer match by season and episode while this mode is active. Canonical library filenames stay unchanged. Repeat on the next page if needed.

Compare the season and episode in Requests with the release listing. Specials and anime may use different numbering. Check the episode name and air date before choosing a release manually.

## Automatic requests, monitoring and upgrades

New guided installations default to automatic downloads for new approved requests when you finish setup. Uncheck the option during review to start paused. Existing installations keep their choice. Open **Settings → System → Downloads** and check **Download processing**. On first activation, read the confirmation for future requests. Previously saved requests may require **Start request**. Resuming a paused worker can resume eligible jobs.

Under **Retry cooldown**, set **Minutes between attempts** from 1 to 10,080. For example, 360 means six hours. The cooldown survives restarts. It cannot override a release date.

## Completed downloads and imports

1. Confirm the client reports completion. Look for a configured torrent delay.
2. Compare the completed path reported by the client with the path visible inside Stories on Hand. Check any path mapping.
3. Check free space, read access to the source and write access to the destination. Review library write permissions in **System**.
4. Check **Issues** and the destination folder before retrying. Keep the original file until the library copy is verified.

## Torrent seeding and Usenet

In **Settings → System → Torrent seeding**, open **After a torrent finishes**. Choose the behavior that matches your tracker and storage.

- **Immediate import and verified cleanup** uses a hard link where supported. Set the minimum days, for example 30. The library and source must support hard links on the same filesystem. Both paths refer to the same file data.
- Open **Settings → System → Job history** and expand the transfer to see its original seeding minimum. For an imported managed torrent, select **Check seeding status** to see what is holding up cleanup. Each click reads the current client state once. It never stops the torrent or removes files. Passing both time checks still requires verified library links before cleanup. Changes to the default apply to new submissions. Cleanup waits for the longer of the saved minimum and any positive per-torrent time limit reported by qBittorrent. This is a minimum, not a countdown. The client can report a stale timer while stalled. Check the torrent state and tracker requirements in qBittorrent. Stories on Hand leaves active and stalled transfers alone. If the source stays after that time, check for conflicting tags and other jobs referencing the same torrent, including detached transfers. Leave shared files in place.
- **Check torrent cleanup** in **Settings → System → Job history → Needs attention** means Stories on Hand could not confirm cleanup. This can happen after an interruption, even before the client received the request. The worker will not send it again automatically. Check qBittorrent for the original transfer and verify the library copy plays. Keep the source if anything is unclear. Select **Check qBittorrent** to compare the original hash and tag. If they disagree or the client is unavailable, the reminder stays open. A missing transfer does not prove the files were removed. After checking the library, choose **Mark reviewed** within five minutes. This records the review without changing any files or restarting cleanup.
- Cleanup requires the full seed time, a stopped torrent and a verified library link for every file. Shared or unverified files are kept. Check tracker ratio rules separately.
- With managed cleanup off, **Wait before library import** delays import after completion. Zero means immediately. The client controls the source. The separate seeding limit is in minutes for new torrents.

When **Search season packs** is enabled, a release can list two to five ranges such as **S01E01-E08 + S02E01-E06**. Use one explicit range per season in ascending order. The episode list must match exactly, including any reviewed alternate numbering. A single video spanning different library seasons cannot be imported as a combined file.

An anime release labeled **S04E03-E04 + S05E03-E04 [Episodes 013-016]** must map to episodes 13 through 16 in that order. Check the verified episode numbers if the pack is skipped. Use a separate file for each absolute episode.

For multi-season releases, a range such as **Seasons 1 through 3** includes season 2. Select every season in the range. Anime packs labeled with absolute episode numbers need verified numbering for every episode. A file named **013.mkv** can map to season 2, episode 1 if the reviewed mapping says so. If the file also has a conflicting season and episode label, check the entire pack before retrying. Check the episode order in title details when the release and library use different numbering.

Usenet imports do not wait for torrent seeding. Import permissions and path checks still apply.

## Deletion and blocking

To remove individual seasons, open **My Library** in Pro and use the trash button on the show. Check one or more seasons, expand **Review files**, then confirm. The counts include subtitles and metadata. Files without a clear season stay in place. Monitoring stops for those seasons across the household. Other seasons, requests and seeding sources stay intact. Choose **Entire series** only to remove all matched files.

Open **Recycle bin** and set retention from 1 to 30 days to keep removed files temporarily. **Zero disables recovery and immediately expires retained files.** Shortening retention also affects existing items.

Use **Select matching household requests for removal by default** if you usually want to remove the request with its file. Save the preference and check the selection at confirmation. Removing a request and deleting media are separate actions.

## Accounts, privacy and content access

In **Household**, check access before linking two profiles for the same person. Linking combines their requests, imported history and issue conversations. The old session ends and the primary profile keeps its permissions. A disabled profile blocks the whole link group, including during scheduled directory sync. Other groups can still sync. Review previously approved groups before re-enabling sign-in because the next sync can apply them.

**Viewing limits** filter what a member sees in Stories on Hand. Other players enforce their own rules. A saved policy or a hidden title alone cannot confirm that playback is blocked. Check the member’s actual player with harmless examples of allowed, restricted and unrated titles before relying on those limits.

Open **Settings → General → Notifications** to review the last 90 days of updates. Choose **Open title** for details or **Mark as read** to clear one unread indicator. Use **Personal delivery** to choose a destination and events. Delivery starts off. For email, save the address, request a code and verify it before enabling delivery. Simple shows personal notices. Pro also shows administrator notices.

Open **Reported Issues → Discussion** to read replies. Reporters and authorized helpers can send replies. Demo replies last for this visit only.

In **Settings → Household**, select an active member and open **Help with requests and issues**. Enable viewing for the queue or issues first, then select any additional actions. Choose **Save permissions** and review the member and changes before confirming. Removing viewing also removes the related actions. These permissions do not give access to administrator settings.

Administrators can select **Simple** at the top to see the member layout and **Pro** to return to administration. This keeps you signed in to your own account.

Use **Household** to manage members. Give each person a separate account. **Simple** keeps ordinary tasks easy to find. **Pro** exposes additional controls for administrators. Administrators can use the top bar switch to see the Simple layout while helping a member. Switch back to Pro in the same place. This choice lasts for the tab. You keep your own account, library access and requests. Any actions you take are real.

## Request policies and delegated roles

Review household request rules before inviting people. If one member cannot request a title, compare their permissions and approval requirements with another account. Keep server settings restricted to trusted administrators.

## Sonarr and Radarr migration

Open **Sonarr & Radarr transfers** and preview existing work. Check the title, episode, client, folder and profile for each match. Investigate unmatched transfers manually. A preview does not transfer ownership.

Keep the original manager available until you have checked the import. [Avoid duplicate processing](#running-alongside-other-managers).

## Importing history

Expand **Request breakdown** under each member in the Seerr preview to compare movies and TV requests. The 4K count is already included. Open **Review request limits** to see the next expiration of verified rolling usage in your local time. The count covers imported usage only. Local requests and stricter local rules can still limit new requests. Compare request counts and a few known titles before and after migration. Historical entries alone do not prove that files exist. Check the library and client history before starting an older request.

## Running alongside other managers

Assign one manager to each queue or category. Avoid letting two services rename, import or clean up the same source. Before switching, reconcile in-progress transfers and verify the permanent destination.

## Instance preferences and diagnostics

In **System**, use **Refresh status**. Check database storage, free space, active jobs and open issues. Use **Back up now** before major changes. Keep a verified copy outside the data volume.

## Version and updates

Check the build under **System** and **Diagnostics**. Record the current image and preserve your Compose file, data, settings and encrypted connection files. Finish active transfers and make a verified backup before changing versions.

For an existing compatible GitHub Compose installation using `ghcr.io/storiesonhand/storiesonhand:latest`, keep the original mounts. Run these commands from the existing project directory.

```sh
docker compose pull
docker compose up -d storiesonhand
```

For an older Forgejo or pre-transition Python build, confirm compatibility with the published release before updating. Never replace a populated installation with the fresh starter. If the database is rejected or setup reappears, stop and check the mounts and previous backup. Do not edit the schema number.

Verify sign-in, request counts, library paths and download processing before resuming automation.

## Performance and safe support reports

Include the build, device, browser, time, title, episode and last visible status. Describe what you expected and what happened. Remove passwords, keys, cookies, private URLs and household details from screenshots. Never post a database or settings file.

## Limits, license and responsible use

Only connect services and use media you are authorized to access. Review the [responsible-use notice](/disclaimer) and [license](/license).

### Remove a title from My Library

In Pro, hover over a poster or row, or use Tab to reach the trash button. On a touchscreen, tap the trash button directly. Review the files and any matching requests before confirming. Check the recovery period carefully. If the recycle bin is off, deletion is permanent. Simple mode and the public demo hide this action.

### Upgrade checks

Before publication, Linux builds check an upgrade from 0.9.105, restart the prepared copy and reopen the original store with the previous image. These checks use fictional data. Keep your original image, configuration and database together for rollback. See the [upgrade guide](https://github.com/StoriesOnHand/StoriesOnHand/blob/main/docs/PYTHON_UPGRADE.md).

The upgrade check also verifies a separate media volume with a seeding hard link and English subtitle files. Keep the same container paths for your library and downloads when switching images. After restarting, confirm an existing title still appears in My Library before enabling automation.

### Browsing during library refresh

You can keep browsing My Library during a refresh. Reload after it finishes to see newly indexed titles. The release checks verify four sessions browsing 5,000 fictional movies during three refreshes. See the [benchmark and limitations](https://github.com/StoriesOnHand/StoriesOnHand/blob/main/docs/V1_ACCEPTANCE.md#concurrent-paging-during-refresh).

### Specials in season packs

Select the full Specials season to include it. With season packs enabled, a complete aired season can match an exact release such as `S00E01-E02 + S01E01-E02`. The files must identify each episode by season and number. A label like “plus specials” is too vague. Regular season searches still work separately.

### Explain a sample score

In Pro, open Settings → Quality and review a guide preset. Expand **Test a release name**, enter the sample and select its indexer flags. Leaving all flags unchecked simulates a release with no flags. Choose **Score sample**, then expand **Why other formats did not match** to see failed conditions. Testing leaves profiles and downloads unchanged. Actual releases with unknown flags still require verification. The public demo uses two fictional rules.

### When only the full subtitle arrives

Full and forced tracks have separate jobs. SubDL can supply a full track but cannot verify forced dialogue. Check the OpenSubtitles connection for forced tracks. A provider outage now reports the failure separately from a search with no matches. Automatic retries for that job respect longer provider delays up to seven days.

### Browsing large import folders

In Wanted, open Import file. Use Next and Previous above the file list to browse large folders, 500 items per page. Opening a folder starts on its first page.

### Moving to 1.0

Keep your downloader and media server connected. Check the request, then transfer progress, then the library entry. A transfer at 100% still needs to finish importing. Review any missing episodes and test subtitle preferences before retiring the previous manager.
