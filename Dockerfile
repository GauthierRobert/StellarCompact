# syntax=docker/dockerfile:1.7
# Stellar Compact — single image: Rust server + built Angular client.
#
#   docker build -t stellar-compact .
#   docker run -p 8080:8080 -e STELLAR_AUTH__JWT_SECRET=... -e STELLAR_DATABASE__URL=postgres://... stellar-compact

# ---- frontend -------------------------------------------------------------
FROM node:22-bookworm-slim AS web
WORKDIR /src/frontend
COPY frontend/package.json frontend/package-lock.json ./
RUN --mount=type=cache,target=/root/.npm npm ci
COPY frontend/ ./
RUN npm run build

# ---- backend --------------------------------------------------------------
FROM rust:1.97-bookworm AS server
WORKDIR /src/backend
COPY backend/ ./
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/backend/target \
    cargo build --release --locked -p stellar-server \
 && cp target/release/stellar-server /usr/local/bin/stellar-server

# ---- runtime --------------------------------------------------------------
FROM gcr.io/distroless/cc-debian12:nonroot
WORKDIR /app
COPY --from=server /usr/local/bin/stellar-server /app/stellar-server
COPY --from=web /src/frontend/dist/stellar-compact-app/browser /app/web
ENV STELLAR_SERVER__BIND=0.0.0.0:8080 \
    STELLAR_SERVER__STATIC_DIR=/app/web \
    STELLAR_LOG__FORMAT=json
EXPOSE 8080
USER nonroot:nonroot
ENTRYPOINT ["/app/stellar-server"]
