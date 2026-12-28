# Video quality, upgrades and packs

Open **Settings → Quality profiles → View profile** for selection policies.
Administrators can choose a profile and approved destination for an individual
request. HD and 4K are independent requests, with separate job identities and
file-backed resolution checks. Ordinary members cannot override administrator
folder/profile choices.

## Quality and size

Quality order, enabled tiers and supported custom-format scores determine the
best eligible copy. Minimum scores and quality/format cutoffs remain enforced.
Guide qualities can have minimum, preferred and maximum MB/min values. Runtime
comes from verified catalog metadata; missing runtime is not guessed. Downloaded
bytes and actual streams are checked again before import.

## Better copies and resource use

**Monitor better copies** needs an activated upgrade-enabled profile. Attainable
cutoffs stop further searches. Healthy optional Prowlarr RSS supplies upgrade
candidates without a full provider search for every satisfied title. If feeds
are unavailable, fallback search is bounded globally and per title.

Under **Corrected releases**, use **Prefer for new downloads** to break ties
after the usual protocol, quality, format and language preferences. **Prefer and monitor for
corrections** also searches past the quality cutoff when upgrade monitoring is
enabled and a comparable earlier release is known. The default uses normal
scoring. A correction must keep the same quality and comparable release name.
REPACK requires the original group, while PROPER may come from another group.
Numbered revisions must advance. Unknown release groups and adopted files with
no original release identity do not trigger corrective downloads. Existing
profiles and previous-file retention keep their configured behavior.

Only a known, verified baseline can be upgraded. Native imports already have
that baseline. For an existing library copy, an administrator can review measured
resolution and source-quality evidence, choose one copy per movie/episode and
confirm its adoption. Unknown source quality requires an explicit choice; height
alone does not establish WEB-DL versus Blu-ray. The request language, profile,
folder, season scope and current permissions are checked again. Reviews are paged
in twenty-file batches, and monitoring is a separate explicit option. Future
checks verify the current copy, not every earlier file kept by the retention
policy. Switching between an isolated test library and the shared library does
not turn a file with the same name into an upgrade baseline.

Earlier files remain by default. **Settings → Library folders → Video file
handling → Replace earlier SOH copies** separately permits retirement after a
verified new copy is ready. Changed files, active playback, shared baselines,
revoked permissions and changed folders prevent retirement. A recovery journal
protects interrupted file work. Failed upgrades retain the fulfilled copy; an
uncertain client submission waits for administrator reconciliation. Download
and seeding files are never removed by this policy.

**Prefer hardlinks** is another optional setting. Video imports can avoid another
data copy on compatible filesystems with sufficient source permissions. The
destination free-space reserve still applies, but space for a second full copy is
only needed if linking fails and a verified copy is required. Sources are not
renamed or edited in place.

## Season and anime packs

**Try complete season packs** can select fully aired seasons of ended or returning
shows, and exact multi-season batches matching the requested scope. Absolute-only
anime packs require a complete verified absolute-to-season/episode mapping.
When using alternate episode numbering, a pack must state its exact episode
range, for example `S05E09-E10`, `S05E09-S05E10` or `5x09-5x10`. A season
label alone cannot prove it covers the requested episodes. A
combined video is accepted only if that range maps to consecutive episodes in
one library season, in order. No filename can invent a missing catalog mapping.

Every file must identify one requested episode or an exact uninterrupted range
in the same canonical season. A combined file is stored once, with a shared
library path credited to each included episode. Overlapping, unrequested,
missing, future and ambiguous files fail validation. Individual episode jobs keep
their language, variant, profile and selected-season scope; all pack videos are
checked before publication. Failed or unavailable packs release the individual
episode searches. Imported files use the native episode/season naming rules.

See [library layout and file handling](LIBRARY_LAYOUT.md) and the
[replacement boundaries](../REPLACEMENT_REVIEW.md). Operator acceptance and remote
source availability remain separate from automated fictional tests.
