#!/bin/sh
# Install a prebuilt `connor` from GitHub Releases. The archive carries connor's own
# pinned indexers (rust-analyzer, scip-typescript, scip-python, scip-go and the Bun that
# runs the JavaScript ones) in `tools/` beside the binary: nothing else to install.
#
#   curl -fsSL https://raw.githubusercontent.com/aiman2039/connor/master/scripts/install.sh | sh
#   curl -fsSL .../install.sh | sh -s -- v0.1.0-alpha.1    # a given release
#
# Environment:
#   CONNOR_VERSION           release tag (default: the newest release, pre-releases included)
#   CONNOR_INSTALL_DIR       where to put the `connor` link (default: ~/.local/bin)
#   CONNOR_HOME_DIR          where releases are unpacked, one folder per version
#                            (default: ~/.local/share/connor)
#   CONNOR_RELEASE_BASE_URL  download base; archives are fetched from
#                            <base>/<tag>/connor-<version>-<target>.tar.gz (for tests and mirrors;
#                            default https://github.com/aiman2039/connor/releases/download)
#
# No sudo. Needs: curl or wget, tar, and sha256sum or shasum.

set -eu

REPO="aiman2039/connor"
BASE_URL="${CONNOR_RELEASE_BASE_URL:-https://github.com/$REPO/releases/download}"
INSTALL_DIR="${CONNOR_INSTALL_DIR:-$HOME/.local/bin}"
SHARE_DIR="${CONNOR_HOME_DIR:-$HOME/.local/share/connor}"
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
mkdir -p "$SHARE_DIR" || err "cannot create $SHARE_DIR (set CONNOR_HOME_DIR)"
dest="$SHARE_DIR/$version"
# The whole folder (binary + tools/) moves into place at once; a running `connor` of the
# same version keeps its open files.
rm -rf "$SHARE_DIR/.$version.new"
mv "$tmp/$name" "$SHARE_DIR/.$version.new" || err "cannot write $SHARE_DIR"
chmod 755 "$SHARE_DIR/.$version.new/connor"
rm -rf "$dest"
mv "$SHARE_DIR/.$version.new" "$dest"
# The link is replaced by a rename, so `connor` on PATH is never missing.
ln -sf "$dest/connor" "$INSTALL_DIR/.connor.new"
mv -f "$INSTALL_DIR/.connor.new" "$INSTALL_DIR/connor"
# Older versions take ~250 MB each: keep only this one. Only folders this script made
# (a version name holding a `connor` binary) are removed, whatever CONNOR_HOME_DIR is.
for old in "$SHARE_DIR"/[0-9]*; do
  [ -d "$old" ] && [ -f "$old/connor" ] && [ "$old" != "$dest" ] && rm -rf "$old"
done
say "==> installed $dest"
say "    $INSTALL_DIR/connor -> $dest/connor"
if [ -d "$dest/tools" ]; then
  tools=""
  for t in "$dest/tools"/*; do tools="$tools ${t##*/}"; done
  say "    indexers:$tools"
fi

case ":$PATH:" in
  *":$INSTALL_DIR:"*) ;;
  *) say ""
     say "$INSTALL_DIR is not on your PATH. Add it, e.g. in ~/.profile or ~/.zshrc:"
     say "  export PATH=\"$INSTALL_DIR:\$PATH\"" ;;
esac

cat <<MSG

Next, in any git repo:
  connor init              # component metadata, specs and AGENTS.md
  connor check             # check the repo against its component rules
  connor tui               # full-screen agent UI (works in Terminator panes)
  connor context <folder>  # print the component scope context pack
connor check indexes Rust, TypeScript, Python and Go with the indexers in this release.
Set ANTHROPIC_API_KEY (or another provider, see the README) for the agent.
MSG
