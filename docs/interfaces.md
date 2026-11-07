# Interfaces

All four interfaces use the same agent loop and the same saved threads
(`.connor-state/threads/`). A thread started in one can be opened in another.

## Web UI: `connor serve`

    connor serve              # 127.0.0.1:3001
    connor serve --port 4000

Open the URL it prints (`http://127.0.0.1:3001/?token=…`). The token is set as a cookie
and removed from the address bar. The server listens on 127.0.0.1 only.
`CONNOR_TOKEN=<value>` fixes the token; `CONNOR_TOKEN=off` turns the token check off.

The page has three areas. Both side panels can be resized and hidden.

### Chart (center)

The graph of the repo. "Graph view" switches between `components`, `files` and
`functions`.

- Click a node to select it; double-click to drill in. Right-click a node, an edge or the
  canvas for a menu ("Agent with this edge…", "Show edge details", "Open <file:line>",
  Arrange, Reset positions, Fit view, …).
- The breadcrumb and Home go back up.
- **Layers**: which edge kinds to draw.
- **Overlays** (components view):
  - Route: the shortest dependency route from the selected node to the next node you click.
  - Role: show only components with one role.
  - Flow: draw a flow from a `.connor.md`.
  - Compare: diff the components graph at a base revision (default `HEAD~10`) with the
    working tree.
  - Shade: shade components by files changed in the last 10 commits plus uncommitted work.
  - Violations: the `connor check` result on the edges. Green = declared and used, amber =
    declared but unused, red = undeclared, red dotted = forbidden by `never`.
  - Stale: fade components whose code facts did not change since their description was
    reviewed. "Refresh stale" asks the model to rewrite stale descriptions (saved as
    `draft`).
  - Trace: walk calls and data flow from the selected node.
- **Layout**: Direction, Spacing, Node detail. "Arrange" lays out again and keeps nodes you
  moved; "Reset positions" forgets them.

### Left panel

Files, threads and rules. Click a file to open it in the editor.

### File editor (center)

Opens in place of the chart. Syntax highlighting for Rust, TypeScript, Markdown, JSON,
TOML, YAML and more. Save with Ctrl+S / ⌘S; a save fails rather than overwrite a file that
changed on disk. Markdown files have a preview. Esc goes back to the chart (it asks first
when there are unsaved changes).

### Right panel

Tabs: **Queue** (One-by-One review items), **Agent**, **Inspector** (details of the
selected node or edge).

The **Agent** tab:

- Thread list, "New thread" (scope, goal, provider and model), and the fork button.
- The transcript. Each tool call shows its status. "⑂ Fork from here" on a reply.
- Permission prompts: allow once, allow always ("Widen scope" for writes), deny.
- The model chip (switch the thread's model), the scope, and the token count.
- The worktree bar: the branch name, **Diff** (what the thread changed), **Copy merge**
  (copies `git merge connor/<id>`; Connor never merges), **Remove** (deletes the worktree
  folder; the branch stays; asks "Discard and remove" when there are uncommitted changes).
- A requests button when agents filed change requests: Accept or Dismiss.
- "Compact history" and handoff.
- Context buttons above the composer. They open a center view: Message, System,
  Prefix/suffix, Rules, History, Settings. Esc goes back to the chart.

## `connor chat`

The agent in the terminal, line by line.

    connor chat "Add a test for hello"                 # one message, then exit
    connor chat --scope crates/core                     # interactive; type /exit to leave
    connor chat --resume fae9095922ca                   # continue a saved thread
    connor chat --list                                  # saved threads
    connor chat --requests                              # open change requests
    connor chat --diff fae9095922ca                     # what a thread changed
    connor chat --remove-worktree fae9095922ca [--force]

When a thread opens it prints the thread id, scope, model, worktree and a context summary:

    thread fae9095922ca · scope `crates/core` · anthropic claude-opus-5-5
    worktree .connor-state/worktrees/fae9095922ca · branch connor/fae9095922ca (Connor never merges it: ...)
    ≡ context ~225 tokens: instructions 119, ...

Other options: `--goal`, `--provider`, `--model`, `--effort`, `--max-steps` (default
50 model calls per message), `--compact-at` (default 150000), `--no-worktree`, `--root`.
Interactive commands: `/compact`, `/summary`, `/handoff`, `/exit`. See
[agent.md](agent.md).

## `connor tui`

A full-screen terminal UI.

    connor tui --scope crates/core
    connor tui --thread fae9095922ca

Left: saved threads as a tree (forks under their parent). Center: the transcript, one line
per tool call (`…` running, `?` waits for you, `✓`, `✗`). Bottom: the input, and a footer
with keys, model, scope, worktree branch and token use.

Options: `--scope`, `--thread`, `--goal`, `--provider`, `--model`, `--effort`,
`--max-steps`, `--compact-at`, `--no-worktree`, `--root`.

Note: `connor tui --provider` defaults to `anthropic`. It does not read `CONNOR_PROVIDER`.
Pass `--provider` and `--model` to use another provider.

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
| c | threads, transcript | context view (system prompt parts with tokens, prefix/suffix, prompt hooks, summary) |
| o / a / d | permission prompt | allow once / allow always / deny |
| Esc | during a run | cancel after the current step |
| Ctrl+C | during a run / idle | cancel / quit |
| q, Ctrl+Q, Ctrl+D | | quit |

## Zed and other ACP editors: `connor acp`

`connor acp` runs Connor as an [Agent Client Protocol](https://agentclientprotocol.com)
agent: ACP v1, JSON-RPC on stdin/stdout, logs on stderr. The model comes from
`CONNOR_PROVIDER`, `CONNOR_MODEL`, `CONNOR_EFFORT` and the provider key.

In Zed, add a custom agent to `settings.json` (Agent Settings → External Agents → Add
Custom Agent):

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

- A new thread in the editor is a Connor thread. The repo root is the git top-level of the
  project folder; the scope is that folder (the whole repo when you open the root).
- By default the thread works in its own worktree; the first reply says where.
  `"CONNOR_WORKTREES": "off"` in `env` works in place.
- Writes outside the scope, commands not on the allowlist and MCP calls show the editor's
  permission prompt.
- Connor uses its own tools (scope gate, sandbox), not the editor's file system or
  terminal. MCP servers come from `.connor.jsonc`; servers set in the editor are ignored.
- Images and audio in prompts are not supported.
- `connor acp --max-steps N --compact-at TOKENS` as for `connor chat`.

The Zed setup was not tested for this guide. The ACP handshake was: an `initialize`
request on stdin returns `agentInfo` `{"name":"connor","title":"Connor","version":"0.1.0"}`
and `promptCapabilities` with `image: false`, `audio: false`.
