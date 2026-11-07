#!/usr/bin/env sh
# Opt-in turn_end hook (not enabled by default): run `connor check`; findings send
# the agent back to fix them. Enable with this entry in a .connor.jsonc `hooks` list:
#   { "event": "turn_end", "command": ["sh", "scripts/hooks/connor-check.sh"], "timeoutSecs": 300 }
# Exit 0 = clean (silent). Exit 2 = block with the report on stderr.
# Exit 1 = the check could not run (Connor reports it and does not block).
cat >/dev/null # the event JSON is not needed
if command -v connor >/dev/null 2>&1; then
  report=$(connor check 2>&1)
else
  report=$(cargo run -q -p connor-cli -- check 2>&1)
fi
status=$?
case $status in
  0) exit 0 ;;
  1) printf 'connor check found problems; fix them before finishing:\n%s\n' "$report" >&2; exit 2 ;;
  *) printf 'connor check could not run:\n%s\n' "$report" >&2; exit 1 ;;
esac
