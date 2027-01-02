# Release maintenance

## Ship a new version

Submit changes through dev and merge the reviewed pull request into protected main.
Update both Dockerfile version arguments and the two identical release feeds in
`assets` and `storiesonhand_web` together. Write the user-facing changes in the first entry.
Use a new version for every app update. Keep documentation-only changes on the same version.

Verify builds and tests both Linux architectures before updating `latest`. Only then
does the release job create the matching GitHub tag and release from the merged commit.
An existing published version is never overwritten. Investigate a conflicting tag
or unpublished draft before retrying. If promotion failed, rerun both builds
together because staging tags include the workflow attempt number.

## Keep the public pages aligned

The organization and repository read the deployed app version from
[the public feed](https://storiesonhand.com/updates.json). The badge may be cached.
The organization uses the main repository’s banner and stable desktop screenshot paths.
Use only fictional demo data for screenshots. Update the files in `docs/images`
when the layout changes. The profile links to the latest GitHub release and full gallery.
No cross-repository token or profile commit is needed for routine releases.

## Registry maintenance

After release, the protected workflow checks all package versions and their manifest
references. It keeps numbered and custom tags, latest, configured digest pins,
the ten newest additional untagged CI image pairs, all builds younger than 30 days
and every child referenced by anything kept. Unknown untagged content is left alone.
Only complete staging pairs from the same run and attempt qualify. BuildKit provenance, both platforms and their retired untagged index are handled together. Incomplete pairs are kept.
At most 100 versions are removed per run, parent before child. A missing pin,
incomplete manifest or changing inventory stops cleanup. Check the Actions log
before retrying. Add a permanent digest to PINS before relying on an old untagged build.

For a read-only preview, use an authenticated GitHub CLI and Docker with GHCR
read access, then run `python3 scripts/maintain_registry.py` without flags.
Deletion requires package admin access for the repository workflow. Do not add
personal credentials to source. See [GitHub package recovery](https://docs.github.com/en/packages/learn-github-packages/deleting-and-restoring-a-package).
