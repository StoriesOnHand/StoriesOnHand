FROM ghcr.io/hotio/prowlarr@sha256:c882910eed226799a82dd7884882b90ab5c5aed96b22a8fe231c039d89b89284 AS indexer
FROM node:24-bookworm-slim AS hub
WORKDIR /src/ui
COPY ui/package*.json ./
RUN npm ci --ignore-scripts --no-audit --no-fund
COPY ui ./
RUN npm run lint && npm test && npm run build

FROM python:3.13.18-alpine3.25@sha256:2dafa4c95926379dcc636436837cce19e084c7c42cf65f141e011529febca06e AS native
RUN apk upgrade --no-cache && apk add --no-cache bash build-base meson ninja-build pkgconf curl xz gettext glib-dev expat-dev libjpeg-turbo-dev libpng-dev libwebp-dev libexif-dev lcms2-dev zlib-dev
COPY scripts/build-vips.sh /build-vips.sh
RUN sh /build-vips.sh /opt/vips

FROM python:3.13.18-alpine3.25@sha256:2dafa4c95926379dcc636436837cce19e084c7c42cf65f141e011529febca06e AS installer
ARG APP_VERSION=1.0.15
ARG APP_REVISION=unknown
ENV PYTHONDONTWRITEBYTECODE=1 PYTHONUNBUFFERED=1 STORIESONHAND_VERSION=${APP_VERSION} STORIESONHAND_REVISION=${APP_REVISION}
WORKDIR /app
COPY --from=native /opt/vips/lib/libvips.so* /opt/vips/lib/
COPY --from=native /opt/vips/source /opt/vips/source
COPY scripts/runtime-inventory.sh scripts/native-sources.sh /opt/vips/
ENV LD_LIBRARY_PATH=/opt/vips/lib
RUN apk upgrade --no-cache && apk add --no-cache bash coreutils spdx-licenses-text ffmpeg tesseract-ocr tesseract-ocr-data-eng \
    glib libexpat libjpeg-turbo libpng libwebp libwebpmux libwebpdemux libexif lcms2 zlib \
    && bash /opt/vips/native-sources.sh && bash /opt/vips/runtime-inventory.sh
# Docker copies this ownership and mode into new named volumes. Existing mounts
# replace these paths, so their ownership and contents are not changed.
RUN install -d -m 0700 -o 1000 -g 1000 /data /testing \
    && install -m 0400 -o 1000 -g 1000 /dev/null /data/.volume-ready \
    && install -m 0400 -o 1000 -g 1000 /dev/null /testing/.volume-ready
COPY requirements.txt requirements-server.txt ./
RUN python -m pip install --no-cache-dir --upgrade pip==26.3.1 \
    && python -m pip install --no-cache-dir --report /opt/runtime/python.json -r requirements-server.txt \
    && python -m pip check

FROM installer AS prepared
RUN python -m pip uninstall -y pip && rm -rf /usr/local/lib/python3.13/ensurepip \
    && cd /opt/runtime && sha256sum *.txt *.tsv *.json notices/* > manifest.sha256

# Ship only the prepared rootfs, not installer layers or bundled bootstrap wheels.
FROM scratch
COPY --from=prepared / /
COPY --from=indexer /app/bin/ /opt/indexer/
ADD --checksum=sha256:1f842c3eb5e6eb3f1143f5f5bf145cbea024e225e8ddc175af0f226dbad54c5b https://codeload.github.com/Prowlarr/Prowlarr/tar.gz/refs/tags/v3.1.0.5799 /opt/indexer-source.tar.gz
RUN chmod 444 /opt/indexer-source.tar.gz
ARG APP_VERSION=1.0.15
ARG APP_REVISION=unknown
ENV STORIESONHAND_VIDEO_ONLY=1
ENV PATH=/usr/local/bin:/usr/local/sbin:/usr/sbin:/usr/bin:/sbin:/bin LANG=C.UTF-8 LD_LIBRARY_PATH=/opt/vips/lib \
    PYTHONDONTWRITEBYTECODE=1 PYTHONUNBUFFERED=1 STORIESONHAND_VERSION=${APP_VERSION} STORIESONHAND_REVISION=${APP_REVISION}
WORKDIR /app
COPY storiesonhand_core ./storiesonhand_core
COPY storiesonhand_web ./storiesonhand_web
COPY ui ./ui
COPY --from=hub /src/storiesonhand_web/static/hub ./storiesonhand_web/static/hub
RUN python -c "from pathlib import Path; import gzip; [p.with_name(p.name+'.gz').write_bytes(gzip.compress(p.read_bytes(), compresslevel=9, mtime=0)) for p in Path('storiesonhand_web/static/hub/static').iterdir() if p.suffix in ('.js','.css') and p.stat().st_size >= 1024]"
COPY LICENSE NOTICE.md THIRD_PARTY_NOTICES.md DISCLAIMER.md AI_DISCLOSURE.md /app/legal/
COPY licenses ./licenses
COPY Dockerfile compose.yaml compose.hardened.yaml compose.build.yaml compose.public.example.yaml compose.libraries.example.yaml .env.example .dockerignore README.md LICENSE NOTICE.md THIRD_PARTY_NOTICES.md DISCLAIMER.md AI_DISCLOSURE.md SECURITY.md CONTRIBUTING.md PUBLIC_RELEASE.md REPLACEMENT_REVIEW.md DEVELOPMENT_STATUS.md source-provenance.json ./
COPY assets/release_notes.json ./assets/release_notes.json
COPY scripts ./scripts
COPY tests ./tests
COPY docs ./docs
RUN python scripts/package_source.py && chmod 444 /app/source-offer.tar.gz
LABEL org.opencontainers.image.title="Stories on Hand" org.opencontainers.image.description="Python server and React video hub for discovery, requests and library management" org.opencontainers.image.licenses="AGPL-3.0-only" \
      org.opencontainers.image.version="${APP_VERSION}" org.opencontainers.image.revision="${APP_REVISION}" \
      org.opencontainers.image.url="https://storiesonhand.com" org.opencontainers.image.source="https://github.com/StoriesOnHand/StoriesOnHand"
USER 1000:1000
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=4s --start-period=10s CMD python -c "import urllib.request; urllib.request.urlopen('http://127.0.0.1:8080/health', timeout=3)"
CMD ["gunicorn", "storiesonhand_web.runtime:create_app()", "--bind", "0.0.0.0:8080", "--workers", "1", "--threads", "8", "--timeout", "40", "--error-logfile", "-", "--log-level", "warning"]
