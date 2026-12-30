#!/usr/bin/env bash
# Release Connor in one command: bump the version, commit, tag and push.
# The pushed tag `v<version>` runs .github/workflows/release.yml, which builds and
# packages every target, creates the GitHub Release and publishes both crates to
# crates.io (published binaries: `--version`, tags v0.1.1 and up).
#
# Usage: scripts/release-all.sh [--bump patch|minor|major] [--yes] [--dry-run]
#        scripts/release-all.sh 0.2.0
#   --bump     increase the current version (default: patch)
#   --yes      do not ask before the push
#   --dry-run  print the new version and the steps, change nothing
#
# Needs a clean checkout of master. Nothing is published by this script itself.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

die() { echo "error: $*" >&2; exit 1; }

bump="patch"
next=""
yes=0
dry=0

while [ $# -gt 0 ]; do
  case "$1" in
    --bump)
      [ $# -ge 2 ] || die "--bump needs patch, minor or major"
      bump="$2"; shift 2 ;;
    --bump=*) bump="${1#*=}"; shift ;;
    --yes|-y) yes=1; shift ;;
    --dry-run|-n) dry=1; shift ;;
    -h|--help) sed -n '2,/^$/s/^# \{0,1\}//p' "$0"; exit 0 ;;
    -*) die "unknown flag $1" ;;
    *) [ -z "$next" ] || die "more than one version given"; next="$1"; shift ;;
  esac
done

command -v cargo >/dev/null 2>&1 || die "cargo is required"
command -v git >/dev/null 2>&1 || die "git is required"

[ "$(git rev-parse --show-toplevel 2>/dev/null || true)" = "$ROOT" ] || die "$ROOT is not a git checkout"

current="$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)"
[ -n "$current" ] || die "no version in [workspace.package] of Cargo.toml"

if [ -z "$next" ]; then
  case "$bump" in
    patch|minor|major) ;;
    *) die "--bump takes patch, minor or major, not $bump" ;;
  esac
  IFS=. read -r major minor patch <<<"$current"
  [[ "$major$minor$patch" =~ ^[0-9]+$ ]] || die "current version $current is not X.Y.Z"
  case "$bump" in
    major) major=$((major + 1)); minor=0; patch=0 ;;
    minor) minor=$((minor + 1)); patch=0 ;;
    patch) patch=$((patch + 1)) ;;
  esac
  next="$major.$minor.$patch"
fi

[[ "$next" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || die "version $next is not X.Y.Z or X.Y.Z-suffix"
[ "$next" != "$current" ] || die "$next is already the workspace version"

tag="v$next"
branch="$(git symbolic-ref --short -q HEAD || true)"
[ "$branch" = "master" ] || die "release from master, not ${branch:-a detached HEAD}"
[ -z "$(git status --porcelain)" ] || die "the checkout has uncommitted changes"

git rev-parse -q --verify "refs/tags/$tag" >/dev/null && die "tag $tag already exists"
git fetch --quiet --tags origin || die "cannot reach origin"
git ls-remote --exit-code --tags origin "$tag" >/dev/null 2>&1 && die "tag $tag is already on origin"
if git rev-parse -q --verify "@{u}" >/dev/null; then
  behind="$(git rev-list --count HEAD..@{u})"
  [ "$behind" = 0 ] || die "master is $behind commit(s) behind its upstream; pull first"
fi

cat <<MSG
version   $current -> $next
tag       $tag
branch    $branch
steps     1. set the version in Cargo.toml and update Cargo.lock
          2. commit "Release $tag"
          3. push master and $tag to origin
          then release.yml: builds every target, bundles the indexers, smoke-tests,
          creates the GitHub Release and publishes connor-backend + connor-cli.
MSG

if [ "$dry" = 1 ]; then
  echo "dry run: nothing changed"
  exit 0
fi

if [ "$yes" != 1 ]; then
  read -r -p "continue? [y/N] " answer
  case "$answer" in
    y|Y|yes) ;;
    *) echo "stopped"; exit 1 ;;
  esac
fi

tmp="$(mktemp)"
trap 'rm -f "$tmp"' EXIT

awk -v v="$next" '
  /^\[/ { in_pkg = ($0 == "[workspace.package]") }
  in_pkg && /^version = "/ { print "version = \"" v "\""; next }
  /^connor-backend = \{/ { sub(/version = "=[^"]*"/, "version = \"=" v "\""); print; next }
  { print }
' Cargo.toml >"$tmp"
cat "$tmp" >Cargo.toml

grep -q "^version = \"$next\"" Cargo.toml || die "Cargo.toml: [workspace.package] version was not set"
grep -q "^connor-backend = { path = \"apps/backend\", version = \"=$next\" }" Cargo.toml \
  || die "Cargo.toml: connor-backend version was not set"

# Resolve again so Cargo.lock carries the new versions too (no build).
cargo metadata --format-version 1 --quiet >/dev/null || die "cargo metadata failed"
git diff --stat

git add Cargo.toml Cargo.lock
git commit -q -m "Release $tag"
git tag -a "$tag" -m "Connor $next"

echo "==> pushing master and $tag"
git push --atomic origin "HEAD:refs/heads/$branch" "refs/tags/$tag"

echo
echo "Pushed $tag. The Release workflow now builds and publishes."
echo "  watch: $(git remote get-url origin | sed -e 's#^git@github.com:#https://github.com/#' -e 's#\.git$##')/actions"
echo "  or:    gh run watch"
