# Stories on Hand development rules

Read README.md before changing architecture or planning a deployment.

- Use Stories on Hand in public copy and storiesonhand for project identifiers.
  Preserve existing account data, sessions and configured addresses during upgrades.
- The application uses its native acquisition engine. Do not add a bridge through
  Sonarr, Radarr, Seerr or Shelfmark. Prowlarr remains the search connector and
  manages indexers; do not copy indexer credentials into this application.
- Music management is outside this project's scope.
- Do not retire, restart, migrate or modify an existing connected application
  without explicit operator authorization. Passing tests is not user acceptance.
- Development and tests must use fictional accounts and temporary media fixtures.
  Never download, import, rename, remove or replace live media to test a feature.
- Acquisition starts paused. Default deployments use an isolated test destination.
  Shared-library imports require explicit configuration and approved writable
  mounts. Never overwrite existing files or modify download/seeding sources.
- Library removal is an administrator action with a file preview and deliberate
  confirmation. Keep requests, taste history, unrelated files and download sources.
- Preserve third-party licenses and source provenance. Document unsupported
  features honestly; imported source or passing tests do not establish parity.
- Never print or commit credentials, runtime settings, account databases, private
  service addresses or personal library records. Use private credential storage.
- Ask before backups or exports. Include public AI-assistance disclosure.
- Keep public documentation focused on installation, features, limitations and
  contribution rules. Operator-specific notes belong outside the repository.
