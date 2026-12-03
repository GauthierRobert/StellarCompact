#!/usr/bin/env bash
# Stellar Compact — one-command local boot (dev mode).
#
# Requires: Rust (see backend/rust-toolchain.toml), Node 22 + npm.
# Optional: Docker with the compose plugin — when available PostgreSQL is started and
#           matches persist across restarts; otherwise the server uses its in-memory store.
#
# URLs:  UI -> http://localhost:4200   API -> http://localhost:8080
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

export STELLAR_AUTH__DEV_LOGIN="${STELLAR_AUTH__DEV_LOGIN:-true}"
export STELLAR_DEMO__AUTOSTART="${STELLAR_DEMO__AUTOSTART:-true}"
export STELLAR_LOG__FORMAT="${STELLAR_LOG__FORMAT:-pretty}"

if [ -z "${STELLAR_DATABASE__URL:-}" ] && command -v docker >/dev/null 2>&1 \
   && docker compose version >/dev/null 2>&1 && docker info >/dev/null 2>&1; then
  echo "==> Starting PostgreSQL (docker compose, host port 5433) ..."
  ( cd "$REPO_ROOT" && docker compose up -d --wait db )
  export STELLAR_DATABASE__URL="postgres://stellar:stellar@localhost:5433/stellar"
elif [ -z "${STELLAR_DATABASE__URL:-}" ]; then
  echo "==> No database configured and Docker unavailable: using the in-memory store."
fi

cleanup() { kill "${SERVER_PID:-}" "${UI_PID:-}" 2>/dev/null || true; }
trap cleanup EXIT INT TERM

echo "==> Starting the server on :8080 ..."
( cd "$REPO_ROOT/backend" && cargo run --release -p stellar-server ) &
SERVER_PID=$!

echo "==> Starting the Angular dev server on :4200 ..."
( cd "$REPO_ROOT/frontend" && { [ -d node_modules ] || npm ci; } && npm start ) &
UI_PID=$!

wait -n "$SERVER_PID" "$UI_PID"
