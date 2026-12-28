# Remove a title from the library

An administrator opens a title, selects **More → Delete from library**, reviews
the exact file list and types the title to confirm. This differs from **Delete
request**, which never removes library files.

The preview shows matched files, their size and a conservative reclaimable-space
estimate. Shared hardlinks may reclaim less space. Existing files outside the
configured writable mounts, download folders and seeding sources are protected.
No backup is created by this action. Unmatched artwork or other files stay in
place; only empty directories are removed, preserving category and mount roots.

The operation requires shared-library mode and existing approved writable mounts.
A read-only inventory path must map to the same physical file in the writable
library. The server validates the administrator, preview owner, confirmation,
expiry, current paths and file fingerprints. Changed files require a fresh
preview. Active downloads/imports or an active acquisition worker prevent removal
until the work finishes. The action does not stop a download client or its seeding.

Requests, catalog metadata, personal taste feedback and recommendation history are
retained. The title's acquisition jobs become **Removed from library**. Automatic
acquisition is durably suppressed, including TV/anime aliases of the same catalog
series. Other users cannot restart downloading a removed title through a request.
It remains eligible for recommendations; deletion is not title blocking.

An administrator can choose **More → Resume acquisition** and confirm the title
to permit existing requests to search again. This can create new downloads.
If permissions or a changed file interrupt removal, acquisition stays off and the
message reports how many files were removed. Preview again to inspect what remains.

Tests use temporary fictional libraries. A test pass does not authorize deleting
any media from a live installation.
