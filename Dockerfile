FROM node:24-bookworm-slim AS hub
WORKDIR /src/ui
COPY ui/package*.json ./
RUN npm ci --ignore-scripts --no-audit --no-fund
COPY ui ./
RUN npm run lint && npm test && npm run build

FROM python:3.13-slim@sha256:2d44738ebf4ce5f63b9d9ea871e9c7cfdc0426f7b0c97cac915fd88ded1d86bb AS native
RUN apt-get update && apt-get install -y --no-install-recommends meson ninja-build g++ pkg-config curl xz-utils gettext libglib2.0-dev libexpat1-dev libjpeg-dev libpng-dev libwebp-dev libexif-dev liblcms2-dev zlib1g-dev
COPY scripts/build-vips.sh /build-vips.sh
RUN sh /build-vips.sh /opt/vips

FROM python:3.13-slim@sha256:2d44738ebf4ce5f63b9d9ea871e9c7cfdc0426f7b0c97cac915fd88ded1d86bb AS installer
ARG APP_VERSION=0.7.2
ARG APP_REVISION=unknown
ENV PYTHONDONTWRITEBYTECODE=1 PYTHONUNBUFFERED=1 STORIESONHAND_VERSION=${APP_VERSION} STORIESONHAND_REVISION=${APP_REVISION}
WORKDIR /app
COPY --from=native /opt/vips/lib/libvips.so* /opt/vips/lib/
COPY --from=native /opt/vips/source /opt/vips/source
COPY scripts/runtime-inventory.sh scripts/native-sources.sh /opt/vips/
ENV LD_LIBRARY_PATH=/opt/vips/lib
RUN apt-get update && apt-get upgrade -y --no-install-recommends \
    && apt-get install -y --no-install-recommends ffmpeg tesseract-ocr tesseract-ocr-eng \
    libglib2.0-0t64 libexpat1 libjpeg62-turbo libpng16-16t64 libwebp7 libwebpmux3 libwebpdemux2 libexif12 liblcms2-2 zlib1g \
    && bash /opt/vips/native-sources.sh && bash /opt/vips/runtime-inventory.sh && rm -rf /var/lib/apt/lists/*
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
ARG APP_VERSION=0.7.2
ARG APP_REVISION=unknown
ENV PATH=/usr/local/bin:/usr/local/sbin:/usr/sbin:/usr/bin:/sbin:/bin LANG=C.UTF-8 LD_LIBRARY_PATH=/opt/vips/lib \
    PYTHONDONTWRITEBYTECODE=1 PYTHONUNBUFFERED=1 STORIESONHAND_VERSION=${APP_VERSION} STORIESONHAND_REVISION=${APP_REVISION}
WORKDIR /app
COPY storiesonhand_core ./storiesonhand_core
COPY storiesonhand_web ./storiesonhand_web
COPY ui ./ui
COPY --from=hub /src/storiesonhand_web/static/hub ./storiesonhand_web/static/hub
COPY LICENSE NOTICE.md THIRD_PARTY_NOTICES.md DISCLAIMER.md AI_DISCLOSURE.md /app/legal/
COPY licenses ./licenses
COPY Dockerfile compose.yaml compose.starter.yaml compose.build.yaml compose.public.example.yaml compose.libraries.example.yaml .env.example .dockerignore README.md LICENSE NOTICE.md THIRD_PARTY_NOTICES.md DISCLAIMER.md AI_DISCLOSURE.md SECURITY.md CONTRIBUTING.md PUBLIC_RELEASE.md REPLACEMENT_REVIEW.md DEVELOPMENT_STATUS.md source-provenance.json ./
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
CMD ["gunicorn", "storiesonhand_web.app:create_app()", "--bind", "0.0.0.0:8080", "--workers", "1", "--threads", "8", "--timeout", "40", "--error-logfile", "-", "--log-level", "warning"]
