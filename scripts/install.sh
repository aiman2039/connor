#!/bin/sh
# Install a prebuilt `connor` binary from GitHub Releases.
#
#   curl -fsSL https://raw.githubusercontent.com/aiman2039/connor/master/scripts/install.sh | sh
#   curl -fsSL .../install.sh | sh -s -- v0.1.0-alpha.1    # a given release
#
# Environment:
#   CONNOR_VERSION           release tag (default: the newest release, pre-releases included)
#   CONNOR_INSTALL_DIR       where to put `connor` (default: ~/.local/bin)
#   CONNOR_RELEASE_BASE_URL  download base; archives are fetched from
#                            <base>/<tag>/connor-<version>-<target>.tar.gz (for tests and mirrors;
#                            default https://github.com/aiman2039/connor/releases/download)
#
# No sudo. Needs: curl or wget, tar, and sha256sum or shasum.

set -eu

REPO="aiman2039/connor"
BASE_URL="${CONNOR_RELEASE_BASE_URL:-https://github.com/$REPO/releases/download}"
INSTALL_DIR="${CONNOR_INSTALL_DIR:-$HOME/.local/bin}"
TAG="${1:-${CONNOR_VERSION:-}}"

say() { printf '%s\n' "$*"; }
err() { printf 'connor install: %s\n' "$*" >&2; exit 1; }
need() { command -v "$1" >/dev/null 2>&1; }

# fetch URL [OUTPUT]: to stdout without OUTPUT.
fetch() {
  if need curl; then
    if [ $# -ge 2 ]; then curl -fsSL "$1" -o "$2"; else curl -fsSL "$1"; fi
  elif need wget; then
    if [ $# -ge 2 ]; then wget -q "$1" -O "$2"; else wget -q "$1" -O -; fi
  else
    err "curl or wget is required"
  fi
}

sha256() {
  if need sha256sum; then sha256sum "$1" | cut -d' ' -f1
  elif need shasum; then shasum -a 256 "$1" | cut -d' ' -f1
  else err "sha256sum or shasum is required to verify the download"
  fi
}

need tar || err "tar is required"

os=$(uname -s)
arch=$(uname -m)
case "$os/$arch" in
  Darwin/arm64 | Darwin/aarch64) target="aarch64-apple-darwin" ;;
  Darwin/x86_64) target="x86_64-apple-darwin" ;;
  Linux/x86_64 | Linux/amd64) target="x86_64-unknown-linux-gnu" ;;
  Linux/aarch64 | Linux/arm64) target="aarch64-unknown-linux-gnu" ;;
  *) err "no prebuilt binary for $os/$arch; build from source: https://github.com/$REPO#install" ;;
esac

if [ -z "$TAG" ]; then
  # Newest release (the alpha builds are pre-releases, which /releases/latest skips).
  TAG=$(fetch "https://api.github.com/repos/$REPO/releases?per_page=1" \
    | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -n 1) \
    || err "could not look up the latest release (set CONNOR_VERSION=vX.Y.Z)"
  [ -n "$TAG" ] || err "no releases found for $REPO (set CONNOR_VERSION=vX.Y.Z)"
fi
case "$TAG" in v*) ;; *) TAG="v$TAG" ;; esac
version="${TAG#v}"

name="connor-$version-$target"
url="$BASE_URL/$TAG/$name.tar.gz"

tmp=$(mktemp -d 2>/dev/null || mktemp -d -t connor)
trap 'rm -rf "$tmp"' EXIT INT TERM

say "==> connor $version ($target)"
say "    $url"
fetch "$url" "$tmp/$name.tar.gz" || err "download failed: $url"
fetch "$url.sha256" "$tmp/$name.tar.gz.sha256" || err "download failed: $url.sha256"

expected=$(cut -d' ' -f1 < "$tmp/$name.tar.gz.sha256")
actual=$(sha256 "$tmp/$name.tar.gz")
[ -n "$expected" ] && [ "$expected" = "$actual" ] \
  || err "checksum mismatch for $name.tar.gz (expected $expected, got $actual)"
say "    sha256 ok"

tar -xzf "$tmp/$name.tar.gz" -C "$tmp" || err "could not unpack $name.tar.gz"
[ -f "$tmp/$name/connor" ] || err "archive has no $name/connor"

mkdir -p "$INSTALL_DIR" || err "cannot create $INSTALL_DIR (set CONNOR_INSTALL_DIR)"
[ -w "$INSTALL_DIR" ] || err "$INSTALL_DIR is not writable (set CONNOR_INSTALL_DIR)"
# Copy then rename so a running `connor` is never left half-written.
cp "$tmp/$name/connor" "$INSTALL_DIR/.connor.new"
chmod 755 "$INSTALL_DIR/.connor.new"
mv -f "$INSTALL_DIR/.connor.new" "$INSTALL_DIR/connor"
say "==> installed $INSTALL_DIR/connor"

case ":$PATH:" in
  *":$INSTALL_DIR:"*) ;;
  *) say ""
     say "$INSTALL_DIR is not on your PATH. Add it, e.g. in ~/.profile or ~/.zshrc:"
     say "  export PATH=\"$INSTALL_DIR:\$PATH\"" ;;
esac

cat <<MSG

Next, in any git repo:
  connor init     # component metadata, specs and AGENTS.md
  connor check    # check the repo against its component rules
  connor serve    # web UI; open the printed URL (it carries the session token)
  connor chat     # scoped agent in the terminal
connor check needs rust-analyzer for Rust code: rustup component add rust-analyzer
Set ANTHROPIC_API_KEY (or another provider, see the README) for the agent.
MSG
