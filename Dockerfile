# syntax=docker/dockerfile:1
# Self-contained Stories on Hand (Rust) image: builds the server and bundles
# the web assets. Used by the root compose.yaml so `docker compose up -d --build`
# is all a fresh install needs.

FROM rust:1-slim-trixie AS build
RUN apt-get update \
    && apt-get install -y --no-install-recommends build-essential ca-certificates \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY assets ./assets
COPY docs/openapi.json ./docs/openapi.json
RUN cargo build --release --locked -p soh-server

FROM debian:trixie-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates ffmpeg \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 1000 soh \
    && useradd --uid 1000 --gid 1000 --home-dir /app --shell /usr/sbin/nologin soh \
    && mkdir -p /app /config /data /testing /library /downloads /existing \
    && chown 1000:1000 /config /data /testing /library /downloads /existing

WORKDIR /app
COPY --from=build /src/target/release/soh-server /app/soh-server
COPY assets /app/assets
RUN chmod 0755 /app/soh-server && chmod -R a+rX /app/assets

ENV SOH_ASSETS_DIR=/app/assets \
    SOH_BIND=0.0.0.0:8080 \
    STORIESONHAND_CONFIG=/config/settings.json

USER 1000:1000
EXPOSE 8080

HEALTHCHECK --interval=30s --timeout=5s --start-period=15s --retries=3 \
    CMD ["/app/soh-server", "--healthcheck"]

ENTRYPOINT ["/app/soh-server"]
