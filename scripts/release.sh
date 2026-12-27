#!/usr/bin/env bash
# Build the single `connor` binary (Rust only; no web UI, no Node/npm).
#
# Usage: scripts/release.sh [--install]
#   --install  also copy the binary to $CONNOR_INSTALL_DIR (default: ~/.local/bin, as in
#              scripts/install.sh)
# Output: target/release/connor

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

command -v cargo >/dev/null 2>&1 || { echo "cargo is required" >&2; exit 1; }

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

HOST="$(rustc -vV 2>/dev/null | sed -n 's/^host: //p' || true)"

cat <<MSG

Next, in any git repo:
  connor init              # create component metadata, specs and AGENTS.md
  connor check             # check the repo against its component rules
  connor tui               # full-screen agent UI (works in Terminator panes)
  connor context <folder>  # print the component scope context pack

This build has no bundled indexers. To make it standalone like a release archive:
  target/release/connor tools bundle --target "${HOST:-<target-triple>}" --out target/release/tools
Otherwise \`connor check\` looks on PATH and in ~/.connor/tools, and can fetch the pinned
indexers with \`connor tools install\`.
MSG
