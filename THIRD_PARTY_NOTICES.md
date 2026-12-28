# Third-party notices

## Raster processing (test branch)

[pyvips 3.2.0](https://pypi.org/project/pyvips/3.2.0/) (MIT) uses CFFI and
[pyvips-binary 8.18.8](https://pypi.org/project/pyvips-binary/8.18.8/)
(LGPL-3.0-or-later, including separately licensed components). See the installed
wheel licenses and [component notices and build recipes](https://github.com/kleisauke/libvips-packaging/blob/v8.18.8/THIRD-PARTY-NOTICES.md).
The Linux CPython 3.13 runtime uses the manylinux 2.28 ABI3 wheels on x86_64
and aarch64. No system libvips installation or runtime download is intended.
The trial does not authorize redistribution; verify corresponding source and
component notices before any release.

## Signed-in video hub

The React client adapts the owner-supplied Stories on Hand video hub from
[the public project](https://github.com/StoriesOnHand/StoriesOnHand/tree/a0d2054d75d223b969edcc9bac31fb3203f6bac2/ui)
for the original Python service. Its runtime, icons, CSS and bundled fonts
are covered by the [included notices](licenses/Video-Hub.txt).

Stories on Hand is an independent project. The following notices apply to reused
material; the original reference application trees are not included or required.

| Material | Upstream | Retained license |
| --- | --- | --- |
| Media-provider artwork | [Seerr](https://github.com/seerr-team/seerr) | [MIT](licenses/Seerr-MIT.txt) |
| Historical Hardcover query attribution (earlier releases) | [Shelfmark](https://github.com/calibrain/shelfmark) | [MIT](licenses/Shelfmark-MIT.txt) |
| Quality profiles and custom formats | [TRaSH Guides](https://github.com/TRaSH-Guides/Guides) | [MIT](storiesonhand_web/data/TRaSH-MIT.txt) |
| Browser PDF renderer (pdfjs-dist 6.5.438; unmodified distribution modules) | [Mozilla PDF.js](https://github.com/mozilla/pdf.js) | [Apache-2.0](licenses/PDFjs-Apache-2.0.txt) |

The PDF viewer and worker are bundled from [pdfjs-dist 6.5.438](https://www.npmjs.com/package/pdfjs-dist/v/6.5.438).
The matching source is [Mozilla PDF.js v6.5.438](https://github.com/mozilla/pdf.js/tree/v6.5.438).
The browser does not fetch viewer code from a CDN.

Import fingerprints and the guide snapshot revision are retained in
[source-provenance.json](source-provenance.json). Runtime settings, credentials,
account databases and personal media are excluded.

[NOTICE.md](NOTICE.md) also covers fonts, publisher artwork, public metadata and
other attribution. No affiliation or endorsement by these projects is implied.
Stories on Hand does not distribute Sonarr, Radarr or Prowlarr program source.
