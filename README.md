# Connor

A scoped coding-agent harness. Each component folder declares what it is and what it
may depend on. `connor check` enforces that against the real code, and the agent works
inside one component at a time, asking before it writes outside it.

Alpha: the API, file formats and commands may still change.

## Install

Prebuilt binaries (web UI embedded) for macOS arm64, macOS x86_64 and Linux x86_64 (glibc):

    curl -fsSL https://raw.githubusercontent.com/aiman2039/connor/master/scripts/install.sh | sh
    curl -fsSL .../scripts/install.sh | sh -s -- v0.1.0-alpha.1   # a given release

The script picks the archive for your OS/CPU from GitHub Releases (newest release,
pre-releases included, unless you pass a tag or set `CONNOR_VERSION`), checks its
sha256 and copies `connor` to `~/.local/bin` (`CONNOR_INSTALL_DIR` to change). No sudo.
While the repository is private, anonymous downloads fail: use
`gh release download v0.1.0-alpha.1 -R aiman2039/connor -p '*<target>.tar.gz'` and unpack it,
or build from source.

Or build from source (below) with `scripts/release.sh --install`.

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
    connor trace import run.jsonl   # calls seen between components in a tracing trace; --format json; see "Runtime traces"

### Providers

The default model comes from the environment: `CONNOR_PROVIDER`, `CONNOR_MODEL`, and
`CONNOR_EFFORT` (Anthropic only, default `high`).

| `CONNOR_PROVIDER` | Key | Base URL (optional) | `CONNOR_MODEL` |
| --- | --- | --- | --- |
| `anthropic` (default) | `ANTHROPIC_API_KEY` | `ANTHROPIC_BASE_URL` | default `claude-opus-5-5` |
| `openai` | `OPENAI_API_KEY` | `OPENAI_BASE_URL` | required, e.g. `gpt-5` |
| `openrouter` | `OPENROUTER_API_KEY` | `OPENROUTER_BASE_URL` (default `https://openrouter.ai/api/v1`) | required, OpenRouter id, e.g. `anthropic/claude-sonnet-5-5` |

`openrouter` uses the OpenAI-compatible Responses API and sends the `HTTP-Referer` and
`X-Title: Connor` headers.

Each agent thread has its own provider and model. Every provider with a key is
available: pick it in the web UI (the model chip, New thread, Fork), or with the API
(`GET /api/agent/models`; `provider` + `model` on `POST /api/agent/threads` and on fork;
`POST /api/agent/threads/{id}/model` between turns). After a change the history goes to
the new model as it is. `connor chat --provider openrouter --model openai/gpt-5-nano`
overrides the environment for that run (with `--resume` it moves the thread).
`connor acp` uses the environment default.

Record and replay model calls (for tests, no network, no cost):
`CONNOR_RECORD=<dir>` writes each call (request + response) to `<dir>/0001.json`, …;
`CONNOR_REPLAY=<dir>` returns those responses in order instead of calling a provider
and fails when the system prompt, message roles, or tool names differ.
Example fixture and test: `apps/backend/tests/fixtures/replay/`, `apps/backend/tests/replay.rs`.

### Runtime traces

Connor draws the calls that really happened between components from a `tracing` trace.
The traced app needs no Connor code; it only writes JSON lines with
`tracing_subscriber` (feature `json`):

```rust
tracing_subscriber::fmt()
    .json()
    .with_span_list(true)    // root-first `spans` on each record: gives span -> child span edges
    .with_file(true)         // `filename`: maps each record to its component
    .with_line_number(true)
    .with_span_events(tracing_subscriber::fmt::format::FmtSpan::NEW) // optional: a `new` record per span
    .with_writer(std::fs::File::create("run.jsonl")?)
    .init();
```

Each line is one record, for example
`{"fields":{"message":"work"},"target":"app::store","filename":"crates/store/src/lib.rs","line_number":9,"span":{"name":"save"},"spans":[{"name":"handle"},{"name":"save"}]}`.

- Component of a record: the deepest `.connor.jsonc` folder of `filename` (repo-relative,
  absolute under the repo, or relative to the target's crate). Without `filename`, the
  `target` module path: crate (`Cargo.toml` package or lib name) → `src/<modules>.rs`
  → its component. Records outside the repo (dependencies) count as `unmapped`.
- Component of a span: the component of its `new` record (`FmtSpan::NEW`), else the
  component most of its own events map to. Span list entries carry only the name and
  fields, so spans with one name in two components take the more common one.
- Edges: parent span → child span, and enclosing span → event, when the two components
  differ. Counts are per span instance (a `new` record, or a change in the span list
  between records); interleaved threads in one file make counts approximate.

`connor trace import run.jsonl` prints the edges table (`--format json` for JSON).
`POST /api/graph/runtime` takes the trace as the body (or `{"path": "traces/run.jsonl"}`
for a repo-relative file; at most 50 MB) and returns
`{edges: [{from, to, count, examples}], unmapped, records, skipped}`. In the web UI,
Overlays → Runtime → "Load trace…" draws the edges thick, dashed and teal with counts;
"Undeclared" marks in red the runtime edges that the caller's `.connor.md` does not
list in `uses`.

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
| d | threads, transcript | diff view of the open thread's worktree (same as `/diff`) |
| ↑ ↓ PgUp PgDn / ← → / Enter | diff view | scroll / previous, next file / jump to the selected file |
| o / a / d | permission prompt | allow once / allow always / deny |
| Esc, Ctrl+C | during a run | cancel after the current step |
| q, Ctrl+Q, Ctrl+C (idle) | | quit (during a run: cancel, then quit) |
| / | input | command popup: ↑ ↓ select, Tab complete, Enter run, Esc close |
| ? | empty input | help: every command and key |
| Enter | input, during a run | queue the message (shown under the input); it is sent when the run ends |
| ↑ / ↓ | input (first / last line) | earlier / later messages and commands of this thread |
| Ctrl+R | input | reverse history search: type to filter, Ctrl+R older, Enter use, Esc cancel |
| Ctrl+G | input | edit the input in `$VISUAL` / `$EDITOR` (fallback `vi`); a non-zero exit keeps the input |

Queue: one queued message; a second one is added to it (blank line between). A run that
pauses for a permission keeps the queue until the run ends after your decision. A
cancelled or failed run puts the queued text back in the input. `/queue` shows it,
`/queue clear` drops it. History: in memory and in `.connor-state/tui-history.jsonl`
(git-ignored, last 500 entries, no repeats in a row). The web composer has the same
queue (× drops it), ↑ / ↓ in a one-line input, and Ctrl+R (a search popup); its history
is per browser (localStorage, last 200).

### Slash commands

The terminal UI and the web UI share one command catalog
(`apps/backend/src/commands`, `GET /api/commands`). A command is recognized only at the
start of the input and is never sent to the model. An unknown command shows an error
(with a "did you mean") in the footer and keeps the input. `//text` sends the message
`/text`. Arguments split on spaces; quotes keep spaces; a last free-text argument takes
the rest of the line. Read-only commands also run during a run; the others say "a run is
in progress". In the web UI, type `/` at the start of the agent composer, or press
⌘K / Ctrl+K anywhere for the command palette.

| Command | Action |
| --- | --- |
| `/help [command]` | list commands and keys (TUI overlay; web: the Commands center view), or one command |
| `/new [goal]` | new thread in the current scope (same as `n`), with an optional goal |
| `/fork` | fork the open thread after its last finished reply (same as `f`) |
| `/clear` | clear the visible transcript only; the thread and its history stay (open it again to see all) |
| `/threads` (`/resume`) | TUI: focus the thread list; web: open the thread picker |
| `/quit` (`/exit`) | TUI only: quit (same as `q`) |
| `/diff [path]` | the thread's worktree diff against its base: file list with +/- counts and the colored diff (TUI overlay; web: the Diff center view); `path` keeps one file or folder; also during a run |
| `/worktree` | path, branch, base commit, whether the folder exists, uncommitted files, and the merge command |
| `/worktree merge-command` | `git merge connor/<id>` (TUI: printed; web: copied). Connor never merges |
| `/worktree remove [--force]` | delete the worktree folder, keep the branch; refuses uncommitted changes without `--force`, during a run, and for a delegated thread |
| `/requests [accept\|dismiss <id>]` | open change requests (component, title, from); TUI overlay: Enter accepts (new thread scoped to the component, opened), `d` dismisses; web: center Requests view |
| `/check [component]` | `connor check` (all stages) in the background for the component that holds the thread's scope, or the named one: code, file:line, message, help. Enter opens the file at the line (web: center editor; TUI: the code around it). The web says when the code index is stale |
| `/scope [revoke <item>]` | the scope, components root → scope with their one-liners, what the agent writes without asking, and what "allow always" remembered (folders, commands, MCP tools). `revoke` takes the number or the text; a folder narrows the scope back. API: `GET`/`DELETE /api/agent/threads/{id}/grants` (`{kind, value}`) |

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

### Release

1. Set `version` in `[workspace.package]` of `Cargo.toml` (e.g. `0.1.0-alpha.2`), run
   `cargo check` to update `Cargo.lock`, and merge that to master.
2. Tag it and push the tag: `git tag v0.1.0-alpha.2 && git push origin v0.1.0-alpha.2`.

`.github/workflows/release.yml` builds `connor-<version>-<target>.tar.gz` (+ `.sha256`) for
each target and creates the GitHub Release with generated notes; it fails when the tag
does not match the Cargo version. Versions below 1.0 or with a `-` suffix are marked
pre-release. Dry run: Actions → Release → Run workflow with a tag or branch; it builds
and uploads the archives as workflow artifacts, without a release.
