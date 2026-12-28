# Video discovery and Plex watchlists

**Search → Explore video filters** and video category **Filters** open native TMDB
discovery. Filter movies, TV and anime by genre, original language, release years,
popularity/rating/date and a country's streaming services. Optional studio/network
identifiers are TMDB IDs; network filters apply only to television. Results are
paginated and pass the same account categories, ratings and blocked-title checks
as search. Anime discovery uses Japanese animation; it does not include every
regional animation convention.

Choose **Choose episodes** beside a season to see each episode's air date,
description and library availability. **Monitor episode** adds that episode to
your request. Episodes with a confirmed air date become eligible on that date.
You can also request whole seasons and include future seasons from the season
picker. **Stop monitoring** changes your own request and keeps existing files.
If a download or import is already running, wait for it to finish before
stopping monitoring. Other members' choices stay independent.

Cast members open paginated filmographies. Their movie/show results also pass
account content restrictions. **More → Where to watch** shows country-specific
subscription, rental, purchase, free and advertising-supported offers separately,
with the required JustWatch attribution and TMDB provider link. These are metadata
links, not downloads or additions to the completely free catalog. That catalog
continues to exclude ads, subscriptions and trials.

## Optional Plex watchlist sync

In **Your account → Plex watchlist**, sign in through your own Plex account and
choose **Save titles only** or **Save and request titles**. The latter requires
explicit confirmation that existing watchlist titles also create real requests.
It uses that member's encrypted Plex credential, never an administrator's household
watchlist. Off removes the saved credential. Local/non-Plex sign-ins may disconnect
an existing integration but cannot connect another person's list.

The background worker checks twenty entries at a time every fifteen minutes.
Titles require an exact Plex-provided TMDB identifier and verified catalog
metadata; ambiguous title-only matches are skipped. Current account restrictions,
blocked titles, request budgets and approvals apply before requesting. Saving
alone does not request. Downloading remains subject to the ordinary global pause
and engine rules. Disabled accounts or revoked server access stop new additions.

Repeated syncs preserve existing requests and do not resurrect a processed request
after the member deletes it. Removing a remote watchlist item never deletes local
files, requests or history. A disconnect during a remote fetch is checked again
before applying its results. Plex cloud compatibility can change; unavailable
pages leave existing data intact and retry later. Synchronization is off by default.
