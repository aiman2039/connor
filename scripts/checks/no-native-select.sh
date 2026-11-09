#!/bin/sh
# Fails when the web UI uses a native <select>. Use the themed Select (apps/frontend/src/ui/Select.tsx).
# Run from the repo root: sh scripts/checks/no-native-select.sh
set -u
dir="${1:-apps/frontend/src}"
hits=$(grep -rn --include='*.tsx' '<select' "$dir")
if [ -n "$hits" ]; then
  echo "$hits"
  echo "error: native <select> found; use the themed Select from apps/frontend/src/ui/Select.tsx" >&2
  exit 1
fi
echo "ok: no native <select> in $dir"
