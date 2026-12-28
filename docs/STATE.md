# Database admission and rollback

This release has two distinct modes. Default native mode is for a new,
empty private installation or its recognized Python v13 database. A Rust
v15 store is **not** a native Python store. Never try to make it one by
editing the version, dropping tables, clearing WAL files or rerunning setup.
Startup checks the database before initializing services, account tables,
owner credentials, sessions or journal mode. A refusal is not a repair.

The Linux offline adapter `storiesonhand_web.state_bridge.convert` has a
narrow compatibility contract. It supports Python-origin data with the exact
additional v14/v15 release-date tables, columns and indexes exercised by
`tests/test_state_bridge.py` (previous revision `a0d2054d`). It does not
translate Rust-only identity or authorization backends, foreign history or
library previews, a composite transfer key, different FK actions, active
workers, or arbitrary version-15 tables. Do not infer compatibility from a
version number. Unknown layouts require separate review and tests.

## Operator boundary

* Use an independently verified release digest. Quiesce **all** writers and
  external effects, isolate media and networking and require exclusive access.
  Neither a process lock alone nor a successful health check proves this.
  Abort if a journal, WAL or unsettled work remains. Do not enable automation.
* A is an owner-only source directory with `settings.json`, `gather.sqlite3`
  and optional encrypted connection and instance settings. Resolve configuration
  paths, mount identity, session settings and owner identity first. Production
  uses `/data` inside each isolated container. No concurrent alternate config.
  Source must be sealed; do not point Python at A. Only use new, nonexistent
  sibling destinations on the same private filesystem. Never include media.
* `convert(A, B)` checks A read-only, stages a private copy, adds a bridge
  record binding the source and settings, revalidates, and publishes without
  replacement. The schema marker stays 15. Check **all** accounts, sessions,
  opaque settings, ownership, requests, history, queue subscriptions and
  receipt identities independently. Require denied cross-account access.
  Mount only B as `/data`, with `STORIESONHAND_STATE_MODE=converted` and
  `STORIESONHAND_VIDEO_ONLY=1`. Converted background work stays off. Reject
  setup screens, changed identities, lost sessions or any mismatch. No automatic
  service switch, filesystem changes to media, or migration on startup.
* Before admitting writes, rehearse the reverse transition. After B receives
  writes, **A is stale**. Stop writers again, seal B and run
  `convert(B, C, reverse=True)` to another new destination. This preserves
  the committed B database and encrypted files, removing only the bridge
  record/table. Compare C against sealed B including deletions, revocations,
  new receipts and ordering. Verify the previous runtime against C in isolation
  before routing traffic. Keep A and B intact. Never replay jobs as a substitute
  for comparing receipts. If state no longer fits the contract, stay stopped
  and reconcile under separate authorization rather than losing writes.

The fixture proves only its stated lineage, not the shape of a deployed store.
A source merge, a release and an approved live transition are separate decisions.
