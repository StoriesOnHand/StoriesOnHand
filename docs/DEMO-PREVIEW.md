# Isolated Rust demo preview

This preview uses the same Rust server and live UI as the application, but always
starts in `SOH_DEMO_MODE` with a fresh synthetic database. It does not read or
modify the personal installation or the public demo deployment.

## Run

Build the current server, then use the launcher:

```sh
cargo build --locked -p soh-server
scripts/demo-preview.sh
```

The server binds only to `127.0.0.1` on a free port chosen by the launcher.
Set `SOH_DEMO_PORT` to request a specific loopback port. Set `SOH_DEMO_BINARY`
to test a specific binary, or `SOH_DEMO_SCRATCH_ROOT` to choose a different
parent for disposable storage. The launcher removes its scratch directory when
the server exits.

The demo is read-only: personal cookies and API keys are ignored, all mutating
HTTP methods are rejected, and background workers are disabled. Its catalog,
library, and requests are synthetic fixtures. No deployment or container image
is changed by this preview.

## Verify

```sh
cargo test --locked -p soh-server --test demo_http
cargo test --workspace --locked
```

For a clean build that cannot reuse another worktree's artifacts, set
`CARGO_TARGET_DIR` to a new scratch directory before running those commands.
