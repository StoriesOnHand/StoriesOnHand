# Free books and films

Open **Free books & films** in the sidebar. Search by title or author, choose a
catalog, and use **Show more titles** to continue browsing. Source and rights
details appear when a cover is opened. No extra container or API key is required.

Catalogs exclude advertising-supported streaming, subscriptions, trials,
rentals and purchases:

- Standard Ebooks editions, with their [US public-domain notice](https://standardebooks.org/uncopyright).
- Internet Archive feature-film and Prelinger collections with explicit Public
  Domain Mark, CC0, public-domain dedication, CC BY or CC BY-SA declarations.
  Unknown licenses and restricted items cannot be imported. These are source
  declarations, not independent copyright determinations.
- Project Gutenberg public-domain book metadata through [Gutendex](https://gutendex.com/),
  with title/author search, pagination and account-language filtering. Verified
  EPUB editions can be imported from its official PGLAF mirror. This public
  metadata service and mirror can be unavailable; other sources remain usable.
- Blender Foundation open films, beginning with
  [Big Buck Bunny](https://peach.blender.org/about/) and
  [Sintel](https://durian.blender.org/about/), with attribution and rights links.

Standard Ebooks and Archive provide searchable catalogs beyond the offline
featured shelf. One bounded page is fetched at a time and successful results
are cached. Typing uses a short debounce; superseded responses cannot replace a
newer search. The read-only demo uses its local featured shelf without network
access to production services.

## Add an edition to the library

For Standard Ebooks, verified Gutenberg EPUB editions and supported Archive films,
**Add to library** opens a short
source-and-rights confirmation. The server rechecks publisher identity, current
license and the available file instead of accepting a user-supplied download URL.
Budgets, approvals, acquisition pause and content permissions still apply. A
generic request cannot bypass confirmation.

The native worker downloads the offered EPUB or MP4 directly, without indexers,
download clients or streaming extractors. It preserves the offered quality.
Contents, identity, language, size and available source checksums are validated
before the normal no-overwrite import into configured folders. An attribution
sidecar retains source and rights information. Existing copies are not replaced;
direct free editions do not participate in quality upgrades.

Transfers have publisher-only HTTPS redirects, bounded size/time/concurrency,
private staging and restart recovery. Removing a request or revoking its content
permissions prevents publication. Unavailable or unverifiable editions wait for a
later retry. Unknown language tags cannot establish a translated edition. These
checks are tested with fictional publisher responses and temporary media only.

The application does not scrape restricted feeds or follow guessed file URLs.
Standard Ebooks uses public book pages, not the membership-only OPDS feed.
Project Gutenberg's main website has
[automation restrictions](https://www.gutenberg.org/policy/terms_of_use.html).
The application fetches its catalog metadata through Gutendex and transfers EPUBs
only from `gutenberg.pglaf.org`, an official mirror identified in the project's
[mirroring instructions](https://dev.gutenberg.org/help/mirroring.html). It checks
the exact Gutenberg ID, public-domain declaration, text media type, declared EPUB
format and known language, then chooses an EPUB explicitly listed in that book's
mirror directory. It never automates the main website, guesses a download file,
or falls back around a denial. Missing formats, ambiguous languages or unavailable
mirror listings retain the ordinary publisher link. The original EPUB and its
included license are preserved; public-domain declarations concern the US and
still require the user's country-specific rights confirmation.
Collection-wide descriptions do not establish permission for every member.

Public-domain status differs between countries. A Creative Commons license can
require attribution. Free streaming, library lending, and free downloads have
different permissions. Nothing on this page bypasses a subscription or DRM.
The ordinary account category/age/rating policy is enforced server-side;
unrated films and unreviewed reading titles remain hidden where a policy
requires a verified audience rating. Free availability never assigns a rating.

Protocol references: [Archive search](https://archive.org/advancedsearch.php),
[Archive metadata API](https://archive.org/developers/md-read.html), and
[Gutenberg machine-readable catalogs](https://www.gutenberg.org/ebooks/offline_catalogs.html).
