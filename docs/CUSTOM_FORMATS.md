# Guide profiles and native custom formats

Administrators can browse the packaged official TRaSH Guides snapshot in
**Settings → Quality profiles → Browse TRaSH Guides**. The catalog is available
offline. Its revision, retrieval date and original MIT license are included in
the source distribution. The runtime does not execute scripts from a guide or
send profile changes to another media manager.

Open a profile, review its enabled quality tiers and maximum file size, and
expand **Custom formats & scores** when needed. Applicable default format groups
are included, including their required and default formats. The profile's score
set is used first; a published default score is used when that set has no entry,
following the guide synchronization convention documented by
[Recyclarr](https://recyclarr.dev/reference/configuration/quality-profiles/#score_set).

A format with no published score needs an explicit administrator choice. **Use 0
for unscored formats** gives those formats no weight; it does not discard their
definitions or change published negative scores. Changes require **Review
changes** before activation. The approval digest covers the pinned profile,
resolved formats, scores and file limit. Changing any of them invalidates the
previous review. Activation does not change the selected defaults or resume a
paused acquisition worker. Choose the activated profile as a category default or
folder override separately.

The evaluator supports the conditions in the packaged snapshot: release title,
release group, source, resolution, quality modifier, indexer flags, language and
release type. Size and explicit edition metadata conditions are also validated.
Conditions are grouped by implementation: required conditions must all match,
and at least one condition in each group must match. All groups must match for
the format's score to apply. Negation, negative scores, quality groups and the
minimum score are preserved. Quality priority precedes custom-format score
within the administrator's preferred download route. Existing title, year,
episode, language and failed-release checks still apply.

Patterns have length and execution limits. A timeout or unverified language or
edition requirement cannot turn into a successful partial score. Movie and TV
source enums and Remux quality names are interpreted separately. Unsupported
conditions block activation instead of being omitted. Downloaded byte size and
video resolution are checked before a file is imported; measured stream metadata
and declared release quality remain distinct sources of evidence.

**Boundaries:** this enables native quality/custom-format selection for new
searches. Optional [RSS monitoring](RELEASE_MONITORING.md) applies the same rules
to missing requests. Opt-in upgrades/replacement, exact season/anime packs and per-minute size
definitions are documented under [video policies](VIDEO_POLICIES.md). Broader
replacement and multi-season reconciliation remain separate work. Existing files are
kept. Activating a guide is not a claim that those mature manager workflows are
complete, and it does not authorize overwriting files or retiring another app.

An existing imported draft stays blocked until explicitly reviewed and activated.
No automatic migration silently enables its acquisition rules.
