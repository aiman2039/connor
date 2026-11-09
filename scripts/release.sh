#!/usr/bin/env bash
# Build the single `connor` binary: the web UI first (it is embedded), then Rust.
#
# Usage: scripts/release.sh [--install]
#   --install  also copy the binary to $CONNOR_INSTALL_DIR (default: ~/.local/bin, as in
#              scripts/install.sh)
# Output: target/release/connor

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

for tool in npm cargo; do
  command -v "$tool" >/dev/null 2>&1 || { echo "$tool is required" >&2; exit 1; }
done

echo "==> web UI (apps/frontend)"
(cd apps/frontend && npm ci --silent && npm run -s build)
[ -f apps/frontend/dist/index.html ] || { echo "frontend build produced no index.html" >&2; exit 1; }

echo "==> connor (release)"
cargo build --release -p connor-cli

BIN="$ROOT/target/release/connor"
echo "==> built $BIN ($(du -h "$BIN" | cut -f1))"

if [ "${1:-}" = "--install" ]; then
  INSTALL_DIR="${CONNOR_INSTALL_DIR:-$HOME/.local/bin}"
  mkdir -p "$INSTALL_DIR"
  cp "$BIN" "$INSTALL_DIR/connor"
  echo "==> installed $INSTALL_DIR/connor"
  FOUND="$(command -v connor || true)"
  if [ "$FOUND" != "$INSTALL_DIR/connor" ]; then
    echo "warning: \`connor\` on PATH is ${FOUND:-missing}, not $INSTALL_DIR/connor" >&2
  fi
fi

cat <<'MSG'

Next, in any git repo:
  connor init     # create component metadata, specs and AGENTS.md
  connor check    # check the repo against its component rules
  connor serve    # open the printed URL (it carries the session token)
  connor chat     # scoped agent in the terminal
connor check needs rust-analyzer (`rustup component add rust-analyzer`) for Rust code
and, for TypeScript, scip-typescript in apps/frontend/node_modules (other layouts: #214).
MSG
