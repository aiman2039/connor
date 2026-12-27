#!/usr/bin/env bash
# The pinned indexers Connor fetches into ~/.connor/tools (#792): check the pins, or
# prepare a version bump. Run by hand from the repo root; not part of CI (it downloads
# about 300 MB).
#
# Usage:
#   scripts/tool-pins.sh verify
#       Download every pinned archive (url + sha256 in the Rust sources below) and check
#       its sha256. Exit 1 on any mismatch.
#   scripts/tool-pins.sh rust-analyzer <tag>      e.g. 2026-11-09
#   scripts/tool-pins.sh bun <version>            e.g. 1.4.5
#   scripts/tool-pins.sh scip-go <version>        e.g. 0.2.10
#       Download that release's archives and print the `ToolAsset` entries (sha256 from
#       the download; checked against the upstream checksum file where there is one).
#       Paste them over the old entries and update `version`.
#   scripts/tool-pins.sh lock <tool> <version>
#       <tool>: scip-typescript, scip-python, claude-agent-acp or codex-acp.
#       Write apps/backend/src/scip/bun_locks/<tool>.lock for that npm version with the
#       pinned Bun (fetched like Connor does). Then update the version in
#       apps/backend/src/scip/bun.rs (and SCIP_TYPESCRIPT_VERSION for scip-typescript).
#       The ACP adapters never get their optional packages (the vendor's own CLI).
#
# Prefer releases at least two weeks old.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SOURCES=(
  "$ROOT/apps/backend/src/scip/rust_analyzer.rs"
  "$ROOT/apps/backend/src/scip/bun.rs"
  "$ROOT/apps/backend/src/scip/langs.rs"
)
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

die() { echo "error: $*" >&2; exit 1; }
sha() { if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }
fetch() { curl -fsSL --retry 2 -o "$2" "$1" || die "cannot download $1"; }

# One "url sha256" line per pinned asset, in source order.
pins() {
  awk '
    /url: "/ { match($0, /"[^"]+"/); url = substr($0, RSTART + 1, RLENGTH - 2) }
    /sha256: "/ { match($0, /"[^"]+"/); print url, substr($0, RSTART + 1, RLENGTH - 2) }
  ' "${SOURCES[@]}"
}

verify() {
  local fail=0 n=0 url want got
  while read -r url want; do
    n=$((n + 1))
    fetch "$url" "$WORK/asset"
    got=$(sha "$WORK/asset")
    if [ "$got" = "$want" ]; then
      echo "ok    $url"
    else
      echo "FAIL  $url: sha256 $got, pinned $want"
      fail=1
    fi
  done < <(pins)
  [ "$n" -gt 0 ] || die "no pins found in ${SOURCES[*]}"
  echo "$n pinned archive(s) checked"
  return "$fail"
}

# Prints one ToolAsset entry. Args: target url sha256 kind bin
entry() {
  printf '        ToolAsset {\n            target: "%s",\n            url: "%s",\n            sha256: "%s",\n            kind: ArchiveKind::%s,\n            bin: "%s",\n        },\n' "$@"
}

# Downloads url, checks it against the upstream sha256 when one is given, prints the entry.
# Args: target url kind bin [upstream-sha256]
asset() {
  local target=$1 url=$2 kind=$3 bin=$4 upstream=${5:-} got
  fetch "$url" "$WORK/asset"
  got=$(sha "$WORK/asset")
  if [ -n "$upstream" ] && [ "$upstream" != "$got" ]; then
    die "$url: sha256 $got, upstream says $upstream"
  fi
  entry "$target" "$url" "$got" "$kind" "$bin"
}

rust_analyzer() {
  local tag=$1 base="https://github.com/rust-lang/rust-analyzer/releases/download/$1" t triple kind url bin
  echo "// rust-analyzer $tag (no upstream checksum file: sha256 of the download)"
  for t in macos-aarch64:aarch64-apple-darwin macos-x86_64:x86_64-apple-darwin \
    linux-x86_64:x86_64-unknown-linux-gnu linux-aarch64:aarch64-unknown-linux-gnu \
    windows-x86_64:x86_64-pc-windows-msvc; do
    triple=${t#*:}
    kind=Gz; url="$base/rust-analyzer-$triple.gz"; bin=rust-analyzer
    case "${t%%:*}" in
      windows-*) kind=Zip; url="$base/rust-analyzer-$triple.zip"; bin=rust-analyzer.exe ;;
    esac
    asset "${t%%:*}" "$url" "$kind" "$bin"
  done
}

bun() {
  local version=$1 base="https://github.com/oven-sh/bun/releases/download/bun-v$1" t name bin
  fetch "$base/SHASUMS256.txt" "$WORK/SHASUMS256.txt"
  echo "// bun $version (checked against SHASUMS256.txt)"
  for t in macos-aarch64:bun-darwin-aarch64 macos-x86_64:bun-darwin-x64-baseline \
    linux-x86_64:bun-linux-x64-baseline linux-aarch64:bun-linux-aarch64 \
    windows-x86_64:bun-windows-x64-baseline; do
    name=${t#*:}
    bin="$name/bun"
    case "${t%%:*}" in windows-*) bin="$name/bun.exe" ;; esac
    asset "${t%%:*}" "$base/$name.zip" Zip "$bin" \
      "$(awk -v f="$name.zip" '$2 == f { print $1 }' "$WORK/SHASUMS256.txt")"
  done
}

scip_go() {
  local version=$1 base="https://github.com/sourcegraph/scip-go/releases/download/v$1" t name
  echo "// scip-go $version (checked against the upstream .sha256 files; no Intel macOS build)"
  for t in macos-aarch64:darwin-arm64 linux-x86_64:linux-amd64 linux-aarch64:linux-arm64; do
    name="scip-go-${t#*:}.tar.gz"
    fetch "$base/$name.sha256" "$WORK/sum"
    asset "${t%%:*}" "$base/$name" TarGz scip-go "$(cut -c1-64 < "$WORK/sum")"
  done
}

# The pinned Bun for this machine, downloaded and checked like Connor does.
pinned_bun() {
  local os arch target line url want
  os=$(uname -s); arch=$(uname -m)
  case "$os/$arch" in
    Darwin/arm64) target=macos-aarch64 ;;
    Darwin/x86_64) target=macos-x86_64 ;;
    Linux/x86_64) target=linux-x86_64 ;;
    Linux/aarch64) target=linux-aarch64 ;;
    *) die "no pinned Bun for $os/$arch" ;;
  esac
  line=$(awk -v t="$target" '
    /target: "/ { match($0, /"[^"]+"/); cur = substr($0, RSTART + 1, RLENGTH - 2) }
    /url: "/ && cur == t { match($0, /"[^"]+"/); url = substr($0, RSTART + 1, RLENGTH - 2) }
    /sha256: "/ && cur == t { match($0, /"[^"]+"/); print url, substr($0, RSTART + 1, RLENGTH - 2); exit }
  ' "$ROOT/apps/backend/src/scip/bun.rs")
  read -r url want <<< "$line"
  [ -n "$url" ] || die "no Bun pin for $target in bun.rs"
  fetch "$url" "$WORK/bun.zip"
  [ "$(sha "$WORK/bun.zip")" = "$want" ] || die "$url does not match its pinned sha256"
  (cd "$WORK" && unzip -q bun.zip)
  find "$WORK" -type f -name bun -perm -u+x | head -1
}

lock() {
  local tool=$1 version=$2 bun_bin dir out package omit=()
  case "$tool" in
    scip-typescript | scip-python) package="@sourcegraph/$tool" ;;
    claude-agent-acp | codex-acp) package="@agentclientprotocol/$tool"; omit=(--omit optional) ;;
    *) die "lock: use scip-typescript, scip-python, claude-agent-acp or codex-acp" ;;
  esac
  bun_bin=$(pinned_bun)
  dir="$WORK/lock"
  mkdir -p "$dir"
  printf '{\n  "private": true,\n  "dependencies": {\n    "%s": "%s"\n  }\n}\n' \
    "$package" "$version" > "$dir/package.json"
  (cd "$dir" && "$bun_bin" install --ignore-scripts --no-progress --no-summary ${omit[@]+"${omit[@]}"}) \
    || die "bun install $package@$version failed"
  out="$ROOT/apps/backend/src/scip/bun_locks/$tool.lock"
  cp "$dir/bun.lock" "$out"
  echo "wrote $out ($(grep -c '"sha512-' "$out") packages)"
}

case "${1:-}" in
  verify) verify ;;
  rust-analyzer) [ $# -eq 2 ] || die "usage: $0 rust-analyzer <tag>"; rust_analyzer "$2" ;;
  bun) [ $# -eq 2 ] || die "usage: $0 bun <version>"; bun "$2" ;;
  scip-go) [ $# -eq 2 ] || die "usage: $0 scip-go <version>"; scip_go "$2" ;;
  lock) [ $# -eq 3 ] || die "usage: $0 lock <tool> <version>"; lock "$2" "$3" ;;
  *) sed -n '2,25p' "$0" | sed 's/^# \{0,1\}//'; exit 2 ;;
esac
