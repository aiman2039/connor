#!/usr/bin/env bash
# Connor local dev launcher.
#
# Backend: cargo-watch restarts the Axum server when Rust files change.
# Frontend: Vite dev server with HMR, proxying /api to the backend.
#
# Usage: scripts/run_local.sh
# Stop:  Ctrl-C

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BACKEND_PORT=3001
FRONTEND_PORT="${FRONTEND_PORT:-5173}"
# Model settings come from the environment or the gitignored .env; never commit keys here.
if [ -f "$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/.env" ]; then
  set -a
  # shellcheck disable=SC1091
  . "$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/.env"
  set +a
fi
export CONNOR_PROVIDER="${CONNOR_PROVIDER:-openrouter}"
# `.cargo/config.toml` makes `cargo run` ask for approvals (the tests need that); the dev
# app gets the released default.
export CONNOR_PERMISSIONS="${CONNOR_PERMISSIONS:-auto}"
export CONNOR_MODEL="${CONNOR_MODEL:-openai/gpt-5-nano}"
export OPENROUTER_API_KEY="${OPENROUTER_API_KEY:-${TEST_OPENROUTER_API_TOKEN:-}}"
# One session token for this run: the backend requires it on /api, the Vite proxy sends it.
CONNOR_TOKEN="${CONNOR_TOKEN:-$(head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n')}"
export CONNOR_TOKEN

cd "$ROOT"

if ! command -v cargo-watch >/dev/null 2>&1; then
  echo "cargo-watch is required. Install it with: cargo install cargo-watch" >&2
  exit 1
fi

port_in_use() {
  lsof -nP -iTCP:"$1" -sTCP:LISTEN >/dev/null 2>&1
}

if port_in_use "$BACKEND_PORT"; then
  echo "Port $BACKEND_PORT is already in use. Stop that process first." >&2
  exit 1
fi

if port_in_use "$FRONTEND_PORT"; then
  echo "Port $FRONTEND_PORT is already in use. Stop that process first, or set FRONTEND_PORT." >&2
  exit 1
fi

echo "Backend  http://127.0.0.1:$BACKEND_PORT   (cargo-watch)"
echo "Frontend http://127.0.0.1:$FRONTEND_PORT   (Vite HMR)"
echo

cargo watch \
  -w Cargo.toml \
  -w apps/backend \
  -x "run -p connor-backend" &
WATCH_PID=$!

cleanup() {
  kill "$WATCH_PID" 2>/dev/null || true
  wait "$WATCH_PID" 2>/dev/null || true
}
trap cleanup EXIT
trap 'exit 130' INT TERM

for _ in $(seq 1 120); do
  if curl -fsS -H "x-connor-token: $CONNOR_TOKEN" "http://127.0.0.1:$BACKEND_PORT/api/health" >/dev/null 2>&1; then
    break
  fi
  if ! kill -0 "$WATCH_PID" 2>/dev/null; then
    echo "Backend watcher stopped before the health check passed." >&2
    exit 1
  fi
  sleep 1
done

if ! curl -fsS -H "x-connor-token: $CONNOR_TOKEN" "http://127.0.0.1:$BACKEND_PORT/api/health" >/dev/null 2>&1; then
  echo "Backend did not become ready within 120 seconds." >&2
  exit 1
fi

cd apps/frontend
npm run dev -- --port "$FRONTEND_PORT"
