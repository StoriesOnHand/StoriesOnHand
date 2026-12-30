# Folders and media naming

Administrators configure **Settings → System → File naming**. Choose Portable to keep plain title and year folders, Plex for brace-delimited TMDB IDs, or Jellyfin / Emby for bracketed IDs. Check the example paths before saving. A new folder format can split a series across two directories. Preserve the current series folder template when extending an existing library.

The optional presets use measured media tags when available. An HD or 4K variant adds a readable version label before the extension. External subtitles share the full stem, including the version. A daily Sonarr template starting with the series title and year followed by the air date also receives a season and episode number when needed. Review the proposed translation before applying.

Reference layouts follow [Plex](https://support.plex.tv/articles/naming-and-organizing-your-tv-show-files/), [Jellyfin](https://jellyfin.org/docs/general/server/media/shows/), [Emby](https://emby.media/support/articles/TV-Naming.html), [Sonarr](https://trash-guides.info/Sonarr/Sonarr-recommended-naming-scheme/) and [Radarr](https://trash-guides.info/Radarr/Radarr-recommended-naming-scheme/).
Members cannot read or change these settings. The public demo shows read-only
fictional examples.

The defaults produce recognizable movie and episode paths:

```text
Movies/Example Movie (2010)/Example Movie (2010).mkv
TV/Example Series (2010)/Season 01/Example Series (2010) - S01E01 - Episode name.mkv
TV/Example Series (2010)/Season 00/Example Series (2010) - S00E01 - Special.mkv
```

Configure movie, series, season and specials folders separately from filenames.
Standard, daily and anime episode formats are independent. Choose daily naming
for television to use verified air dates; episodes without an air date retain
the standard season/episode format. Anime uses its own format and may include a
verified absolute number alongside season and episode numbers.

The available-token reference is authoritative. Supported tokens include titles,
year, season, episode, absolute number, air date, known IDs and measured stream
metadata. Numeric tokens accept `:0`, `:00` and `:000` padding. For example:

```text
{Movie CleanTitle} {(Release Year)} {imdb-{ImdbId}} {edition-{Edition Tags}} {[Quality Full]}
{Series TitleYear} - S{season:00}E{episode:00} - {Episode Title}
```

Optional wrappers disappear when their metadata is unavailable. Quality labels
from file inspection describe measured resolution; the application does not
invent a Blu-ray origin, release group, edition or custom-format score. Unknown
tokens, paths and malformed templates are rejected rather than silently copied.
In a verified season pack, a file covering consecutive canonical episodes uses
the selected range style, such as S01E01-E03. It is stored once for all of those
episodes. The profile’s season-pack setting controls automatic pack searches.

Preview is pure formatting using fictional metadata. Saving affects **new
imports only**. No existing library is renamed. Movie and episode rename switches
preserve the original release stem when off. Matching external subtitle stems
follow the video name, preserving declared language and forced/SDH flags.

Missing category folders may be created only below an existing approved writable
library mount. Missing mount roots are never recreated. Path bounds, file
validation, free-space checks, verified-copy hashing and no-overwrite publication
still apply. Downloads and seeding sources are preserved. Reading files keep
their separate existing naming behavior.

The templates implement a supported subset of Arr naming, not every Sonarr or
Radarr token or release-management feature.
