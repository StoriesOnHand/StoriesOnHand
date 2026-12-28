FROM node:24-bookworm-slim AS hub
WORKDIR /src/ui
COPY ui/package*.json ./
RUN npm ci --ignore-scripts --no-audit --no-fund
COPY ui ./
RUN npm run lint && npm test && npm run build

FROM python:3.13-slim@sha256:2d44738ebf4ce5f63b9d9ea871e9c7cfdc0426f7b0c97cac915fd88ded1d86bb
ARG APP_VERSION=0.7.2
ARG APP_REVISION=unknown
ENV PYTHONDONTWRITEBYTECODE=1 PYTHONUNBUFFERED=1 STORIESONHAND_VERSION=${APP_VERSION} STORIESONHAND_REVISION=${APP_REVISION}
WORKDIR /app
RUN apt-get update && apt-get install -y --no-install-recommends ffmpeg tesseract-ocr tesseract-ocr-eng && rm -rf /var/lib/apt/lists/*
# Docker copies this ownership and mode into new named volumes. Existing mounts
# replace these paths, so their ownership and contents are not changed.
RUN install -d -m 0700 -o 1000 -g 1000 /data /testing \
    && install -m 0400 -o 1000 -g 1000 /dev/null /data/.volume-ready \
    && install -m 0400 -o 1000 -g 1000 /dev/null /testing/.volume-ready
COPY requirements.txt requirements-server.txt ./
RUN pip install --no-cache-dir -r requirements-server.txt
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
