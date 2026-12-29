# Third-party notices

## Raster processing — test candidate, not distribution clearance

The application uses [pyvips 3.2.0](https://pypi.org/project/pyvips/3.2.0/)
(MIT, copyright 2017 John Cupitt; full text in pyvips-3.2.0.dist-info/licenses)
via CFFI with the replaceable shared [libvips 8.18.8](https://github.com/libvips/libvips/releases/tag/v8.18.8)
(LGPL-2.1-or-later). This is not the
pyvips-binary bundle. The GIF decoder is the embedded NetSurf libnsgif revision
in that source, MIT (Richard Wilson, Sean Fox, Michael Drake). No warranty.

In **each image** read `/opt/vips/source/` as an ordinary user. It contains
`libvips-LICENSE`, `libnsgif-COPYING`, the complete unmodified upstream
`vips-8.18.8.tar.xz` (including notices, patches and build definitions), and
`packages.txt` mapping each linked Debian library package and binary version to
its exact source version. `notices/<package>.txt` carries original copyright,
license terms and exceptions; referenced standard texts are under
`/usr/share/common-licenses`. The corresponding signed-index Debian source
sets (.dsc, upstream and packaging archives) accompany those libraries here,
not a promise to retrieve rolling URLs later. Verify with `sha256sum -c SHA256SUMS`
from that directory; use `dpkg-source -x file.dsc` for Debian sources.
The application archive `/app/source-offer.tar.gz` includes the Dockerfile and
build scripts. Keep the native directory with the image; the application
archive alone does not replace it. Other Debian package notices remain in
`/usr/share/doc/<package>/copyright`.

Modification for personal use and reverse engineering for debugging such
modifications are permitted. Extract the tar.xz on a matching build host,
install the Dockerfile native-stage dependencies, edit as desired and run
`sh scripts/build-vips.sh "$PWD/alternate" "$PWD/vips-8.18.8"`. Mount
`alternate/lib` read-only at `/replacement` and set `LD_LIBRARY_PATH=/replacement`
to load an ABI-compatible libvips.so.42 without changing the application.
For a changed dependency include its compatible SONAME there too, or rebuild
the image from source. See the Verify raster jobs for the offline loader check.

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
other attribution. The Linux image includes Debian FFmpeg, Tesseract and dependencies. See
`/opt/runtime/` for installed binary/source versions, dependency edges, copied
copyright notices (also see `/usr/share/common-licenses`), build configuration,
FFmpeg and Tesseract sources under `media/`, and Python installation records.
`locations.txt` is a build-time Debian source index, **not** a source offer.
Before distribution, preserve and provide corresponding sources and build
materials for the full applicable set alongside each image, verify bundled
components and Python/UI notices, and review codec rights in target jurisdictions.

No affiliation or endorsement by these projects is implied.
Stories on Hand does not distribute Sonarr, Radarr or Prowlarr program source.

## Integrated indexer service
Prowlarr 3.1.0.5799 from https://github.com/Prowlarr/Prowlarr runs as a separate, unmodified local process. Its GPLv3 license is in /opt/indexer/LICENSE and the corresponding upstream source archive is included at /opt/indexer-source.tar.gz. Provider definitions are maintained at https://github.com/Prowlarr/Indexers.
