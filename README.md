# Connor

A scoped coding-agent harness. Each component folder declares what it is and what it
may depend on. `connor check` enforces that against the real code, and the agent works
inside one component at a time, asking before it writes outside it.

Alpha: the API, file formats and commands may still change.

## Build

Requirements: Rust (toolchain from `rust-toolchain.toml`), Node 22 + npm.

    scripts/release.sh            # web UI, then target/release/connor (UI embedded)
    scripts/release.sh --install  # also copy to ~/.cargo/bin/connor

`connor check` also needs `rustup component add rust-analyzer` for Rust code.

## Use

    connor init     # component metadata, .connor.md drafts and AGENTS.md for a repo
    connor check    # architecture findings (exit 1), first failing stage; --all, --format json, -v (index cache state), --explain C0004
    connor check --fix   # mechanical fixes (C0001 drafts, stale uses/allow); --dry-run diff, --fix-uses adds C0004 to uses
    connor api snapshot  # approve the public Rust API of every component: writes connor-api.json
    connor api diff      # items added / removed / changed since connor-api.json (exit 1 on drift); --format json
    connor serve    # web UI + API on 127.0.0.1:3001; open the printed URL (session token)
    connor chat     # scoped agent in the terminal (line mode)
    connor tui      # full-screen terminal UI; see "Terminal UI"
    connor acp      # agent for editors (ACP over stdio); see "Use Connor in Zed"

Model settings come from the environment: `CONNOR_PROVIDER` (`anthropic` or `openai`),
`CONNOR_MODEL`, and the provider key (`ANTHROPIC_API_KEY` or `OPENAI_API_KEY`;
`*_BASE_URL` for compatible endpoints such as OpenRouter).

Record and replay model calls (for tests, no network, no cost):
`CONNOR_RECORD=<dir>` writes each call (request + response) to `<dir>/0001.json`, …;
`CONNOR_REPLAY=<dir>` returns those responses in order instead of calling a provider
and fails when the system prompt, message roles, or tool names differ.
Example fixture and test: `apps/backend/tests/fixtures/replay/`, `apps/backend/tests/replay.rs`.

## Terminal UI

`connor tui [--scope DIR] [--thread ID] [--goal G]` opens a full-screen UI (ratatui) over
the same agent loop and thread store as `connor chat` and the web UI. Left: saved threads
as a tree (forks under their parent). Center: the transcript (one line per tool call with
its status: `…` running, `?` waits for you, `✓`, `✗`). Bottom: the message input and a
footer with keys, model, scope, worktree branch and token use. The model runs in the
background; events show as they arrive. Without `--thread`, the first message starts a
new thread in `--scope`. Also: `--provider`, `--model`, `--effort`, `--max-steps`,
`--compact-at`, `--no-worktree`, `--root` as for `connor chat`.

| Key | Where | Action |
| --- | --- | --- |
| Enter | input | send |
| Alt+Enter, Ctrl+J (Shift+Enter where the terminal reports it) | input | new line |
| Tab / Shift+Tab | anywhere | next / previous pane |
| ↑ ↓ (j k) | threads, transcript | select |
| Enter | threads | open the thread |
| Enter | transcript | expand / collapse a tool result |
| PgUp / PgDn | input, transcript | scroll the transcript |
| n | threads, transcript | new thread |
| f | threads, transcript | fork the open thread after its last finished reply |
| c | threads, transcript | context view: system prompt parts with tokens, prompt wraps, prompt hooks, summary |
| o / a / d | permission prompt | allow once / allow always / deny |
| Esc, Ctrl+C | during a run | cancel after the current step |
| q, Ctrl+Q, Ctrl+C (idle) | | quit (during a run: cancel, then quit) |

## Use Connor in Zed

`connor acp` runs Connor as an [Agent Client Protocol](https://agentclientprotocol.com)
agent (ACP v1, JSON-RPC on stdin/stdout; logs on stderr). Any ACP editor can use it.
In Zed, add a custom agent to `settings.json` (Agent Settings → External Agents →
Add Custom Agent opens this entry; key names checked against the Zed docs on 2026-11-07):

```json
{
  "agent_servers": {
    "Connor": {
      "type": "custom",
      "command": "connor",
      "args": ["acp"],
      "env": { "ANTHROPIC_API_KEY": "…" }
    }
  }
}
```

- A new thread in the editor is a Connor thread: the repo root is the git top-level of
  the project folder, the scope is that folder (the whole repo when you open the root).
- By default the thread works in its own git worktree (`.connor-state/worktrees/<id>`,
  branch `connor/<id>`), not in your checkout; the first reply says where. Merge the branch
  or open a pull request to take the work. `CONNOR_WORKTREES=off` in `env` works in place.
- Writes outside the scope, non-allowlisted commands and MCP calls show the editor's
  permission prompt: allow once, allow always (widen scope / allow for the session), deny.
- Connor uses its own tools only (scope gate, sandbox); it does not use the editor's file
  system or terminal. MCP servers come from `.connor.jsonc`; servers configured in the
  editor are ignored. Images and audio in prompts are not supported.
- `connor acp --max-steps N --compact-at TOKENS` as for `connor chat`.

## Develop

    scripts/run_local.sh   # backend under cargo-watch + Vite with HMR; reads .env

Project rules for contributors and agents: `AGENTS.md`, `rust.md`.
