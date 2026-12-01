# Delegated management and instance preferences

## Recycle bin and deletion retention

In **Settings → Recycle bin**, choose **Delete immediately** or **1–30 days**.
The initial retention is seven days. The removal confirmation shows the current
policy before you type the title. Changing it requires a new removal preview.

Retained files move into a private `.storiesonhand-recycle` folder on the same
approved library filesystem, including older copies retired by opt-in video
upgrades. They continue using disk space until permanent deletion. Downloads,
seeding files, unrelated files, requests and recommendation history stay intact.
The bin is excluded from Stories on Hand's inventory. Keep it excluded in any
other scanner that is configured to include hidden directories.

Restore returns files to their original names and refuses to overwrite any
existing file. Restoring a deliberately removed title does not resume automatic
acquisition; use that title's separate resume action when appropriate. Restoring
an older upgrade copy does not change the current upgrade's status.

Retention also applies to files already in the bin. Shortening it can expire
older entries immediately. The background worker checks once per minute and
permanently removes expired files in bounded batches. Explicit permanent deletion
also requires the title confirmation. Changed files, lost administrator access,
unapproved or read-only folders and interrupted operations can stop cleanup;
the app keeps uncertain files for review and records a plain-language diagnostic.
Cleanup runs while the app's configured background worker is running, even when
new acquisition is paused. Restored or permanently deleted files are not backups.

Administrators can assign individual permissions under **Users & access →
Delegated management**. Request permissions cover queue visibility, approval
decisions and retries/version selection separately. Issue permissions cover
visibility, replies and resolution separately. Approve/manage permissions include
the necessary queue visibility; reply/resolve permissions include issue visibility.

Delegates retain their own content restrictions. They cannot grant permissions,
change service connections, edit instance settings, remove library files, inspect
diagnostics or see requester names. The request queue omits requester identities
and user filters for delegates. File access remains restricted to the request
owner and administrators. Revoking a permission takes effect on the next request.
Account linking keeps the target profile's permissions; it never inherits the
other profile's administrator or delegated access.

## Individual video requests

Choose **Request HD / 4K** from a video title to create an independent HD or 4K
request. Administrators can select an approved quality profile and destination
folder for each request; these advanced controls are hidden from members and
delegates. Both
variants count toward the requesting member's budget. Different variants and
different request options do not share acquisition jobs. Normal content checks,
language preferences, profile validation, file validation and approved writable
mounts continue to apply.

Under Requests, administrators use **Request options** before downloading begins.
The variant is immutable: create a separate request for another variant. Saving
options detaches obsolete queued work and leaves acquisition awaiting an explicit
start. Active downloads and existing files are kept. Linking duplicate requests
with conflicting option identities requires review instead of combining their
active jobs silently.

## Instance and diagnostics

**Instance & diagnostics** provides a plain-text name/welcome message, catalog
language and region, cache lifetime, bounded catalog connection/response timeouts,
an optional outbound catalog proxy, and trusted reverse-proxy networks/hop counts.
Catalog operations retain a bounded retry budget. Metadata preferences affect
future provider queries and clear the application's catalog cache.

Outbound proxy passwords are encrypted in the private data volume and write-only.
A blank password retains it only for the same proxy server and username; changing
either requires re-entering the password. Clearing every proxy field disables it.
Download clients, readers and native reading adapters retain their own transport
settings. The proxy does not change their addresses or bypass source restrictions.

Forwarded client/protocol headers are trusted only when the immediate peer belongs
to an explicitly selected IP network. Entire-Internet networks are rejected, hop
counts are bounded, and forwarded host headers remain ignored. Keep the actual
application URL in the private installation configuration; this screen does not
change sign-in origins or session secrets.

The authenticated version screen links to the exact build's packaged source and
license. Administrator diagnostics return fixed aggregate counts, job-state
totals and dependency/build versions. They never include private configuration,
service addresses, filesystem paths, title records, account identities, raw
exceptions or logs. Inspection does not export a file or contact a provider.

## Subtitles and audiobook libraries

**Subtitles** configures native language/caption preferences and a filtered work
history. Gestdown supports verified television identities without a key; add an
OpenSubtitles API key under **Connections** for movie and television searches.
Automatic subtitle discovery starts disabled. Uncertain release matches wait for
administrator selection, and acquisition pause also pauses subtitle downloads.

**Audiobooks** selects which connected Audiobookshelf libraries to sync, shows
local file-matching results and offers explicit rescans. Automatic rescan notices
after native audiobook imports are a separate opt-in. Library work runs in the
background; existing listening accounts and progress remain with Audiobookshelf.
See [subtitle setup](HELP.md#subtitles) and [audiobook setup](HELP.md#audiobook-libraries)
for folder mappings, permissions and supported limits.

## Release waiting periods

Open **Settings → Connections → Release waiting periods** to set separate minimum
publication ages for Usenet and torrent releases. Enter minutes from 0 to 10,080
(seven days). Zero allows an otherwise qualifying copy to download immediately.
A positive delay requires a dated release. Requests show the wait reason and,
when known, the earliest eligible time in UTC.

For movies, select a release country and choose **After theatrical or home
release** or **After digital or physical release**. The worker checks TMDB's
regional dates. A festival premiere or a release in another country does not
satisfy that setting. **As soon as a copy qualifies** is the default.

Changes prompt a fresh check of requests waiting on the setting you edited.
Paused requests stay paused. Administrators can deliberately choose an
individual version before its automatic window or delay expires. The usual
identity, permission and file-safety checks still apply.


## Requests for members

On a title, choose **More → Request for a member**, search for their name and
save. The request appears in that member's history. Their content permissions,
rolling category allowance and approval rules apply. Retrying the same request uses its
existing record. Public editions that require confirmation must be requested
by the member.

Under request policies, admins can require approval for 4K or every request
and limit the number of titles a member can have awaiting approval. A
collection uses one slot per new title. Approval or decline frees that slot.

### Invite a member to sign in locally

Open **Settings → Users → Local member sign-in**, enter a username and display
name, and create a one-time code. Share it privately. The recipient uses
**Accept an invitation** on the sign-in page to set a password. Codes expire
after 24 hours, and generating a new code for that username invalidates the
previous code. Password reset codes keep the same member and revoke previous
local sessions when accepted. Server sign-ins and passwords are managed separately.

Unaccepted codes appear under **Pending codes** in the same panel, without exposing
the code again. Revoke a code there if it was sent to the wrong person. Revoking it
does not change an existing member's password or active sessions.

Under **Member permissions → Edit multiple members**, select the members and
choose which permissions to grant, revoke or leave as they are. A batch is
applied together. Revoking permission to view requests or issues also removes
dependent capabilities unless the same change explicitly grants a related action.
