# Import Shelfmark reading history

This administrator procedure imports old reading requests and optional older
direct-download history without downloading them again. Keep Shelfmark running.
It does not migrate credentials, account permissions, notes, downloader links or
files. Library presence is checked separately; a fulfilled source request does
not prove that an entire manga or webtoon series is complete.

The current importer runs locally on the server. Unlike the Seerr wizard, it does
not yet connect to a remote Shelfmark API. Mount its `users.db` read-only or run
the tool on a host that can read the database. Never upload this database to a
repository: it contains private account data.

1. Identify the Shelfmark user IDs and existing Stories on Hand account IDs privately.
   Verify ownership through a known integration identity, or ask the account
   owner. Do not match solely by a similar name or email.
2. Create a private account mapping file outside the repository. It maps source
   user IDs to existing Stories on Hand account IDs, for example `{"2": 7, "4": 9}`.
   This only assigns history; it never merges logins or grants permissions.
3. Choose a stable, non-secret source-instance label. Keep the same label and
   database for later retries. The importer stores its one-way fingerprint.
4. Preview with an initialized Stories on Hand database and the read-only source:

```sh
python scripts/import_shelfmark_history.py \
  --source-db /import/shelfmark/users.db \
  --source-instance old-reading-server \
  --data-dir /data \
  --mapping /private/shelfmark-account-map.json
```

5. Check the matched/unmatched counts. Add `--include-direct-downloads` if you
   also want older download-history entries that have no request record. Entries
   without a verified owner remain unassigned. Then repeat with `--apply`.

The tool opens Shelfmark read-only and imports each record transactionally.
Request dates and times are preserved in UTC, along with source status, delivery
state and volume/series details. The interface displays request times in the
viewer's local timezone using a 12-hour clock. Existing native request dates,
metadata, permissions and active jobs are preserved. Repeated volumes share one
series request; their individual original records remain in private provenance.

Retries skip imported records, including source records whose request was later
deleted in Stories on Hand. No download jobs are started by importing history. Source
requests and existing library files remain untouched. Keep the mapping private
and remove temporary migration inputs after verification.

Requests contribute to their owner's recommendations. Repeated volumes and any
previously staged history are deduplicated by the catalog identity. Older direct
downloads with limited metadata can provide a title/author history signal; they
do not gain a fabricated external catalog ID or verified series total.

Administrators can filter Requests by user. Members see that a title was requested
without learning another person's identity. Books with verified existing files
can show Ready; illustrated series with only some files remain Partly ready.
