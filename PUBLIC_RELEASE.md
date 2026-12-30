# Release checklist

Stories on Hand is beta software. A public repository and passing tests do not
establish complete compatibility or authorize removing an operator's existing apps.

For every major feature or navigation change, update the GitHub README and screenshots, the public tour, the in-app and web help guide, and the isolated demo in the same pull request. Use fictional examples, verify Pro and Simple on desktop and mobile, and test links. After authorized publication, check the served demo, help and README against the release. Preserve the metadata worker and demo isolation.

Before publishing a release

- Run the application suite on Linux, browser behavior checks, script syntax checks
  and source safety checks. Use only fictional accounts and temporary files.
- Review permission changes, account privacy, downloads, file publication,
  cancellation, restart recovery and resource bounds independently.
- Scan the intended source snapshot and all history that will be published using
  a pinned secret scanner with redacted output. Review findings individually.
- Exclude private settings, credentials, account databases, personal media,
  deployment addresses, local notes and identifying asset metadata.
- Check README/help/Compose examples against a clean prebuilt installation and
  restart. Preserve an existing installation's mounts and data during upgrades.
- Include required license notices and a source offer matching the distributed
  runtime. Keep AI assistance and responsible-use disclosures visible.
- Verify image architectures, immutable build tags and the public `latest` channel.
  Publish accurate release notes and document limitations.

A suitable offline scan uses a read-only source mount and no network:

```sh
docker run --rm --network none -v "$PWD:/repo:ro" ghcr.io/gitleaks/gitleaks@sha256:c00b6bd0aeb3071cbcb79009cb16a60dd9e0a7c60e2be9ab65d25e6bc8abbb7f dir /repo --redact=100 --no-banner --config=/repo/.gitleaks.toml
```

Run history scanning too when publishing existing history. Do not suppress new
findings with broad path exclusions. Reports must never contain secret values.
