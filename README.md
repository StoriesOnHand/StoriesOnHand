# Stories on Hand — Python + React

**Source only.** Image and release publication is on hold pending review of
codec redistribution, corresponding sources, notices and security advisories.
The publisher is parked outside `.github/workflows`; reactivation requires a
separate reviewed change. No preview image is authorized by this merge.

This preview restores the Python server and signed-in video hub from
`python-ui` revision `1a510c236e906f391c308eda2c6d664617278cc9`, based on
`a2f7ab1687a779748fa60a226196eaaba6d3fb3b`. The previous Rust implementation
remains in Git at `a0d2054d75d223b969edcc9bac31fb3203f6bac2`.
The hub is for movies, television and anime. Historical reading records are
not deleted. Earlier installation guides describe older releases.

**Not an in-place upgrade.** Never mount a Rust database in the Python app,
reuse its volumes or initialize a fresh store in place of an existing account.
See [the state boundary](docs/STATE.md). A source merge or numbered preview
is not permission to migrate or switch a running service.

## Upgrading an earlier Python installation

Start with the [offline compatibility check](docs/PYTHON_UPGRADE.md). The image can verify an older Python v13 store and prepare a separate copy with downloads paused. Keep the original image and volumes intact.

## Isolated evaluation

Use an empty directory and unique Compose project for new synthetic testing
only. Once a numbered preview has been published, verify the matching release
revision and pin the image by its `ghcr.io/storiesonhand/storiesonhand@sha256:…`
index digest. Do not use `latest`. The starter binds to loopback, has no media
mounts and uses private volumes. The host-folder example has a separate
networkless initializer; keep downloads read-only and library writes disabled.

```sh
docker compose -p soh-python-preview -f compose.starter.yaml up -d
docker compose -p soh-python-preview -f compose.starter.yaml exec -T storiesonhand cat /data/setup-code.txt
```

Enter the private setup code at http://localhost:18187. Use HTTPS for remote
access. Acquisition starts paused. Keep Prowlarr, your download clients and
media servers separate. TMDB is required for online video discovery.

## Development

Use Python 3.13, `python -m pip install -r requirements-server.txt`, FFmpeg,
Tesseract with English language data and Node 24. For a source build, use Node 24 and run `npm ci --ignore-scripts`,
`npm run lint`, `npm test` and `npm run build` from `ui/` before starting
Python or running `python -m unittest discover -s tests` at repository root.
The Dockerfile builds the client automatically. Authentication uses the existing
session and CSRF checks. Transfers reflect loaded requests, not a separate
downloader console. Advanced setup remains on the Python administration pages.

In **Releases**, request managers can choose an active request or episode and
select **Search indexers**. Search requires Prowlarr, which still manages the
indexers and their credentials. The protocol list shows configured download
clients, not a live health check. Search alone does not queue a download.
When acquisition is enabled, confirm a matching release to submit it through
SABnzbd (Usenet) or qBittorrent (torrent). A pending selection is not a receipt.
If submission is unconfirmed, select the affected request or episode in
**Releases** and choose **Check download client**. A unique matching record
resumes tracking without a new upload. If no match appears, inspect the queue
and history before confirming absence. This returns the job to manual review;
select a release again only if you intend to retry.

Found a bug? [Open an issue](https://github.com/StoriesOnHand/StoriesOnHand/issues).
Use fictional examples and remove credentials, private addresses and personal
library records. Report security issues through [the security policy](SECURITY.md).
Development and test instructions are in [CONTRIBUTING.md](CONTRIBUTING.md).

## License and responsible use

**AGPL-3.0-only.** Reused components retain their required licenses and notices:
[LICENSE](LICENSE) · [NOTICE](NOTICE.md).

Use only media and sources you are legally entitled to access. Stories on Hand
does not supply media or grant rights to third-party content, and does not endorse
copyright infringement. It is provided without warranty. [Full disclaimer](DISCLAIMER.md).

AI tools assist with code, documentation, design and some visual assets.
[AI disclosure](AI_DISCLOSURE.md).
