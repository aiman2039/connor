---
name: connor-threads
description: Drive Connor agent threads from the shell: start a thread, send prompts, wait for a run, read replies, answer approvals. Use when the user asks to hand work to Connor or to check on Connor threads.
---

# Connor threads

Connor runs scoped agent threads in a repo. Each thread works in one component folder,
usually in its own git worktree (`.connor-state/worktrees/<id>`, branch `connor/<id>`).
Writes outside the folder, unlisted commands and MCP calls pause the run for an approval.

`connor thread …` talks to a running `connor serve` of the repo.

## Connect

- The user starts `connor serve` (default `http://127.0.0.1:3001`). It prints a URL with
  `?token=…`: the session token.
- Set `CONNOR_URL` to that full URL (or `CONNOR_TOKEN` to the token). Do not put the token
  in a command argument or a file, and do not print it.
- Only loopback servers are accepted (`127.0.0.1`, `localhost`, `[::1]`).

## Commands

    connor thread list [--json] [--all]       # id, state, scope, name
    connor thread new "<prompt>" [--scope <folder>] [--no-worktree] [--orchestrate]   # prints the id
    connor thread prompt <id> "<text>"
    connor thread prompt <id> "<text>" --queue   # a working thread: runs when its run ends done; exit 0
    # new/prompt with --wait [--until done|idle|blocked] [--timeout <secs>] [--json]:
    # start, wait and print the reply in one call (exit codes as `wait`)
    connor thread wait <id> [--until done|idle|blocked] [--timeout <secs>]
    connor thread read <id> [--last N] [--json]
    connor thread approve <id> [--always]
    connor thread deny <id>
    connor thread events                       # one JSON line per state change

States: `working` (a run is in progress), `blocked` (waits for an approval), `done` (the
last run ended; not seen yet), `error` (the last run failed; not seen yet), `idle`.
A `working` run with no event for 2 min (15 min while a tool runs) is stalled: `list`
adds `[stalled 3 min]`, `wait` says so on stderr and keeps waiting, `--json` rows have
`stalled_secs`. Nothing stops it; tell the user.

Exit codes: 0 ok; 1 the run ended in `error`, nothing to approve, or `--until blocked`
saw the run end; 2 could not run (no server, refused token, unknown thread); 3 the
thread is blocked on an approval; 4 `wait` timed out; 5 a run is in progress.

## Typical loop

    out=$(connor thread new "Add a test for parse_args" --scope apps/cli --wait --timeout 900 --json)
    # $? as below; $out is {"id", "status", "reply", "pending", "stalled_secs"}

or step by step:

    id=$(connor thread new "Add a test for parse_args" --scope apps/cli)
    connor thread wait "$id" --timeout 900
    case $? in
      0) connor thread read "$id" ;;
      3) connor thread read "$id"   # stderr shows the pending request
         # Ask the user, then: connor thread approve "$id"  (or deny), and wait again
         ;;
    esac

## Rules

- Never approve a request the user has not agreed to. A `blocked` thread asks for a
  write outside its folder, a command or an MCP tool; show the request to the user.
- `prompt` on a blocked thread exits 3: answer the approval first.
- Connor never merges. The work is on branch `connor/<id>`; review it with
  `connor chat --diff <id>` and merge only when the user asks.
