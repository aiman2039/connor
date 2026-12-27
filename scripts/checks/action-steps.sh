#!/bin/bash
# Tests the composite GitHub Action (`action.yml`) without GitHub: runs each of its `run`
# steps with a fake `gh` that serves a local release and a fake `connor`, and checks what
# they do (target, SHA-256 check, PATH, arguments, SARIF file, exit codes).
# Run from the repo root: bash scripts/checks/action-steps.sh [action.yml]
# Needs: bash, ruby (YAML), tar, zip, unzip, sha256sum or shasum; shellcheck when installed.
# Each check is `test && ok || bad`; `ok` cannot fail.
# shellcheck disable=SC2015,SC2181
set -uo pipefail
action=${1:-action.yml}
sha() { if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi; }
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
fail=0
ok() { echo "PASS $*"; }
bad() { echo "FAIL $*"; fail=1; }

# The run scripts, by step id/name.
ruby -ryaml -e '
  doc = YAML.load_file(ARGV[0])
  abort "not composite" unless doc["runs"]["using"] == "composite"
  doc["runs"]["steps"].each_with_index do |step, i|
    abort "run step #{i} has no shell" if step["run"] && !step["shell"]
    File.write(File.join(ARGV[1], "step-#{step["id"] || i}.sh"), step["run"]) if step["run"]
  end
  puts "inputs: " + doc["inputs"].keys.join(", ")
  puts "steps: " + doc["runs"]["steps"].map { |s| s["uses"] || "run" }.join(", ")
' "$action" "$work" || exit 1
for f in "$work"/step-*.sh; do
  bash -n "$f" && ok "bash -n $(basename "$f")" || bad "bash -n $(basename "$f")"
  if command -v shellcheck >/dev/null; then
    shellcheck -s bash "$f" && ok "shellcheck $(basename "$f")" || bad "shellcheck $(basename "$f")"
  fi
done

case "$(uname -s)/$(uname -m)" in
  Darwin/arm64) ros=macOS; rarch=ARM64; target=aarch64-apple-darwin ;;
  Darwin/x86_64) ros=macOS; rarch=X64; target=x86_64-apple-darwin ;;
  Linux/x86_64) ros=Linux; rarch=X64; target=x86_64-unknown-linux-gnu ;;
  Linux/aarch64) ros=Linux; rarch=ARM64; target=aarch64-unknown-linux-gnu ;;
  *) echo "FAIL no release target for this machine"; exit 1 ;;
esac

# A local "release" v9.9.9 with a fake connor, and a fake gh that serves it.
name="connor-9.9.9-$target"
mkdir -p "$work/rel/$name" "$work/fake"
cat > "$work/rel/$name/connor" <<'EOF'
#!/bin/sh
[ "$1" = --version ] && { echo "connor 9.9.9"; exit 0; }
echo "fake connor $*" >> "$FAKE_LOG"
case " $* " in *" --format sarif "*) echo '{"version":"2.1.0","runs":[]}' ;; *) echo "fake findings" ;; esac
exit "${FAKE_CODE:-0}"
EOF
chmod +x "$work/rel/$name/connor"
tar -czf "$work/rel/$name.tar.gz" -C "$work/rel" "$name"
(cd "$work/rel" && sha "$name.tar.gz" > "$name.tar.gz.sha256")
good=$(cut -d' ' -f1 < "$work/rel/$name.tar.gz.sha256")
namewin="connor-9.9.9-x86_64-pc-windows-msvc"
mkdir -p "$work/rel/$namewin"
cat > "$work/rel/$namewin/connor.exe" <<'EOF'
#!/bin/sh
[ "$1" = --version ] && { echo "connor 9.9.9"; exit 0; }
echo "fake connor $*" >> "$FAKE_LOG"
exit 0
EOF
chmod +x "$work/rel/$namewin/connor.exe"
(cd "$work/rel" && zip -qr "$namewin.zip" "$namewin" && sha "$namewin.zip" > "$namewin.zip.sha256")
good_win=$(cut -d' ' -f1 < "$work/rel/$namewin.zip.sha256")
cat > "$work/fake/powershell" <<'EOF'
#!/bin/bash
args="$*"
lit=${args#*LiteralPath \'}; lit=${lit%%\'*}
dest=${args#*DestinationPath \'}; dest=${dest%%\'*}
mkdir -p "$dest"
unzip -q "$lit" -d "$dest"
EOF
chmod +x "$work/fake/powershell"
cat > "$work/fake/gh" <<EOF
#!/bin/bash
# gh release download <tag> --repo R --pattern A --pattern B --dir D
echo "gh \$*" >> "$work/gh.log"
[ "\$1 \$2 \$3" = "release download v9.9.9" ] || exit 1
dir=""; pats=()
while [ \$# -gt 0 ]; do
  case "\$1" in --dir) dir=\$2; shift ;; --pattern) pats+=("\$2"); shift ;; esac
  shift
done
for p in "\${pats[@]}"; do cp "$work/rel/\$p" "\$dir/" || exit 1; done
EOF
chmod +x "$work/fake/gh"

run_install() { # version sha256 -> exit code; output in $work/out
  rm -rf "$work/tmp"; mkdir -p "$work/tmp"; : > "$work/path"; : > "$work/output"
  PATH="$work/fake:$PATH" RUNNER_OS=$ros RUNNER_ARCH=$rarch RUNNER_TEMP="$work/tmp" \
    GITHUB_PATH="$work/path" GITHUB_OUTPUT="$work/output" GH_TOKEN=x \
    CONNOR_ACTION_VERSION=$1 CONNOR_ACTION_SHA256=$2 CONNOR_ACTION_REPO=o/r \
    bash "$work/step-install.sh" > "$work/out" 2>&1
}

run_install v9.9.9 ""
[ $? -eq 0 ] && [ -x "$work/tmp/connor-action/bin/connor" ] && grep -q "connor-action/bin" "$work/path" \
  && grep -q "sha256 ok: $good" "$work/out" \
  && ok "install: release .sha256 verified, binary on GITHUB_PATH" || { bad "install"; cat "$work/out"; }
run_install v9.9.9 "$(printf '%s' "$good" | tr 'a-f' 'A-F')"
[ $? -eq 0 ] && ok "install: pinned sha256 input accepted (upper case too)" || { bad "pinned sha"; cat "$work/out"; }
run_install v9.9.9 "0000000000000000000000000000000000000000000000000000000000000000"
[ $? -ne 0 ] && grep -q "SHA-256 mismatch" "$work/out" && [ ! -e "$work/tmp/connor-action/bin/connor" ] \
  && ok "install: wrong pinned sha256 refused, nothing installed" || { bad "wrong pinned sha"; cat "$work/out"; }
echo "tampered" >> "$work/rel/$name.tar.gz"
run_install v9.9.9 ""
[ $? -ne 0 ] && grep -q "SHA-256 mismatch" "$work/out" && [ ! -e "$work/tmp/connor-action/bin/connor" ] \
  && ok "install: archive that differs from its .sha256 refused" || { bad "tampered"; cat "$work/out"; }
run_install latest ""
[ $? -ne 0 ] && grep -q "must be a release tag" "$work/out" && ok "install: unpinned version refused" || { bad "unpinned"; cat "$work/out"; }
run_install v8.0.0 ""
[ $? -ne 0 ] && grep -q "cannot download" "$work/out" && ok "install: missing release fails with a clear error" || { bad "missing release"; cat "$work/out"; }
RUNNER_OS_SAVE=$ros; RUNNER_ARCH_SAVE=$rarch; ros=Windows; rarch=X64
run_install v9.9.9 ""
[ $? -eq 0 ] && [ -f "$work/tmp/connor-action/bin/connor" ] && [ -f "$work/tmp/connor-action/bin/connor.cmd" ] \
  && grep -q "sha256 ok: $good_win" "$work/out" \
  && ok "install: Windows archive .zip verified, wrappers on GITHUB_PATH" || { bad "windows"; cat "$work/out"; }
ros=$RUNNER_OS_SAVE; rarch=$RUNNER_ARCH_SAVE
RUNNER_OS_SAVE=$ros; ros=Linux; rarch=ARM
run_install v9.9.9 ""
[ $? -ne 0 ] && grep -q "no connor release binary for Linux/ARM" "$work/out" && ok "install: unsupported runner refused" || { bad "unsupported"; cat "$work/out"; }
ros=$RUNNER_OS_SAVE; rarch=$RUNNER_ARCH_SAVE

# The check and result steps with the fake connor on PATH.
run_check() { # code sarif args
  rm -rf "$work/tmp"; mkdir -p "$work/tmp/connor-action" "$work/repo"; : > "$work/output"; : > "$work/fake.log"
  (cd "$work/repo" && PATH="$work/rel/$name:$PATH" FAKE_LOG="$work/fake.log" FAKE_CODE=$1 RUNNER_TEMP="$work/tmp" \
    GITHUB_OUTPUT="$work/output" CONNOR_ACTION_SARIF=$2 CONNOR_ACTION_ARGS=$3 \
    bash "$work/step-check.sh" > "$work/out" 2>&1)
}
result() { CONNOR_ACTION_CODE=$1 bash "$work"/step-[0-9]*.sh > "$work/out2" 2>&1; }

run_check 0 false "--all -v"; c=$?
[ $c -eq 0 ] && grep -qx "exit-code=0" "$work/output" && grep -qx "fake connor check --trust --all -v" "$work/fake.log" \
  && ! grep -q sarif "$work/output" && ok "check: runs \`connor check --trust <args>\`, no SARIF by default" || { bad "check clean"; cat "$work/out" "$work/fake.log"; }
run_check 1 true ""; c=$?
[ $c -eq 0 ] && grep -qx "exit-code=1" "$work/output" && grep -q "^sarif-file=.*connor.sarif" "$work/output" \
  && grep -q '"version":"2.1.0"' "$work/tmp/connor-action/connor.sarif" \
  && ok "check: findings keep the step going so SARIF can upload; exit code saved" || { bad "check sarif"; cat "$work/out" "$work/output"; }
# The fetch step runs `connor tools install` in the repo; a failed fetch fails the job.
run_tools() { # code
  : > "$work/fake.log"
  (cd "$work/repo" && PATH="$work/rel/$name:$PATH" FAKE_LOG="$work/fake.log" FAKE_CODE=$1 \
    bash "$work/step-tools.sh" > "$work/out" 2>&1)
}
run_tools 0; c=$?
[ $c -eq 0 ] && grep -qx "fake connor tools install" "$work/fake.log" \
  && ok "tools: runs \`connor tools install\`" || { bad "tools"; cat "$work/out" "$work/fake.log"; }
run_tools 1; [ $? -ne 0 ] && ok "tools: a failed fetch fails the job" || bad "tools failure"
result 0; [ $? -eq 0 ] && ok "result: exit 0 passes" || bad "result 0"
result 1; [ $? -eq 1 ] && grep -q "::error" "$work/out2" && ok "result: findings fail the job (1)" || bad "result 1"
result 2; [ $? -eq 2 ] && ok "result: could-not-run fails the job (2)" || bad "result 2"
result ""; [ $? -eq 2 ] && ok "result: a missing exit code fails the job" || bad "result empty"
exit $fail
