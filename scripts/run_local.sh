#!/usr/bin/env bash
# Connor local dev launcher: runs the CLI/TUI from source.
#
# Usage: scripts/run_local.sh [args...]     (default args: tui)
#   scripts/run_local.sh                    # cargo run -p connor-cli -- tui
#   scripts/run_local.sh check              # cargo run -p connor-cli -- check
#   scripts/run_local.sh context apps/cli   # print a component context pack
# Stop:  Ctrl-C

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# Model settings come from the environment or the gitignored .env; never commit keys here.
if [ -f "$ROOT/.env" ]; then
  set -a
  # shellcheck disable=SC1091
  . "$ROOT/.env"
  set +a
fi
export CONNOR_PROVIDER="${CONNOR_PROVIDER:-openrouter}"
# `.cargo/config.toml` makes `cargo run` ask for approvals (the tests need that); local
# development gets the released default.
export CONNOR_PERMISSIONS="${CONNOR_PERMISSIONS:-auto}"
export CONNOR_MODEL="${CONNOR_MODEL:-openai/gpt-5-nano}"
export OPENROUTER_API_KEY="${OPENROUTER_API_KEY:-${TEST_OPENROUTER_API_TOKEN:-}}"

cd "$ROOT"
if [ "$#" -eq 0 ]; then
  set -- tui
fi
exec cargo run -p connor-cli -- "$@"
