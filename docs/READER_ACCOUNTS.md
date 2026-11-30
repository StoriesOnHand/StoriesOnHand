# Reader accounts

An administrator can connect Kavita, Grimmory, or both under **Settings →
Connections**. Only connected reading apps appear in members' navigation and
account settings. These readers remain separate applications; they are not
required for movie or television requests.

## Connect a reader

Enter its backend address, the address members use in their browsers, and a native
administrator credential. Kavita uses an administrator API key; Grimmory uses its
administrator username and password. Test and save the connection. Credentials
are write-only in connection settings and encrypted in the application's data
volume. Changing the backend address requires entering its credential again.

For Kavita, automatic invitations require a release that does not write setup
links or confirmation tokens to logs. Leave the invitation privacy confirmation
unchecked until you have verified that property. Older upstream versions can log
these links; connecting an existing account does not require a new invitation.
Do not disable this guard merely to get an invitation working.

## Automatic member accounts

In **Connections → Reader accounts**, select the default libraries for new,
unrestricted profiles. Clearing every selection pauses future automatic accounts;
it does not delete or change existing native accounts. Only active, verified
Plex, Emby or Jellyfin identities are eligible. A member with an age, category or
rating limit requires a separate administrator review under **Users & access →
Content settings**. Choose whole libraries appropriate for that person.

Provisioning runs in the background and does not delay discovery or sign-in.
It creates a native member with ordinary reading permissions, not an
administrator. It grants only the selected libraries. Multiple workers and
retries share a durable lease and a stable native username. An uncertain result
is checked using the originally generated credential; it does not trigger a new
account or a password reset. An expired or rejected invitation is reported for
review. Retry explicitly after resolving the native invitation.

The owner profile is not automatically adopted or duplicated. It can link its
existing account, or receive an explicit library grant before creating a separate
member account. A changed reader address also requires an explicit existing-account
link rather than automatically creating another account.

## Existing accounts and passwords

Members use **Your account → Your reading accounts → Link existing account** to
prove ownership. Names and email addresses never establish a link. The same
native identity cannot be claimed by another profile. A limited profile must
match its current administrator-approved library grant.

**Show sign-in** is an explicit, authenticated action that returns only that
member's own credential. It is masked initially and removed from the dialog when
closed. Its response cannot be cached. Native passwords remain encrypted at rest.
After changing a password in the reader, use **Update saved sign-in** to verify
the new one. This does not change or reset the native password. Some readers
require a password change after the first native sign-in.

An existing native administrator can be linked only by a Stories on Hand
administrator. Its full native access remains independent and is labelled as
such. Use native member accounts when library restrictions are required.

## Changes, account links and boundaries

Changing a limited member's content settings requires reviewing each connected
reader's libraries. Native assignments are verified through the reader
administrator's stable user ID before the local change is committed. A member
password change cannot prevent an administrator from applying these assignments.
If a reader is unavailable, the operation fails for review; check each reader
after an interrupted operation, because separate applications cannot share one
database transaction.

Reader permissions cover whole libraries. Stories on Hand's title reviews and
US video ratings do not automatically filter every title inside a native reader.
Administrators must keep those libraries suitable for their members. Disabling
Stories on Hand access does not delete or disable an independent Plex, Emby,
Jellyfin or reader account. Manage native access in that application too.

When explicitly linking Stories on Hand profiles belonging to the same person,
native accounts and reading progress are preserved. Additional reader sign-ins
remain available to the resulting profile, without creating another native
account. Profiles with different content limits need their reader grants reviewed
first. Native reading-progress databases are not combined automatically.

Compatibility has been exercised with disposable, empty-library fixtures using
Kavita 0.9.1.4 with invitation-log redaction and Grimmory 3.5.0. Authentication,
native membership, member creation, library changes, privilege checks, credential
privacy and interruption recovery have separate tests. Other versions and real
operator acceptance require their own verification.
