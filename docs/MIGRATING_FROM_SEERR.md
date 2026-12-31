# Import your Seerr request history

You can bring old requests into Stories on Hand without downloading them again or
changing your existing Seerr server. Use **Settings → Import from Seerr** with
a Stories on Hand administrator account.

## Before you begin

1. In Stories on Hand, connect TMDB and the same Plex or Jellyfin server used by Seerr
   under **Settings → Connections**.
2. Open **Users & access** and sync the server users. If someone has explicitly
   linked their server sign-ins, those identities can resolve to one profile.
   Names and email addresses are never enough to establish ownership.
3. In the old Seerr, open **Settings → General** and copy its API key. Enter it
   only into Stories on Hand's private migration form. Do not put it into a screenshot,
   repository, support message or chat.

## Connect and review

Enter the address that **Stories on Hand's server can reach**, for example:

| Old server | Example |
| --- | --- |
| LAN address, standard Seerr port | `192.0.2.10` or `http://192.0.2.10:5055` |
| Containers on the same Docker network | `http://seerr:5055` |
| Existing remote address | `https://seerr.example.com` |

A bare IP uses Seerr's default port 5055. If you specify `http://` or `https://`,
include any required custom port yourself. Use HTTPS for a remote server.
`localhost` inside Stories on Hand means Stories on Hand's own container, so it usually isn't
the right address for another application.

Paste the old server's **administrator API key** and select **Preview import**.
Check the source accounts and their matched Stories on Hand profiles. The key is used
only to read this preview; it is cleared from the form and is not stored.
The source server receives only GET requests.

Unmatched accounts are reported, not guessed. Connect the same media server,
sync users and preview again. Standard Seerr Plex and Jellyfin identities are
supported. Local-only or custom account integrations without a verifiable media
identity need review; their requests are skipped rather than assigned to someone
with a similar name. Importing never creates accounts or grants administrator
permissions.

If you choose to apply the displayed video rules, reported lifetime quota usage
counts alongside local usage. Imported history rows are not charged individually.
For rolling limits, the preview compares each member’s dated requests with
[Seerr’s quota totals](https://github.com/seerr-team/seerr/blob/develop/server/entity/User.ts).
Movies count per request and shows count per season. Declined and quota-exempt
requests are excluded. Only matching totals carry over, with each charge
expiring at the original request time plus the configured number of days.
Open **Review request limits** to see the next expiration and the number of movies
or seasons expiring together. The local time shown is calculated at preview.
Lifetime usage has no expiration.
If dates are missing or totals disagree, the preview warns you. Only the limit
and period transfer for that category. Review possible overlap with local usage
before applying rules, especially if both apps were in use at once.

## Import

Select **Import matched history**. Stories on Hand checks title metadata in the
background and shows progress. The preview expires after 30 minutes.

The import preserves:

- Original requester and request dates.
- Source approval/completion/failure status.
- Requested TV seasons and their source status.
- Whether the original request was for 4K.

Multiple requests for seasons or editions of the same title are kept in the
source history and represented by one title request per person in Stories on Hand.
Existing Stories on Hand requests, metadata and active download jobs are preserved.

No files, passwords, sessions, API keys, approval permissions or download jobs
are transferred. History contributes to each person's own recommendations.
Existing staged taste history is deduplicated against these imported requests.
Requester names and the account filter remain administrator-only.

## Check the result

Open **Requests** and, as an administrator, use **Requested by** to check each
account. Lists are paged so large imports remain usable on phones. Collections
stay grouped when moving between pages.

Stories on Hand checks the connected library before showing **Ready**. Seerr's old
completed flag alone does not prove that a file still exists. TV readiness uses
the imported requested seasons and known episode counts; ambiguous or incomplete
series remain partial. Original 4K choices are preserved as history, rather than
silently upgrading or rechecking every existing file's quality or language.

Unavailable files remain **Imported**, with a message explaining that no new
download started. Existing Seerr/Arr services continue handling their existing
work. This import does not transfer ongoing download ownership or authorize
turning those services off.

## Retry safely

If the server restarts during import, return to this page and use **Retry safely**
while the preview is valid. Completed records are skipped. After expiry, connect
and preview again. Already-imported records and existing title requests do not
duplicate. A request you explicitly removed in Stories on Hand is not resurrected when
the same source record is imported again.

The result reports unmatched accounts and titles whose metadata could not be
verified. Resolve those issues and preview again to retry skipped records.
Retain the same source API key for repeat imports; rotating the source key changes
its one-way instance fingerprint. Existing title requests still deduplicate,
but a genuinely new source cannot inherit the old source's deletion markers.

Preview data is encrypted in Stories on Hand's private database. Completed previews
discard the source account snapshot. Importing and deleting a request do not
delete library files or affect torrent seeding.
