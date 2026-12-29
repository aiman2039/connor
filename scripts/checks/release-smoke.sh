#!/bin/sh
# Smoke test of a release archive (#812): installs it with scripts/install.sh into an
# empty HOME, then checks that connor indexes Rust, TypeScript and Python code with the
# indexers bundled in the archive and downloads nothing.
#
# Usage: scripts/checks/release-smoke.sh <base-dir> <version>
#   <base-dir>/v<version>/connor-<version>-<target>.tar.gz (+ .sha256), as on a release.
# Needs: cargo and rustc (the Rust fixture's toolchain), git, tar, sha256sum or shasum.

set -eu

[ $# -eq 2 ] || { echo "usage: $0 <base-dir> <version>" >&2; exit 2; }
base=$(cd "$1" && pwd)
version=$2
root=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
fail() { echo "FAIL $*" >&2; exit 1; }
pass() { echo "PASS $*"; }

home="$work/home"
mkdir -p "$home"
# Only the system tools, the Rust toolchain (for the fixture) and the installed connor:
# no rust-analyzer, Node, Bun, Python indexer or scip-go from the runner.
toolbin="$work/toolbin"
mkdir -p "$toolbin"
for tool in cargo rustc git; do
  path=$(command -v "$tool") || fail "$tool is required"
  ln -s "$path" "$toolbin/$tool"
done
run() {
  env -i HOME="$home" PATH="$home/.local/bin:$toolbin:/usr/bin:/bin" \
    RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" \
    CONNOR_TRUST_REPO=1 TERM=dumb "$@"
}

run env CONNOR_RELEASE_BASE_URL="file://$base" sh "$root/scripts/install.sh" "v$version" > "$work/install.log" 2>&1 \
  || { cat "$work/install.log"; fail "install.sh"; }
grep -q "indexers:" "$work/install.log" || { cat "$work/install.log"; fail "archive has no tools/"; }
dest="$home/.local/share/connor/$version"
for file in THIRD_PARTY_NOTICES.md LICENSES/bun/LICENSE.md LICENSES/rust-analyzer/LICENSE-MIT LICENSES/openai-codex/LICENSE; do
  [ -f "$dest/$file" ] || fail "the archive has no $file"
done
pass "install.sh: unpacked with its indexers and their licenses"

run connor tools list > "$work/list" || fail "connor tools list"
cat "$work/list"
for tool in rust-analyzer scip-typescript scip-python; do
  grep "$tool" "$work/list" | grep -q "(bundled)" || fail "$tool is not bundled"
done
pass "tools list: rust-analyzer, scip-typescript, scip-python bundled"

adapter=$(grep "codex-acp" "$work/list" | grep "(bundled)" | awk '{print $4}')
[ -n "$adapter" ] || fail "codex-acp is not bundled"
run "$adapter" --version | grep -q "codex-acp" || fail "the bundled codex-acp does not run"
pass "codex-acp: bundled, runs with the bundled Bun"

repo="$work/repo"
mkdir -p "$repo/src" "$repo/web/src" "$repo/web/node_modules" "$repo/svc"
# The pinned toolchain has rust-src, which Rust indexing needs; the default one may not.
cp "$root/rust-toolchain.toml" "$repo/"
printf '[package]\nname = "smoke"\nversion = "0.1.0"\nedition = "2021"\n' > "$repo/Cargo.toml"
printf 'pub fn add(a: u8, b: u8) -> u8 {\n    a + b\n}\n' > "$repo/src/lib.rs"
printf '{"compilerOptions":{"strict":true},"include":["src"]}\n' > "$repo/web/tsconfig.json"
printf '{"name":"web","private":true}\n' > "$repo/web/package.json"
printf 'export function add(a: number, b: number) {\n  return a + b;\n}\n' > "$repo/web/src/a.ts"
printf '[project]\nname = "svc"\nversion = "0.1.0"\n' > "$repo/svc/pyproject.toml"
printf 'def add(a, b):\n    return a + b\n' > "$repo/svc/calc.py"
(cd "$repo" && git init -q && git add -A \
  && git -c user.email=smoke@example.invalid -c user.name=smoke commit -qm fixture)

(cd "$repo" && run connor init) > "$work/init.log" 2>&1 || { cat "$work/init.log"; fail "connor init"; }
! grep -q "not found" "$work/init.log" || { cat "$work/init.log"; fail "init reports a missing indexer"; }
(cd "$repo" && run connor check) > "$work/check.log" 2>&1 || { cat "$work/check.log"; fail "connor check"; }
grep -q "^ok:" "$work/check.log" || { cat "$work/check.log"; fail "connor check is not ok"; }
pass "check: Rust, TypeScript and Python indexed ($(grep '^ok:' "$work/check.log"))"

(cd "$repo" && run connor doctor) > "$work/doctor.log" 2>&1 || true
for lang in "indexer rust" "indexer typescript" "indexer python"; do
  grep "$lang" "$work/doctor.log" | grep -q "(bundled with connor)" \
    || { cat "$work/doctor.log"; fail "$lang is not the bundled one"; }
done
pass "doctor: the indexers are the bundled ones"

[ ! -e "$home/.connor/tools" ] || fail "something was downloaded into ~/.connor/tools"
pass "nothing downloaded"
