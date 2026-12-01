# Request approvals and budgets

Administrators use **Settings → Request policies** for the member default or an
account override. Policies apply to new requests; existing requests and migrated
history retain their status. Administrators' own requests are exempt. Members
can read their own policy/usage, not another user's limits or request history.

Each category has a rolling title budget with a configurable period of 1–365 days (default 7); **0 means unlimited**. A
collection counts every new title separately. Existing requests are not charged
twice; deletion does not refund usage. Account linking carries source-account
usage into the primary account. TV budgets count shows rather than episodes.

Reservations and collection creation use one immediate database transaction.
Concurrent requests cannot overspend and oversized collections cannot leave half
their requests or budget entries behind.

Members see **Awaiting approval** where required. Administrators approve or
decline individual requests or all pending members of a collection from Requests.
Already reviewed members are kept. Pending/declined requests cannot start through
retries, manual version selection, collection expansion or the worker. Approval
still honors acquisition pause, owner access/content permissions, title blocking,
removal suppression and configured destinations.

These controls do not themselves send external notifications. Requester identities
remain administrator-only.

Choose **Use default policy for this member** to remove an override. The member then follows future changes to the server default. Changing the rolling period immediately recalculates usage from the existing ledger.
