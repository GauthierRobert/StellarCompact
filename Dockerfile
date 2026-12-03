# syntax=docker/dockerfile:1.7
# Stellar Compact — single image: Rust server + built Angular client (distroless, non-root).
#
#   docker build -t stellar-compact .
#   docker run --rm -p 8080:8080 \
#     -e STELLAR_AUTH__JWT_SECRET="$(openssl rand -base64 48)" \
#     -e STELLAR_DATABASE__URL=postgres://user:pass@db-host:5432/stellar \
#     stellar-compact
#
# The server needs no config file (config/default.toml only mirrors the built-in defaults);
# everything is set with STELLAR_* environment variables. SQL migrations are embedded in the
# binary and applied at boot.
#
# Building behind a TLS-intercepting proxy (optional — a no-op when the secret is absent):
#   docker build --network host --secret id=ca_bundle,src=/path/to/ca-bundle.crt \
#     --build-arg HTTPS_PROXY=http://proxy:port -t stellar-compact .
# The CA is only mounted for the npm/cargo steps; nothing proxy-related ends up in the image.

# Keep in sync with backend/rust-toolchain.toml and the Node version in .github/workflows/ci.yml.
ARG RUST_VERSION=1.97.0
ARG NODE_VERSION=22

# ---- frontend -------------------------------------------------------------
FROM node:${NODE_VERSION}-bookworm-slim AS web
WORKDIR /src/frontend
ENV CI=true NG_CLI_ANALYTICS=false
COPY frontend/package.json frontend/package-lock.json ./
RUN --mount=type=cache,target=/root/.npm \
    --mount=type=secret,id=ca_bundle,required=false \
    if [ -s /run/secrets/ca_bundle ]; then export NODE_EXTRA_CA_CERTS=/run/secrets/ca_bundle; fi \
 && npm ci --no-audit --no-fund
COPY frontend/ ./
RUN npm run build

# ---- backend --------------------------------------------------------------
FROM rust:${RUST_VERSION}-slim-bookworm AS server
ARG RUST_VERSION
# The image already ships exactly this toolchain: pin it so rustup does not try to download
# the rustfmt/clippy components that rust-toolchain.toml lists (not needed to build).
ENV RUSTUP_TOOLCHAIN=${RUST_VERSION} \
    CARGO_TERM_COLOR=never
WORKDIR /src/backend
COPY backend/ ./
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/backend/target \
    --mount=type=secret,id=ca_bundle,required=false \
    if [ -s /run/secrets/ca_bundle ]; then export CARGO_HTTP_CAINFO=/run/secrets/ca_bundle; fi \
 && cargo build --release --locked -p stellar-server --bin stellar-server \
 && cp target/release/stellar-server /usr/local/bin/stellar-server
# Tiny std-only probe for HEALTHCHECK (the runtime image has no shell or curl).
COPY scripts/docker-healthcheck.rs /src/healthcheck.rs
RUN rustc --edition 2024 -C opt-level=s -C panic=abort -C strip=symbols \
      -o /usr/local/bin/healthcheck /src/healthcheck.rs

# ---- runtime --------------------------------------------------------------
FROM gcr.io/distroless/cc-debian12:nonroot
WORKDIR /app
COPY --from=server /usr/local/bin/stellar-server /usr/local/bin/healthcheck /app/
COPY --from=web /src/frontend/dist/stellar-compact-app/browser /app/web
# 0.0.0.0 inside the container; publish the port on the host as appropriate. The server
# still refuses dev login on this bind unless STELLAR_AUTH__DEV_LOGIN_ALLOW_PUBLIC=true.
ENV STELLAR_SERVER__BIND=0.0.0.0:8080 \
    STELLAR_SERVER__STATIC_DIR=/app/web \
    STELLAR_LOG__FORMAT=json
EXPOSE 8080
USER nonroot:nonroot
STOPSIGNAL SIGTERM
HEALTHCHECK --interval=10s --timeout=5s --start-period=20s --retries=6 \
    CMD ["/app/healthcheck", "/readyz"]
ENTRYPOINT ["/app/stellar-server"]
