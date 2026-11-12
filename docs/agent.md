# The agent

Connor's agent works on one thread at a time. Each thread has a scope (a folder), an
optional one-line goal, a provider and model, and usually its own git worktree. Threads
are saved in `.connor-state/threads/` and are shared by the web UI, `connor chat`,
`connor tui` and `connor acp`.

    connor chat --scope crates/core --goal "Add a checked add" "Add checked_add to core"

> Most of this page comes from the code, `AGENTS.md` and the backend tests
> (`cargo test -p connor-backend --lib agent::` passes). The parts that need a live model
> (hooks firing, checks after a turn, MCP calls, delegation, compaction, handoff,
> recording) were not run by hand for this guide.

## Scope and write approval

- The agent can read any file in the repo.
- It can write inside its scope without asking.
- A write outside the scope, a command that is not on the allowlist, and an MCP call need
  approval. With `permissions: auto` (the default, see below) they run without asking;
  with `permissions: ask` they stop and ask you.
- An edit to a file that defines or proves the rules always stops and asks: a
  `.connor.md`, a `.connor.jsonc`, `connor-api.json`, `connor-wire.json`,
  `.connor/settings.local.jsonc`, and a test behind a `holds` statement.
- Paths never leave the repo, and `.git` is never writable.

### Permissions (`auto` or `ask`)

The `permissions` setting (`CONNOR_PERMISSIONS`, default `auto`; see [Settings](#settings))
decides what happens to a call that needs approval:

- `auto`: commands, MCP tool calls and writes outside the scope run as if you allowed
  them once. Commands still run in the OS sandbox.
- `ask`: each one stops and asks, as in the table below.

These hold in both modes: plan mode stays read-only; the rule files above ask; a command
the sandbox stopped asks before it runs without the sandbox; the turn-end gate holds the
turn; agents never change `status`, `factsHash` or `facts`; nothing from an untrusted repo
runs. The setting is read from the managed file, the variable, `~/.connor/permissions.jsonc`
and `~/.connor/settings.jsonc` only, so a repo cannot give itself `auto`.

#### Command rules

Your command rules (#848) decide a command before the default. A rule is
`{ "match": "git push", "action": "allow" | "ask" | "deny" }`; `match` is an argv prefix
written as words (quote a word that has spaces: `rg 'a b'`). The first rule that matches
decides. The order for a command:

1. plan mode refuses a command that is not read-only;
2. the first matching rule: `allow` runs it (in the sandbox), `ask` stops and asks (also
   with `auto`, and also for a command on the allowlist), `deny` refuses it without
   asking: the model gets an error that names the rule;
3. the fixed allowlist (below) runs it;
4. the `permissions` default: `auto` runs it, `ask` asks.

A `deny` rule also stops a command that "allow always" allowed in the thread. An "allow
always" grant of the thread runs its exact argv before an `ask` rule. CLI threads: the gate
applies the rules to a command line with no shell operator, substitution or redirect
(`;`, `|`, `&`, `<`, `>`, `$`, backticks, brackets); any other line goes to the default.

One rule is built in: a package install asks, also with `auto`, because it downloads and
runs code (`npm install|i|ci|add`, `pnpm install|i|add`, `yarn install|add`,
`bun install|add`, `pip install`, `pip3 install`, `uv add`, `uv pip install`,
`cargo install`, `go install`, `gem install`, `brew install`, `apt install`,
`apt-get install`). It comes after your rules, so an `allow` rule for the command turns it
off. On a CLI thread it also catches an install inside a longer shell line
(`cd app && pnpm install`). Settings → Permissions and `/permissions` list it.

The rules and the mode you pick in the web UI are in `~/.connor/permissions.jsonc`, a file
of the user, never of the repo, so a cloned repo cannot give itself a rule. Connor reads
it again at each decision, so a change applies to the next command (the mode: to the next
run). Connor writes the whole file (comments are not kept). A file that does not parse
makes every command ask until you fix it.

    // ~/.connor/permissions.jsonc
    { "mode": "auto", "rules": [ { "match": "git push", "action": "deny" },
                                 { "match": "npm test", "action": "allow" } ] }

Where to change them: the web UI Settings → Permissions (the default as "Run without
asking" / "Ask me first", the rules with add, edit, remove and reorder, and the open
thread's "allow always" grants with Revoke); on a command's permission prompt, "Always
allow" or "Always deny" saves a rule for the whole command line as the first rule and
answers the prompt. `connor tui` `/permissions` lists the mode and the rules. API:
`GET /api/agent/permissions` (`mode`, `modeSource`: `managed` | `env` | `file` | `settings`
| `default`, `modeDetail`, `modeOverridden`, `rules`, `file`, `error`) and
`PUT /api/agent/permissions {mode?, rules?}` (an absent field keeps its value; the rules
replace the list). The managed file and `CONNOR_PERMISSIONS` win over the mode in the
file; the reply's `modeOverridden` says so. Code: `agent/toolbox/rules.rs`.

CLI threads follow the same setting through Connor's permission gate: the CLI stays in its
pinned mode and asks Connor, and with `auto` Connor answers at once (an edit of a rule
file still asks you). The CLI is not started in its own bypass mode, because then Connor
would see no request and could not keep plan mode read-only or guard the rule files.

You answer each request with one of:

| Choice | Effect |
| --- | --- |
| allow once | This one call. |
| allow always | Widen the scope (writes) or allow it for the rest of the thread (commands, MCP tools). The web UI says "Allow in this thread" for a command. |
| deny | The model gets the denial. For another component, it is told to use `request_change`. |
| Always allow / Always deny | Web UI, a command only: save a [command rule](#command-rules) for every thread, then allow once or deny. |

In `connor chat` the prompt reads `[o]nce / [a]lways (…) / [d]eny >`.

### Tools

| Tool | What it does |
| --- | --- |
| `read_file`, `list_dir` | Read anywhere in the repo. |
| `glob`, `grep` | Find files by glob (`pattern`; without `/` it matches the file name at any depth) or lines by regex (`pattern`, Rust `regex` syntax; `glob` filter, `case_insensitive`), in-process, no subprocess. `path` = a repo folder or file, default the scope. They respect `.gitignore`, skip hidden entries and `target`, `node_modules`, `dist`, `__pycache__` below `path`, binary files and secret files (`.env*`), never follow symlinks, and refuse a path outside the repo, in `.git`/`.connor-state`/`.connor-cache`, or that names a secret file. Results are capped (`limit`, default 100, at most 500; lines cut at 240 characters; 50 000 files walked; 2 MB read per file). Code: `agent/toolbox/search.rs`. |
| `write_file`, `edit_file` | Write; outside the scope needs approval. `edit_file` replaces one unique `old_string`, every occurrence with `replace_all: true`, or a list of hunks `edits: [{old_string, new_string}]` applied in order to one file, all or none (one write, one approval). |
| `run_command` | Run an argv (no shell) from the repo root. |
| `load_rules` | Load the rules of a folder below the scope before working there. |
| `request_change` | Ask for a change in another component. |
| `delegate` | Hand a task to a sub-agent in a child component. |
| `spawn_thread`, `list_threads`, `read_thread`, `wait_threads`, `prompt_thread`, `thread_options`, `stop_thread` | A lead thread only (in `connor serve` and `connor tui`; a CLI lead in `connor serve` over MCP, #783): start threads on components and follow them (see [Lead threads](#lead-threads-spawn_thread-657)). |
| `todo` | Keep a checklist for a task with several steps (see [Todo list](#todo-list)). |
| `propose_plan` | State the plan as steps with the files each one touches (see [Plan proposal](#plan-proposal)). |
| `scip_query` | Ask the code index (SCIP) of the thread's checkout: `query` = `definitions`, `callers`, `callees` or `references` of `symbol` (`name` or `Type::name`), with `path` (only symbols defined there), `cross_component` (only uses in another component) and `limit`. Each line has file:line and the component that owns the file; files in the scope come first. It reads the index that is already on disk (the worktree's, or the main checkout's for the same sources) and never runs an indexer: an index of older sources is used and the result says so. `refresh: true` builds a current index first; plan mode refuses that form. |
| `connor_check` | Run `connor check` (every stage) on the files as they are now and get the findings of one component and the components inside it (`component`, default: the one that holds the scope). Changes no files; refused in plan mode, because building the index runs indexers. |

`run_command` runs these without asking (matched on argv): `cargo check`, `cargo test`,
`cargo clippy`, `cargo build`, `cargo fmt --check`, `connor check`, `git status`,
`git diff`, `git log`, `git show`, `rg`, `ls`. Flags such as `--fix`, `--output`,
`--target-dir` and `--exec` take a command off the allowlist. Commands time out after
5 minutes.

TypeScript verify commands (#646) also run without asking, but only in a trusted repo
(`RepoTrust::is_trusted`, like `cargo`) and only with an OS sandbox; an untrusted repo, or
a machine without a sandbox, asks. The list is fixed (no setting), in
`apps/backend/src/agent/toolbox/ts_verify.rs`:

- `tsc --noEmit` (with `-p`/`--project <path>`), `vitest run` (with test filters, `-t`,
  `--project`, `--root`, `--config`, a built-in `--reporter` such as `dot`), and `eslint
  <paths>` (with `--max-warnings`, a built-in `-f`/`--format`, `-c`/`--config`).
- Invoked as the tool itself, `npx --no-install <tool>` / `npx --no <tool>` (never
  downloads a package), or `<repo folder>/node_modules/.bin/<tool>`. Plain `npx <tool>`,
  `npm run`, `npm test` and other `package.json` scripts need approval: they run any repo
  script.
- Only the flags on each tool's list pass, so a flag that writes files or keeps running
  needs approval: `--fix`, `--fix-dry-run`, `--watch`, `--build`, `--outDir`,
  `--generateTrace`, `-u`/`--update`, `--coverage`, `--outputFile`, `-o`/`--output-file`,
  `--cache`, `--ui`, a reporter or formatter given as a module path, and so on. Every path
  (positional or flag value) must be repo-relative, without `..`. The denied flags apply too.
- These commands run repo code (`node_modules` binaries, `vitest`/`eslint` configs), so plan
  mode refuses them, as it refuses `cargo check`.

Consecutive read-only calls in one model turn (`read_file`, `list_dir`, `glob`, `grep`, `load_rules`,
`scip_query` without `refresh`: `PARALLEL_TOOLS` in
`apps/backend/src/agent/toolbox/tools.rs`) run at the same time, each on its own
blocking thread. Plan mode, `pre_tool` hooks (in call order, before any of them runs),
`post_tool` hooks and the cancel still apply to each call, and the results keep call
order. Other tools run one at a time, in order.

## Plan mode

`/plan` (toggle), `/plan on`, `/plan off`; Shift+Tab in the terminal UI; the **Plan**
button in the web composer; `POST /api/agent/threads/{id}/plan {"on": true}`. Saved on
the thread (a fork keeps it; a new thread in the TUI starts in the mode on screen).
While it is on:

- These run as usual: `read_file`, `list_dir`, `glob`, `grep`, `load_rules`, `todo`, `propose_plan`, `scip_query` without
  `refresh` (the index on disk only; no indexer runs), and `run_command`
  with a command that only reads files: `git status`, `git diff`, `git log`, `git show`,
  `rg`, `ls`, `cargo fmt --check`. The denied flags (`--fix`, `--output`, …) still apply.
  The list is `PLAN_COMMANDS` in `apps/backend/src/agent/toolbox/tools.rs`, a subset of the
  command allowlist. Plan mode is strictly read-only: anything that compiles or runs
  project code (build scripts, proc macros, indexers) is left out, so `cargo check`,
  `cargo clippy`, `cargo test`, `cargo build`, `cargo run`, `connor check` and the
  TypeScript verify commands (`tsc --noEmit`, `vitest run`, `eslint`) are refused.
- Everything else is refused **without asking**: `write_file`, `edit_file`,
  `request_change`, `delegate`, `spawn_thread` (except `plan: true`), `prompt_thread`, `connor_check`, `scip_query` with `refresh`, MCP tools, and other commands. "Allow always" grants do
  not bypass it. The model gets an error result that says plan mode is on and that it
  should propose a plan.
- The system prompt gets a `plan mode` part: read, do not change, finish with a
  `propose_plan` call (steps, files, how to verify).
- `!cmd` follows the same rule.

On a thread that runs on a CLI instance the CLI calls its own tools, so plan mode works
through Connor's permission gate (`acp/client/gate.rs`) and a note at the start of the
prompt:

- Reads and searches run as usual. A command runs only when it is one read-only command
  of the list above with no shell operator, substitution or redirect (`rg -n foo apps`
  runs; `rg foo | head`, `grep …` and `cargo test` do not).
- Every other request (an edit, another command, a fetch, an MCP tool) is refused
  **without asking**, with a notice; the only tool that runs is Connor's `propose_plan`.
- The prompt tells the agent to read, not to change, and to finish with `propose_plan`
  (under `connor serve`, where the turn has Connor's MCP server; elsewhere with a plan
  as text).
- This rests on the same thing as the scope check: the instance's pinned `mode` makes the
  CLI ask before it writes or runs a command.

## `!cmd`

A message that starts with `!` runs the rest as a command for the thread, in the TUI input
and the web composer (`!!text` sends `!text`). The line is split like a shell splits words
(quotes, backslash escapes), but no shell runs: `|`, `*` and `$X` are plain arguments.
The command goes through the same gate as the agent's `run_command`: plan mode, the
allowlist or an approval prompt (allow once / always / deny, as for agent calls), the OS
sandbox, and the unsandboxed escalation; `pre_tool` / `post_tool` hooks run too. The
output (exit code and the last 30 KB of stdout and stderr, as for the tool) is shown, and
added to the thread as a `[command] $ argv…` note at the start of the next message. It is
not sent to the model at once, and no model call is made. A denied or plan-refused command
adds no note. A reopened thread shows the note as it ran (`! argv` and the `run_command`
result), not as the raw note. API: `POST /api/agent/threads/{id}/command {"argv": [...]}` returns a run
response (`end: "done"`, or `"paused"` with the approval; `POST …/decision` finishes it).

## Todo list

For a task with several steps the model keeps a checklist with the `todo` tool:
`{ "items": [{ "text", "status": "pending" | "in_progress" | "done" }] }`. Each call
sends the full list and replaces the old one (at most 50 items of 300 characters). It
needs no approval, also runs in plan mode, and is saved on the thread. Each change is an
`AgentEvent::Todo { items }`. The TUI shows it above the input (Ctrl+T folds it to one
line); the web shows it above the composer of the Agent panel (click to fold);
`connor chat` prints it; ACP shows it as a thought. The thread view (`GET
/api/agent/threads/{id}`) has `plan` and `todos`.

A CLI thread gets the same `todo` tool from the turn's MCP server (`connor serve`, beside
`delegate` and `propose_plan`). The last list of a turn is saved on the thread when the
turn ends, so the checklist moves once per turn, not during it. Connor's permission gate
lets `todo` and `propose_plan` run without asking in every mode: they change the thread's
record only.

## Plan proposal

The model states its plan with the `propose_plan` tool:
`{ "title", "steps": [{ "text", "files": [...], "kind": "edit" | "create" | "delete" }], "verify" }`.
`files` are repo-relative (no absolute path, no `..`); `kind` defaults to `edit`. Each call
sends the full plan and replaces the old one (at most 30 steps, 20 files per step, 300
characters per text); a call with no steps clears it. It needs no approval, runs in plan
mode, and is saved on the thread (a fork keeps it). A plan names files only: it does not
read or change Connor rules, and `connor check` runs on the code as before. Each change is
an `AgentEvent::Proposal { proposal }`. The TUI shows the plan as a notice, `connor chat`
prints it, ACP shows it as a thought. The thread view (`GET /api/agent/threads/{id}`) has
`proposal` (`null` = none).

In the web UI the plan shows above the composer (steps with their files) and on the chart
(the Plan lens, see [interfaces.md](interfaces.md)). While plan mode is on it has:

- **Approve and run**: `POST /api/agent/threads/{id}/proposal/approve` turns plan mode off
  and makes the steps the todo list (all pending); the plan stays on the thread. The UI
  then sends one message that tells the agent to carry out the plan. Refused with no plan
  (400), for a read-only child of a lead, and during a run (409).
- **Ask for changes**: puts `Change the plan: ` (or `Change step N of the plan: `) in the
  composer; the agent answers with a new `propose_plan` call.

The user can also write or change the plan (**Edit plan**, **Add a step**, also before the
agent wrote one; on the chart's Plan lens a card's menu has **Add to plan** and **Remove
from plan**). `PUT /api/agent/threads/{id}/proposal` saves it with the same shape
(`ProposalHelpers::parse_user`): a user step may name no file yet, or a component folder;
paths stay repo-relative (no absolute path, no `..`); no steps clears the plan; refused
during a run (409). The saved plan has `edited_by_user`; the next message to the agent (in
Connor's loop and on a CLI thread) starts with a `[plan]` note that holds the plan, and the
mark is cleared. So **Approve and run** works for a plan the user wrote alone: it is shown
also when plan mode is off but the user changed the plan. Ask the agent to change it as
before; its next `propose_plan` call replaces the user's plan.

A CLI thread gets the same `propose_plan` tool from the turn's MCP server (`connor serve`,
beside `delegate`); the plan is saved on the thread when the turn ends.

## Trust

Hooks, checks and MCP servers from `.connor.jsonc` run outside the sandbox. Connor runs
them only in a repo you trust. `connor chat`, `tui`, `serve`, `check`, `init` and `api`
ask once per repo in the terminal and save the answer in `~/.connor/trusted-repos.json`.
`connor acp` has no prompt (stdin carries the protocol), so it refuses to open a session
in an untrusted repo and says how to trust it. Without trust, these do not run
and the thread says so; `cargo` commands and `connor check` ask for approval instead of
running from the allowlist; the code index is not built. In CI, pass `--trust` or set
`CONNOR_TRUST_REPO=1`. See `docs/check.md`.

Connor still runs git in an untrusted repo, with the settings that name a program turned
off by `-c`, because a `.git/config` from a tarball can set them: `core.fsmonitor`,
`core.hooksPath`, `core.sshCommand`, `core.pager`, `core.askPass`, `credential.helper`,
`diff.external`, the `gpg` programs, and each `filter`, `diff` and `merge` driver the repo
sets. This covers Connor's own git calls and agent commands that start with `git`.

## Web runs

A web run is a background task on the server: `POST /api/agent/threads/{id}/start` with
`{"message": {...}}`, `{"decision": {"decision": ...}}`, `{"command": {"argv": [...]}}` or
`{"compact": {...}}` answers at once (202). `GET /api/agent/threads/{id}/events` streams
the run as Server-Sent Events (`agent` events, then one `end` event; a reconnect continues
after `Last-Event-ID`). Each SSE route (this one and `GET /api/agent/attention/events`)
sends a `: open` comment at once and a keep-alive comment every 15 s with no event, so a
client behind a proxy sees the stream open. The run goes on when the client leaves; opening the thread again
shows `running` and follows it. `POST .../cancel` stops it. The other thread requests that
change the thread answer 409 during a run.

Each transition of the run machine (`RunPhase`, the `machine agent_run` of the agent's
`.connor.md`) is an `agent` event `{"type": "phase", "machine":
"apps/backend/src/agent.RunPhase", "phase": "running_tools", "last": {"from":
"calling_model", "event": "tool_use", "to": "running_tools"}}`. `GET
/api/agent/threads/{id}/status` has the same object as `run`, from the saved thread.
`machine` is the spec `enum` endpoint, so a frontend finds the machine without a fixed name.

### Message queue (#781)

A message sent while a thread runs waits in the thread's queue on the server:
`.connor-state/threads/<id>.queue.json` beside the thread log (`ThreadQueue`, at most 20
messages). Each message has an id, its text, who queued it (`user`, `cli`, or `lead` with
the lead's id) and when. The web composer, the TUI, a lead's `prompt_thread` and
`connor thread prompt --queue` all add to the same queue, and the thread view lists it
(`queued`), so it survives a page reload and a restart.

- `POST /api/agent/threads/{id}/queued {text, from?: "user"|"cli"}`: queues the message.
  A thread with no run, nothing queued and no request waiting for the user starts it at
  once (`started: true`); otherwise it waits. Reply: `{started, queued}`.
  `GET …/queued` lists the queue, `DELETE …/queued/{item}` drops one message, and
  `POST …/queued/send` starts the first message now (refused during a run and while the
  thread waits for an approval).
- When a run ends done or at the step limit, the process that ran it (`connor serve`,
  `connor tui`) starts the first queued message as the next run. The run hands its run
  lock to the next run, so no other message or client gets in between; `GET …/events`
  follows the next run, and the web follows it when the ended run's view still listed
  queued messages.
- A pause for an approval does not drain the queue: the queue waits until the user
  decides and that run ends done. A cancel, a hook block or an error keeps the queue for
  the user (the web and TUI say so); nothing is put back in the input.
- No model call after a restart without the user: nothing drains at start-up. After a
  restart of `connor serve` (or opening a thread in `connor tui`) a kept queue waits,
  the same way an interrupted `wait_threads` waits for Resume. It goes on only when the
  user acts: Send now (`/queue send`), a new message (it runs first and the queue follows
  it when that run ends done), or dropping items. A new message while a queue is kept
  goes to the end of the queue when sent with `…/queued`.
- A queued message carries text only (no images; `@` mentions are not attached).

### Stalled runs

A run that is `working` but has sent no event (a model piece, a message, a tool call or
result, a phase change, a sub-agent's progress) for 2 min, or for 15 min while a tool
call runs, is stalled: a hung HTTP stream or CLI subprocess no longer looks healthy. The
limits are constants (`STALL_AFTER`, `STALL_AFTER_TOOL` in `agent/threads/attention.rs`),
so the warning cannot be turned off. Time a CLI run spends waiting for your answer to a
permission request does not count.

A stalled run keeps its state `working` and its place in the sort order; the thread row
gets `stalled_secs` (seconds since the last event). It shows in `GET /api/agent/threads`,
`GET /api/agent/attention` (per thread, and `stalled` counts them; they are in `working`
too), `thread.attention_changed` (sent when a run stalls and when events come again), the
web thread lists (`working · stalled 3 min`), `connor tui` (the thread row, and
`stalled: no events for …` in the footer for its own run) and `connor thread list` /
`wait`. Nothing stops the run; cancel it if it hangs.

## Live output

A model call streams (Anthropic Messages and OpenAI Responses, as server-sent events).
While it runs, the run sends the pieces as events: `{"type": "message_delta", "text":
…}` for the reply and `{"type": "reasoning_delta", "text": …}` for the model's reasoning,
when the provider shows it (Anthropic first-party requests ask for a summary with
`thinking.display: "summarized"`; a proxy and OpenAI send reasoning text only when they
choose to). `{"type": "stream_reset"}` means the stream broke and the call starts again
(one more try): the pieces so far are void. The full text follows as a `message` event.

The pieces are for display only. They are not saved, not sent to the model, and not in
the `events` of a run's response; the saved turn is rebuilt from the whole stream, so it
is the same as without a stream. A cancel closes the stream at once.

- Web UI: the Agent panel shows the reasoning (its end) and the reply as they grow, until
  the transcript has the full reply.
  The saved reasoning stays in the transcript as a collapsed **Thinking** section before
  each reply (from the turn's raw output: Anthropic thinking text, OpenAI reasoning
  summaries; encrypted reasoning cannot be read, so it shows none).
- `connor tui`: the same, under the transcript (`thinking ›`, then `connor ›`).
- `connor chat`: reasoning lines start with `~ `; the reply is written as it comes.
- `connor acp`: `agent_message_chunk` and `agent_thought_chunk` updates per piece; the
  full message is not sent a second time.

A replay (`CONNOR_REPLAY`) and CLI instances send no pieces.

The thread is saved after each step. A server restart leaves the last saved step: tool
calls with no result are answered "interrupted" the next time the thread runs (the
transcript shows them), and the thread goes on. `connor spec replay` shows the run as
ended by `interrupted`.

## Command limits

`run_command`, hooks and checks run in their own process group. The group is killed when
the command exits, when it times out, and when the turn is cancelled, so background
children do not stay behind. Connor keeps the last 256 KB of each output stream of a
command or check (1 MB for a hook) and says how many bytes it dropped.

## Sandbox

Commands run in an OS sandbox: they can read anywhere except secret files and write only
to allowed folders.

- macOS: Seatbelt (`/usr/bin/sandbox-exec`).
- Linux: bubblewrap (`bwrap`). Install it; without it, commands run without a sandbox and
  Connor says so.
- `CONNOR_SANDBOX=off` turns the sandbox off.
- Commands (sandboxed or not) and every other child process never get `CONNOR_TOKEN`
  or `CONNOR_URL`, the session token of `connor serve` (`scope::ChildEnv`), nor a
  provider API key: each provider's key variable (`ANTHROPIC_API_KEY`, `OPENAI_API_KEY`,
  `OPENROUTER_API_KEY`) and the `keyEnv` variable of each instance in the providers file
  (`llm::ProviderKeys`). Only Connor's own model calls read them. An ACP adapter gets
  back only its own provider's key: Claude the Anthropic key, Codex the OpenAI key,
  OpenCode the key of the provider its model (or, without one, its recent models) names;
  no adapter gets a `keyEnv` key. There is no setting to pass a key to a command.
- One opt-in, for MCP servers only: `mcp.passKeys` in `~/.connor/settings.jsonc` (or the
  managed `~/.connor/settings.managed.jsonc`, which locks a server it names) gives a named
  server named provider keys, e.g. `{ "mcp": { "passKeys": { "docs": ["OPENAI_API_KEY"] } } }`.
  Only names that are provider key variables (above) are passed, and only to that server;
  other names get a warning. A repo file (`.connor.jsonc`, `.connor/settings.local.jsonc`)
  that sets it is ignored with a warning (`/mcp`, `connor config show --origin`).
- In the home folder, commands can write Cargo's download caches (`~/.cargo/registry`,
  `~/.cargo/git` and its lock files), `~/.npm`, `~/.cache` and `Library/Caches`. They
  cannot write `~/.cargo/bin`, `~/.cargo/config.toml` or `~/.rustup`: code placed there
  would run later outside the sandbox.
- Files that decide what Connor runs or allows stay read-only in a writable scope: every
  `.connor.jsonc` and `.connor.md`, `.git`, `.connor-state`, `.connor-cache` (the SCIP
  index and the evidence passes the check and the turn gate trust), `connor-api.json`
  and `connor-wire.json` at the repo root. The `write_file` and `edit_file` gates apply the same rules. A sandboxed
  command that makes a new spec file or baseline has it removed, and the user is asked to run the
  command without the sandbox. `target` is exempt: it holds build output only. A
  sandboxed `connor check` still runs: an index it has to build goes to a temp file and
  is not cached.
- Secret files (`.env*`, the same name rule as `read_file`) cannot be read. Seatbelt
  refuses the read at any path, and refuses to delete or rename them. Bubblewrap mounts
  an empty file or folder over those in the repo and its main checkout when the command
  starts, except in `target`, `node_modules`, `.git` and `.connor-state`. Other commands
  in the repo still work. A virtualenv named `.env` is also covered: use `.venv`.

## Worktrees

When the repo root is a git top-level, each new thread gets its own worktree and branch:

    worktree .connor-state/worktrees/fae9095922ca · branch connor/fae9095922ca (Connor never merges it: `git merge connor/fae9095922ca` or open a PR)

- The worktree starts from `HEAD`. Uncommitted changes in your checkout are not in it,
  including `.connor.jsonc` and `.connor.md` edits. Commit first. When the main checkout
  has uncommitted `.connor.md` or `.connor.jsonc` changes at that time, the thread gets
  one notice at its first run that names the files (`Warning: the main checkout has
  uncommitted spec changes, …`), in `connor chat`, `connor tui` and the web UI.
- Tools, sandbox, checks and hooks run in the worktree. The chart, graph and code index
  use your main checkout.
- The turn-end gate and `connor_check` index the worktree itself. While its sources equal
  the main checkout's (the cache key is a hash of them), they read the main checkout's
  cached index instead of building one, and never write to it. After an edit, an index whose
  key changed is built in the worktree; a TypeScript project then needs its `node_modules`
  in the worktree, so
  set `scripts.setup` (for example `cd apps/frontend && npm ci`) or `copy`. Without it the
  gate pauses as unverified and says so.
- Connor never merges by itself. You merge the branch, open a pull request, or use
  "Apply to main checkout" (below): a preview, then only your confirm applies it.

See what a thread changed:

    $ connor chat --diff fae9095922ca
    connor/fae9095922ca vs 80f81b24f375: 1 file(s) changed
      crates/core/src/lib.rs
    diff --git a/crates/core/src/lib.rs b/crates/core/src/lib.rs
    ...

To work in the worktree yourself, use **Copy cd** (copies `cd <worktree folder>`) or
**Open in terminal** (macOS: opens the Terminal app there; elsewhere it copies the `cd`
command) in the web status strip's **Actions ▾** menu or on the thread's Fleet card. The server takes the
folder from the saved thread only (`GET`/`POST /api/agent/threads/{id}/terminal`); the
browser never runs a shell.

Take the work, then remove the worktree (the branch stays):

    git merge connor/fae9095922ca
    connor chat --remove-worktree fae9095922ca
    connor chat --remove-worktree fae9095922ca --force   # discard uncommitted changes

Or apply it from Connor, with a preview first ("Apply to main checkout"):

- Web UI: **Apply…** in the worktree row. `connor tui`: `/worktree apply [ff|merge|cherry-pick]`.
  The preview names the method, the branch tip and the main checkout's branch and HEAD,
  the commits and files it brings in, and the files a merge would conflict on (cherry-pick
  cannot predict conflicts). It writes nothing.
- Methods: fast-forward (only when the main branch has no commits the thread branch does
  not have; the default then), merge (a merge commit, `Merge branch 'connor/<id>'`; the
  default otherwise), cherry-pick (copies the commits; not for a branch with merge commits).
- Confirm: **Confirm apply** (web) or `/worktree apply confirm` (TUI). It applies only the
  preview you saw: when the branch tip or the main HEAD changed since, it is refused and you
  preview again. **Remove the worktree folder after** / `--remove` removes the folder when
  the apply worked and the worktree has no uncommitted changes; the branch stays.
- Refused: during a run on the thread (or while another process has it open), for a
  delegated thread (apply from its parent), when the main checkout has uncommitted changes
  (untracked files count, `.connor-state/` does not), a merge, cherry-pick, revert or rebase
  in progress, or no branch checked out, and when there is nothing to apply. Uncommitted
  changes in the worktree are never applied: commit them first.
- A conflict, or any other git failure, aborts the merge or cherry-pick: the main checkout
  keeps its HEAD and files, and the error names the conflicting files.
- Connor never applies by itself; an agent has no tool for it.

Work in place instead: `--no-worktree` (chat, tui) or `CONNOR_WORKTREES=off` for every
new thread.

### Setup and archive scripts, ports

A new worktree has no installed dependencies and none of your git-ignored files. The
root `.connor.jsonc` of your main checkout can fix that:

```jsonc
{
  "copy": [".env", "apps/frontend/.env.local"],
  "scripts": {
    "setup": "npm ci",
    "archive": ["sh", "-c", "docker compose down"],
    "run": { "dev": "npm run dev -- --port $CONNOR_PORT" },
    "timeoutSecs": 900
  }
}
```

- `copy`: repo-relative paths copied from the main checkout into the worktree (files,
  folders, links as links). A path that is missing, or that the worktree has already, is
  left out.
- `scripts.setup`: runs in the worktree once, before the thread's first model call (after
  `copy`). Its output shows in the thread as a notice. A failed setup is shown as failed
  in the thread (and as "setup failed" in the web UI's worktree row); the worktree is kept and the setup does not run again for it. Stop the
  run to stop the setup; it then runs again at the next run.
- `scripts.archive`: runs in the worktree before Connor removes it (remove worktree,
  delete thread). A failure is logged; the worktree is still removed.
- `scripts.run.<name>`: named actions, such as a dev server, that you start and stop.
  The web UI shows a Start/Stop button for each one below the worktree row, and the
  state button opens the end of its output (the last 64 KB). In `connor tui`: `/run`
  lists them, `/run <name>` starts one, `/run <name> output` shows its output, `/run
  <name> stop` stops it. Stop sends SIGTERM to the action's process group, then SIGKILL
  after 5 s. Actions have no time limit; they stop when the worktree is removed and when
  Connor quits. HTTP API: `GET /api/agent/threads/{id}/run`, `POST
  /api/agent/threads/{id}/run/{name}` with `{"action":"start"}` or `{"action":"stop"}`.
- A string runs with `sh -c`; an array is an argv run without a shell. `setup` and
  `archive` have a time limit of `timeoutSecs` (default 900).
- Files that a script makes must be git-ignored (such as `node_modules`), or they count
  as uncommitted changes and removing the worktree needs `--force`.
- Your own `.connor/settings.local.jsonc` in the main checkout (git-ignored) may set
  `copy` and `scripts` too, for this machine only: its `copy` list replaces the shared
  one, each of its `scripts` fields (`setup`, `archive`, `timeoutSecs`) replaces the shared
  field, and `scripts.run.<name>` replaces the shared action of that name. The same rules
  apply: read from the main checkout only, never from the worktree, and nothing runs
  until the repo is trusted. Agent commands cannot write this file (sandbox), and an
  agent's file write to it asks for your approval.

Scripts and the agent's commands in a worktree get these variables:

| Variable | Value |
| --- | --- |
| `CONNOR_WORKTREE_PATH` | the worktree folder |
| `CONNOR_ROOT_PATH` | the main checkout |
| `CONNOR_THREAD_ID` | the thread that owns the worktree |
| `CONNOR_PORT` | first of 10 ports, `CONNOR_PORT` to `CONNOR_PORT+9` |

Each live worktree has its own block of 10 ports in 20000–29999; blocks never overlap.
Removing the worktree frees its block. Connor does not check that the ports are free on
the machine.

Security: scripts run without the OS sandbox, like hooks and checks, so they run only
in a trusted repo; in an untrusted repo the thread shows why setup did not run. Connor
reads `copy` and `scripts` from the main checkout, never from the worktree: the agent
can write in its worktree, and a script it wrote there must not run unsandboxed. The
sandbox still blocks the agent from reading a copied `.env`.

HTTP API: `GET /api/agent/threads/{id}/diff`, `POST /api/agent/threads/{id}/worktree`
with `{"action":"remove"}`. `GET /api/agent/threads/{id}/apply?method=<fast-forward|merge|cherry-pick>`
gives the apply preview; `POST /api/agent/threads/{id}/apply` with `{"method", "tip",
"target", "removeWorktree"}` (`tip` and `target` from the preview) applies it (409 when
refused or on a conflict). `GET /api/agent/threads/{id}/compare` gives the components
and declared dependencies (`uses`) the worktree added or removed against its base commit,
uncommitted changes included (same shape as `GET /api/graph/compare`); a thread with no
worktree, or a removed one, is a 400. The chart's thread overlay draws it.

Archive and delete threads (TUI and web):

- `/archive` sets a flag in the thread's header: thread lists and pickers hide it (the open
  thread stays listed). Nothing else changes. `/archive off` shows it again; `/archive
  show` lists archived threads too.
- `/delete [--force]` asks first, then deletes the thread log and removes its worktree
  folder. The branch stays (`git merge` it or `git branch -D` it). It refuses uncommitted
  changes in the worktree unless `--force`, and a delegated thread (it shares its parent's
  worktree). Deleting a parent deletes its delegated threads too. Forks keep their own
  logs and worktrees.

## Issues and pull requests (GitHub)

Connor uses the GitHub CLI `gh` (on `PATH`, or the path in `CONNOR_GH`; sign in with
`gh auth login`). Every call is one REST request (`gh api`); Connor never uses GraphQL
and never merges.

Start a thread from an issue or a pull request:

- `connor chat --issue 123` (also `#123`, `owner/repo#123` or a GitHub URL). The goal is
  `#123 <title>` and the issue text is the first message. With a message, the issue
  text is a `[context]` note of that message.
- `/issue 123` in `connor tui` or the web UI, or `POST /api/agent/threads` with
  `{"scope": ".", "issue": "123"}`: the issue text is a `[context]` note of your next
  message.
- The worktree branch is `connor/123-<title-slug>` (`-<id>` is added when the name is
  taken). A pull request's worktree starts from its head commit, fetched from GitHub.

Open a pull request (web UI: **Draft PR…** in the Agent status strip's **Actions ▾** menu):

1. Connor drafts the title (the issue title, else the goal), the body (goal,
   `Closes #123`, commits, changed files), the branch to push to and the base (the
   repo's default branch). Nothing is pushed yet. You can edit every field.
2. **Push and open PR** commits the uncommitted changes when you ask (the title is the
   message), pushes the branch to `origin` and opens the pull request. For a thread with
   a pull request, **Push** only pushes to its branch. Refused in an untrusted repo (a
   push runs the repo's git hooks) and during a run.

**Checks** shows the pull request's state, the check runs of its head commit, review
comment threads whose last comment is not by the pull request author, and blockers
(failed checks, those comments, open todos, merge conflicts). A failed check has
**Fix**: it puts a prompt with the end of the job log (GitHub Actions) or the check
summary in the composer. A comment has **Answer**: a prompt with the comment. The REST
API has no "resolved" flag for review threads, so an answered thread counts as done.

HTTP API: `GET /api/agent/threads/{id}/forge` (links),
`GET /api/agent/threads/{id}/pr/draft`, `POST /api/agent/threads/{id}/pr` with
`{"title","body","branch","base","commit"}`, `GET /api/agent/threads/{id}/pr/checks`,
`GET /api/agent/threads/{id}/pr/checks/{check}/prompt`. Links are saved in
`.connor-state/forge/<thread>.json`.

## Forks

A fork copies a thread up to a finished reply and continues from there on a new branch.
It branches from the source branch tip; uncommitted changes in the source worktree are
not carried over.

- Web UI: the fork button on the thread, or "⑂ Fork from here" on a reply. You can pick a
  provider and model for the fork.
- TUI: `f` forks after the last finished reply.
- API: `POST /api/agent/threads/{id}/fork`.

## Sub-agents (`delegate`)

The model can call `delegate { component, task }` to hand a task to a child thread scoped
to a component folder strictly inside its own scope.

- The child is a saved thread with `parent` set to the caller. It uses the caller's
  provider, model and worktree, and has its own limit of 20 steps.
- The caller gets the child's last message and one summary line (outcome, model calls,
  files written), not its transcript.
- While the child runs, the caller's stream gets `delegate_progress` events: the child's
  model calls so far, its run phase, the tool it runs now and its todo count
  (`{"type": "delegate_progress", "tool_call_id", "child_thread", "component",
  "progress": {"steps", "phase", "tool", "todos_done", "todos_total"}}`). The Web UI's
  Agent panel and `connor tui` show them as one live status line (`⇢ a/c (thread …):
  step 3 · read_file · todo 2/5`). They are for display only: not saved, and never sent
  to the caller's model. The child's messages and tool output stay in the child thread.
- An approval in the child pauses the caller; your answer resumes the child. The answer
  applies only while the child still asks the same thing. When you answered in the child
  and it moved on to another request, the caller shows the new request instead.
- Several `delegate` calls in a row whose components do not overlap (neither is the other
  or inside it) run at the same time in the shared worktree; each child still writes only
  inside its own component without asking. Overlapping components run one after the
  other. Results reach the model in call order; `delegated` and `delegate_progress`
  events carry `tool_call_id` and `child_thread`, so each line names its child.
- When some of those children ask for approval, the others run on to their end or their
  own request. The caller asks for the first request in call order; the results of the
  later calls and the children still waiting are kept in its pending state (they survive a
  restart). After your answer the caller asks each waiting child's current request in
  turn (or takes its result when you answered in the child itself).
- Limits: depth 2, and 3 `delegate` calls per user turn (so at most 3 children at once).
  CLI threads get the same tool over MCP under `connor serve` (see "CLI instances").
  The per-turn limit is fixed, not a setting: a repo's `.connor.jsonc` could otherwise
  raise how many children write in your worktree at once.
- For a component outside the scope, the model must use `request_change`.

## Lead threads (`spawn_thread`, #657)

A lead thread starts other threads and follows them. It is the in-app form of
`connor thread new/list/read/wait`.

- Opt-in: the header flag `orchestrate`. Only the user sets it, when the thread is made:
  the web New thread dialog's "Lead thread" switch, `/orchestrate [goal]` in the web
  composer or `connor tui` (a new lead in the current scope), `POST /api/agent/threads {"orchestrate":
  true}` or `connor thread new --orchestrate`. No tool, repo file or setting sets or
  changes it. Only a root thread (no `parent`) is a lead.
- Host: `connor serve` and `connor tui`. A child's run must outlive the lead's tool
  call, so the frontend passes a host to the runner (`AgentRunner::threads`, the
  `ThreadHost` trait in `agent/thread_host.rs`, implemented by `routes/thread_host.rs`
  and by the TUI's `tui/host.rs`). `connor chat` and `connor acp` have no host and do not
  offer the tools. A lead on a CLI instance gets them under `connor serve` only, over
  its turn's MCP server (#783, see "CLI leads" below).
- In `connor tui` the children run in the terminal's process, on its runtime, each
  holding its thread's writer lock while it runs (no other process runs it meanwhile, and
  the terminal cannot open it until it stops). The thread list, `/fleet` and
  `list_threads` show them `working` (with their stall time). New worktrees follow
  `--no-worktree`. `/fleet` lists a lead's children with their requests: `a` / `d` on a
  child answers its request in the background (the open thread and the lead's run,
  for example its `wait_threads`, are not touched); `s` on a lead asks to confirm, and a
  second `s` stops its children that run in this terminal ("Stop children"); `r` on a
  lead with an interrupted wait resumes it. Quitting stops the children (each saves
  when it stops) and waits for them before the terminal ends; a killed terminal leaves
  them as a `connor serve` restart does (see Restart).
- Tools (`agent/runner_threads.rs`):
  - `spawn_thread { component, goal, prompt, provider?, model? }`: makes a saved thread
    (`parent` = the lead, `spawned_by_call` = the call id) on a component folder (with
    `.connor.jsonc`) inside the lead's scope or equal to it. It gets its own worktree and
    branch `connor/<id>` from the lead's branch tip (uncommitted lead changes are not
    carried, as for a fork), the lead's provider, model and effort, and `orchestrate` off.
    `provider` (an API provider or instance `<provider>:<id>`, or a CLI instance
    `cli:<id>`, #783) and `model` pick another model for the child; an unset one keeps
    the lead's (a new provider without `model` gets its first model; a CLI instance runs
    its own model). A value the managed settings lock is refused
    (`LayeredSettings::model_conflict`); an API provider needs a key, and a CLI child needs
    `connor serve` (`connor tui` refuses it) and counts toward the CLI run cap. Its run starts
    in the background with `prompt` as the first message, and the call returns the id and
    model at once. A replayed call (same call id) does not make a second child.
    `from: <child id>` (#782, dependent work): the worktree branches from that child's
    branch tip instead of the lead's (the child's uncommitted changes are not carried, so
    tell it to commit). Refused while that child works or waits for approval (its tip
    would move), for a thread this lead did not start, and for a child with no branch.
    `plan: true` (#782): a read-only child, for research or review. Its thread starts in
    plan mode and stays in it (`plan_locked` in its state record): every run turns plan
    mode back on, the model has no way out, and the user's `/plan off` (`POST …/plan`, the
    TUI) is refused; fork it to change files. It still gets its own worktree. It writes
    nothing, so it does not count for the no-overlap rule (as the new child or as an
    active one); it does count toward the 5 working children and the cost cap.
    `list_threads` marks it `read-only`.
  - `thread_options {}` (#782): what `spawn_thread` accepts now: the lead's own
    model (the default), each provider and API instance with a key and its models (the
    short list `/model` shows; a managed `model.name` lock shows only that model), the
    ones refused and why (a managed lock via `LayeredSettings::model_conflict_in`, no
    key; CLI instances when the host runs none or the CLI run cap is reached), the working
    children left of 5, the spend against `threads.costCap` (or "cost cap reached") and
    the CLI runs used of `threads.cliRuns`. Keys come from the host's model pool
    (`ThreadHost::pool`). Read-only; runs in plan mode.
  - `list_threads {}`: the lead's children: status, stall time, scope, branch, label,
    tokens, cost estimate, model calls, files written, and what a blocked child waits for.
  - `read_thread { id, last? }`: the child's last `last` replies (default 1, at most 5; up
    to 8 KB), its `checks` results and the turn-end gate, and the files it wrote. Never
    the transcript. The text is marked as data from another agent.
  - `wait_threads { ids?, until: any|all, timeout_secs }`: waits inside the call until
    the threads stop working (done, error, blocked or idle), on the same signal as
    `GET /api/agent/attention/events` (a run here starts or ends, a thread is seen) and
    every 5 s. `ids` default: the working children. `timeout_secs` is at most 900
    (`STALL_AFTER_TOOL`, so a waiting lead is not flagged stalled). No model call is made
    while it waits; a cancel of the lead ends the wait at once. While it waits, the run
    sends `threads_waiting { tool_call_id, threads }` (display only, not saved): the web
    Agent panel and `connor tui` show "waiting on N threads" until the call's result.
    The wait is saved in the lead (`parked_wait` in its state record: the call id, the
    thread ids, `until`, the start and the deadline) and cleared when it ends; see
    Restart.
  - `prompt_thread { id, prompt }`: a follow-up message to a child that is done, idle or
    ended with an error; its run starts in the background (`ThreadHost::prompt`) and the
    call returns at once. A child that works or waits for the user's approval gets the
    message in its queue instead (#781, `ThreadHost::queue`, see [Message queue](#message-queue-781)):
    it starts as the child's next run when the current run ends done, and `wait_threads`
    sees that run. The lead still cannot answer a request (only `POST …/decision` does).
    Refused for an archived child and for a thread the lead did not start. The child's
    header keeps the call id (`prompted_by_call`, saved before its run starts) and a
    queued message keeps it too, so a replayed call (same call id) sends or queues
    nothing twice. A queued prompt counts toward the 10 calls per turn and is checked
    against the cost cap when it is queued.
  - `stop_thread { id, reason? }` (#779): stops a working child the lead started, through
    `ThreadHost::cancel`: the same path as the user's Stop (`POST …/cancel` in `connor
    serve`, the child's `RunCancel` in `connor tui`), so the child's run ends `cancelled`
    and a `wait_threads` on it returns. The call waits (at most 30 s) until the run ended
    and saved, then adds a `[context]` note `stopped by lead[: reason]` to the child's
    next turn; `list_threads` and `read_thread` show it ("stopped by lead: …") until the
    child runs again, and the child's next run reads it. Refused for a thread the lead
    did not start (the user's, another lead's) and for a blocked child ("waiting for the
    user's approval …; ask the user"): its request stays the user's. A child that is not
    working is left as it is ("nothing to stop"), so a replayed call changes nothing. It
    does not count toward the 10 calls per turn.
- Limits (constants, not settings): 5 children working or waiting for approval at once
  per lead (`prompt_thread` too: the child it runs counts); 10 `spawn_thread` and
  `prompt_thread` calls together per user turn; depth 1 (a child is never a lead; it
  keeps `delegate` with its own limits). A new child must not overlap an active child
  (not idle or archived): neither may be the other or inside it (`.` holds all). A
  prompted child must not overlap another active child either.
- Cost cap: the children of one lead may spend `threads.costCap` USD together (default
  10; `off` = no cap), estimated from their tokens as in "Usage and cost" (archived
  children count; a child whose model has no price counts 0). Once they reach it,
  `spawn_thread` and `prompt_thread` are refused with the spent sum and the cap; running
  children go on. `list_threads` ends with the spent sum and the cap. It is a user-level
  key (`~/.connor/settings.jsonc`, managed file or `CONNOR_THREADS_COST_CAP`): a repo
  file cannot set it, so a repo cannot raise it.
- CLI run cap (#783): a child on a CLI instance reports no tokens, so the cost cap cannot
  hold it. Instead each run of such a child that the lead starts (`spawn_thread` or
  `prompt_thread`) counts, and one lead may start `threads.cliRuns` of them (default 10;
  `0` = no CLI children), on top of the 5-at-once and depth-1 limits. Once reached, a
  spawn or prompt of a CLI child is refused with the count and the cap; API children go
  on. The count is kept in `.connor-state/threads/<lead>.cli_runs.json` (a restart does
  not reset it; a child that failed to start gives its run back). A prompt queued on a working or blocked CLI child (#781) counts when it is queued, even if the queue later drops it. Runs the user starts in
  the child do not count. Like the cost cap it is a user-level key
  (`~/.connor/settings.jsonc`, managed file or `CONNOR_THREADS_CLI_RUNS`); no repo file
  sets it.
- CLI leads (#783): a lead on a CLI instance (`provider` `cli:<id>`, `orchestrate` set by
  the user) gets the six tools under `connor serve` from its turn's MCP server (see
  "CLI instances": `delegate` over MCP), beside `delegate`. The implementation is the one
  of API leads (`LeadCall` in `agent/runner_threads.rs`): the same checks, limits, cost
  cap and CLI run cap; its children default to the lead's CLI instance. In plan mode
  the permission gate refuses the lead tools (see [Plan mode](#plan-mode)). `wait_threads` waits inside the MCP call (the adapter's own MCP
  timeout may end it sooner; pass a shorter `timeout_secs`); a stopped turn or a
  cancelled call ends it. Approvals stay with the user as above: no MCP tool approves,
  denies or grants. After a restart nothing runs by itself: the adapter process and its
  call are gone, the threads of an open wait are kept in
  `.connor-state/threads/<id>.lead_wait.json`, and the lead's next turn (only when the
  user sends one) starts with a note that the wait was interrupted. `connor tui` offers no
  tools to a CLI lead and runs no CLI children.
- Approvals: a child is a normal thread. Its requests go to the user: attention state
  `blocked`, a notification, the Fleet board (the child sits under its lead), and
  `connor thread approve`. A blocked child does not mark the lead blocked, and the lead
  runs on. The lead has no approve, deny or grant tool, and "allow always" grants are per
  thread. `list_threads`, `read_thread` and `wait_threads` show a blocked child and its
  request, so the lead can tell the user what to approve.
- Plan mode: `list_threads`, `read_thread`, `wait_threads`, `thread_options` and
  `stop_thread` (#779: stopping a child's run changes no file) run; `prompt_thread` is
  refused, and `spawn_thread` runs only with `plan: true` (it never widens: a lead in
  plan mode starts only read-only children).
- Stop: Stop on the lead stops only the lead. The Fleet card of a lead with working
  children has "Stop children": after the user confirms, it cancels each working child
  the lead spawned (`POST …/cancel`); blocked children keep their requests, and the lead
  runs on. A lead that has no card (idle, archived or not listed) but has working
  children gets a line above the cards ("Lead <title> (<state>) · N working threads")
  with the same "Stop children". "Stop lead and children" (#779) is a separate action:
  on the Fleet card of a working lead and as "Stop all" beside Stop in the web Agent
  panel of a running lead, each after a confirm, and `S` twice on the lead in `connor
  tui` `/fleet`. It stops the lead's run first (so it starts no child meanwhile), then
  each working child it spawned (`POST /api/agent/threads/{id}/cancel-tree` →
  `{cancelled, children}`; blocked children keep their requests).
- Connor never merges a child. Each child's branch reaches main only through the user
  ("Apply to main checkout", `git merge`, or a pull request).
- Restart: children are saved threads; their runs end with `connor serve` (or the
  `connor tui` that ran them), and nothing
  resumes by itself: no model call is made until the user acts. A lead whose run stopped
  inside `wait_threads` (its saved wait still has no result) shows an interrupted wait:
  `interrupted_wait` on its thread row (`GET /api/agent/threads`; thread lists say
  "interrupted wait"), a Fleet card with "Interrupted wait … Resume?" and a Resume
  button, and in the web Agent panel the `interruptedWait { threads, remainingSecs }` of
  the thread view as an "Interrupted wait — Resume?" banner. Resume (`POST
  /api/agent/threads/{id}/start {"resume_wait": {}}`, `AgentRunner::resume_wait`, run
  event `resume_wait`) waits again on the same threads until the saved deadline (one
  that passed ends the wait at once), and the model then goes on as after any
  `wait_threads`. The other calls of that step get the "interrupted" result and never run
  again, so no spawn or prompt is repeated. A new message instead of Resume answers the
  wait "interrupted" and drops it, like any other open call. In `connor tui`, opening
  such a lead says "Interrupted wait", `/fleet` lists it ("interrupted wait — r resumes
  it"), and `r` there is its Resume (`AgentRunner::resume_wait`).
- Wake on child done (#780, `agent/threads/wake.rs`, `LeadWake`): a per-lead switch,
  off by default, saved on the thread (header `wake_on_child_done`, so it survives a
  restart). Only the user sets it: `/wake on|off` (`/wake` shows it) in the web Agent
  panel and `connor tui`, the Fleet card of a lead ("Wake on child done: on/off"), or
  `POST /api/agent/threads/{id}/wake {"on": true}` (refused for a thread that is not a
  lead; allowed during a run). No tool sets it. When it is on and a spawned child of the
  lead ends (done, at the step limit, error or stopped; an approval pause or a hook block
  is not an end), the process that ran the child adds one line to the lead's queue
  ([Message queue](#message-queue-781)): "- thread `<id>` (<title or goal>): done |
  stopped | error: <first line>", under a "[wake on child done] …" head. The queue has at
  most one wake item (`QueuedFrom::Wake`, shown as "wake: N threads ended"); a note that
  comes while it waits joins it. After 2 s (`LeadWake::SETTLE`, so children that end
  close together give one run) the wake item starts as a lead run when the lead has no
  run, no request waits for the user's approval, it has no interrupted wait, the wake
  item is first in the queue (no kept message waits before it) and the children's cost
  cap is not reached (`LeadWake::ready`). A lead that runs takes the note when its run
  ends done, like any queued message; once the cap is reached a wake item does not start
  there either. So there is one wake run at a time per lead, and the lead holds no run
  open while it waits. Otherwise the note waits in the lead's queue for the user (Send
  now, `/queue send`, or drop it). After a restart the switch stays, but nothing fires
  by itself: a note kept over the restart waits for the user, as an interrupted wait
  waits for Resume (#746). Turning the switch on starts a note that already waits, when
  the lead is ready. In `connor tui` the wake run starts when the lead is the open
  thread; for another lead the note waits in its queue. Under `connor serve` a lead on a
  CLI instance (#783) wakes the same way: its wake run is a message to its CLI agent.
- Later (#657): a wait that holds no run slot while it waits.

## Scheduled runs (#784)

User timers only. The user adds, edits, pauses and deletes schedules; nothing else
makes one: no agent tool (the `toolbox` spec says `never apps/backend/src/agent/schedules`),
no repo file, no webhook.

- Where: the web Settings page (Schedules), `connor tui` `/schedule`
  (`/schedule add <name> | <timer> | <prompt>` for the open thread's scope,
  `/schedule edit <id|name> name|timer|scope|prompt <value>`, `/schedule pause|resume|rm <id|name>`),
  and `connor schedule add|list|edit|pause|resume|rm` (`--name`, `--timer`, `--scope`,
  `--provider`, `--model`, then the prompt; `list --json`). The API is
  `GET|POST /api/schedules`, `PUT|DELETE /api/schedules/{id}` and
  `POST /api/schedules/{id}/pause {"paused"}`.
- A schedule: a unique name, a scope folder, a prompt, an optional provider and model
  (default: the server's; a `cli:` instance is refused, it reports no tokens), and a timer:
  `every <n>m|h` (15 minutes to one week), `daily HH:MM` or `weekly mon HH:MM`, in the local
  time zone of the machine that runs `connor serve`.
- Storage: `.connor-state/schedules.json` in the main checkout (git-ignored, this machine
  only; changes go through a file lock). Never a repo spec or settings file, so a repo
  cannot schedule model calls, and agent writes and sandboxed commands cannot write
  `.connor-state/`. Deleting a schedule keeps its threads and their mark.
- Runs: only while `connor serve` runs (it looks every 30 s); the CLI and the TUI only
  edit the list. Each due run starts a **new thread** (goal = the schedule's name, first
  message = the prompt, its own worktree when worktrees are on), like a thread the user
  starts. Its row has `scheduled: <name>`, and Fleet (web card, `/fleet` line) shows
  "scheduled". Approvals take the normal path (blocked state, notifications, Fleet).
- Missed runs are **skipped**: a due time more than 2 minutes late (the server was down,
  the machine slept) does not run; the schedule counts it in `missed` and notes
  "missed" as its last outcome. The next time counts from now, so a restart never makes
  a burst, and a start-up never calls a model for a past due time.
- No overlap: a schedule whose last run still works or waits for the user skips the due time.
- Cost cap: the user's `threads.costCap` (USD, default 10, `off`; see Lead threads) also
  holds scheduled runs: once the threads that schedules started in the last 24 hours spent
  it (estimated; a model with no price counts 0), every due run is skipped with
  "cost cap reached".
- Pausing keeps the schedule; resuming counts the next time from then, so the times
  missed while paused never run. A changed timer also counts from now.
- Code: `agent/schedules` (timer, file, due rules; tests use a fixed clock,
  `ScheduleClock`) and `routes/schedule_api` (routes and the timer).

## Change requests

For a change in another component (a folder with `.connor.jsonc` outside the scope), the
agent calls `request_change { component, title, details }` instead of editing across the
boundary. It needs no approval and writes `.connor-state/requests/<id>.json`.

In `connor tui`, `/requests` lists them. In the web UI, the agent panel shows a requests button. Accept opens a new thread scoped
to that component, with the title as goal. Dismiss closes the request.

API: `GET /api/requests?status=open`, `POST /api/requests/{id}/accept`,
`POST /api/requests/{id}/dismiss`.

## Hooks

`hooks` in `.connor.jsonc` run commands on agent events, for threads scoped to that folder
or below (collected root first).

```jsonc
"hooks": [
  { "event": "pre_tool", "command": ["scripts/guard.sh"], "tools": ["write_file"], "timeoutSecs": 5 },
  { "event": "turn_end", "command": ["sh", "scripts/hooks/connor-check.sh"], "timeoutSecs": 300 }
]
```

| Event | When | Can |
| --- | --- | --- |
| `user_prompt_submit` | Before your message is sent | Block it, or add context |
| `pre_tool` | Before a tool call (`tools` filters by tool name) | Block it; the model sees the reason |
| `post_tool` | After a tool call | Add context to the result |
| `turn_end` | When the model ends its turn | Send it back to work with a reason |

The command is an argv, run from the repo root (the thread's worktree) without a shell.
Stdin is a JSON object with `event`, `threadId`, `scope`, `goal`, plus `prompt`
(user_prompt_submit), `tool` (pre/post_tool), `result` (post_tool) or `lastMessage`
(turn_end). Default timeout: 30 s.

- Exit 0: continue. Stdout may be `{"decision":"block","reason":"…"}`,
  `{"context":"…"}`, or plain text (added as context).
- Exit 2: block, with stderr as the reason.
- Any other failure is reported and does not block.

`scripts/hooks/connor-check.sh` in this repo is an opt-in `turn_end` hook that sends the
agent back when `connor check` has findings. It is not on by default because it is slow.

`/hooks` (TUI and web, `GET /api/agent/threads/{id}/hooks`) lists the thread's hooks with
the folder that lists each one and its last result: blocked, context, failed or ok, when,
and the first line of the text. The last result is kept in memory per process (the web
server and `connor tui` each have their own) and is keyed by event, command and tools.

## Component checks

`checks` in `.connor.jsonc` verify a component:

```jsonc
"checks": [{ "command": ["cargo", "test", "-q", "-p", "connor-cli"], "timeoutSecs": 300 }]
```

When a turn ends, Connor runs the checks of each component (deepest `.connor.jsonc`) that
the turn wrote into. A failure is shown to you and sent to the model as a `[check]` note in
its next request. It never blocks the turn. Default timeout: 300 s.

## Edit them in the web UI

**Settings** edits the agent keys of the root `.connor.jsonc` (`rules`, `prompt`, `hooks`,
`checks`, `mcp`); the **Inspector** of a component edits that component's, and lists what
it inherits from the folders above. A save writes only those five keys; comments and every
other key stay as they were. A folder without `.connor.jsonc` has no settings of its own.
API: `GET /api/agent-settings?folder=…`, `PUT /api/agent-settings {folder, settings}`.

## Prompt prefix and suffix

`prompt` in `.connor.jsonc` puts fixed text around the system prompt and around each of
your messages:

```jsonc
"prompt": {
  "systemPrefix": "You work on the core library.",
  "userSuffix": "Run the tests before you finish."
}
```

Fields: `systemPrefix`, `systemSuffix`, `userPrefix`, `userSuffix`. Values from the root
down to the scope are joined, root first. With the example above, the message "hello" is
sent as:

    hello

    Run the tests before you finish.

## Rules

Every model call gets, rebuilt each time:

- Connor's instructions;
- `AGENTS.md` (and similar rule files) of each folder from the root down to the scope;
- `rules` from each `.connor.jsonc` on that chain;
- the thread's goal.

Rules of folders below the scope are not loaded up front; the model loads them with
`load_rules` before it works there.

## Scope context pack (#724)

Each thread also gets a scope context pack in its system prompt, after the rules and
before the goal. The server builds it the same way for every start (chart, file tree,
`connor chat`, ACP), the first time it builds the thread's system prompt. The thread keeps
it, so the system prompt stays the same (and the prompt cache stays valid) while the thread
runs; a new scope (an "allow always" grant) gets a new pack. A repo with no `.connor.jsonc`
gets no pack.

| Section | What it holds | Token budget |
|---|---|---|
| `pack: about` | What the pack covers, the budgets, and the tools for the rest. | – |
| `pack: spec` | `.connor.jsonc` metadata and `.connor.md` of the scope and each parent, nearest first. | 3000 |
| `pack: children` | Title and one-liner of each direct child component. | 500 |
| `pack: edges` | Code edges in and out of the component that holds the scope, each with its first `file:line` and the count of references; `[not in spec]` marks an edge no `uses` declares, and a declared `uses` with no reference is listed. | 800 |
| `pack: public API` | Public items of that component (`connor api` rules): types and functions first, then members. | 600 |
| `pack: findings` | Findings of the check stages that need no index (metadata, intent). | 400 |

- Edges and API come from the code index already on disk (as `scip_query` without
  `refresh`): no indexer runs. With no index, the sections say so; a stale index is named.
  `cargo metadata` edges are not in the pack (`connor_check` has them).
- A section over its budget stops and says how much it left out and which tool reads the
  rest: `read_file`, `list_dir`, `scip_query` (`definitions`, `callers`, `references`) or
  `connor_check`.
- Never in the pack: secret paths (`.env*`), a spec file that points (symlink) outside the
  repo, a spec file over 256 KB, and the `.connor.jsonc` keys `rules` and `prompt` (in the
  system prompt already), `hooks`, `checks`, `mcp`, `scripts`, `copy` (commands,
  environments, secret paths), `factsHash`, `facts`, and any key whose name looks like a
  credential.
- Re-sent on change (#728): before each model call the runner reads a cheap digest of the
  pack's inputs (the `.connor.jsonc` and `.connor.md` of the scope and its parents, and the
  list of index files in `.connor-cache/scip`). When it differs, the pack is built again;
  when the new pack differs from the one last sent, the user turn about to be sent gets
  the note `[Connor] The scope context pack changed …`, as an AGENTS.md change does. The
  thread saves the digest of the pack text, so a thread reopened after a change gets the
  note too. Specs of other components (their `uses` into this one) are seen only when the
  code index changes.

## MCP servers

`mcp` in `.connor.jsonc` gives the agent the tools of stdio MCP servers:

```jsonc
"mcp": {
  "docs": { "command": ["docs-mcp"], "env": { "LOG": "warn" }, "tools": ["search"] }
}
```

- Collected from the root to the scope. A deeper folder replaces a server with the same name.
- Each server runs as a child process (argv, no shell, no OS sandbox) from the thread's
  root, and stays up for the thread while Connor runs.
- Tools reach the model as `mcp__<server>__<tool>`. `tools` is an allowlist; without it,
  all tools.
- Every call needs approval. "allow always" allows that tool for the thread.
- `pre_tool` and `post_tool` hooks apply.
- Start timeout 20 s (`startTimeoutSecs`), call timeout 60 s (`callTimeoutSecs`). A server
  that does not start is shown as a notice.
- In Zed (`connor acp`), MCP servers configured in the editor are ignored.
- `/mcp` shows each server's state: running (with its tools), starting, stopped (not
  started yet; servers start with the thread's first run in this process) or failed (with
  the last start error and the end of its stderr). `/mcp restart <name>` stops it and
  starts it again from the current config. API: `GET /api/agent/threads/{id}/mcp`,
  `POST /api/agent/threads/{id}/mcp/{name}/restart`.

## Compaction and handoff

Once a model call uses more tokens than `--compact-at` (default 150000; 0 = never),
Connor makes the context smaller before the next call, in two steps:

1. **Prune** (no model call). Connor shortens old tool results of the current turn,
   oldest first. The last 4 tool steps stay as they are. A result longer than 1500
   characters keeps its first and last 20 lines (600 characters at most each) with a
   `[… N lines / M chars pruned by Connor to save context …]` marker. Connor stops when
   the estimate is below 70% of `--compact-at`. You see "pruned N old tool results
   (X → Y chars)".
2. **Compact**, only if the estimate is still over `--compact-at`. Connor puts older
   history into a summary (in the system prompt, editable). The cut is at your latest
   prompt. If the current turn is the whole history (one prompt, many tool calls), the
   cut is at a finished tool step inside the turn: the last 4 steps stay, and the
   history then starts with a note "[Connor] Earlier steps of this turn were
   summarized; continue the task." that repeats your prompt verbatim.

`/compact` uses the same cut: at the latest prompt, else inside the turn. Pruned results
and the cut are saved: the thread log is append-only, so the state record keeps the
changed messages and Connor applies them on load.

## Reopening a thread

A thread opened again (TUI, web, `connor acp` `session/load`) shows what the live run
showed:

- Tokens: the footer and `/status` show the same numbers, from the thread log: `ctx` is
  the tokens of the last model call (input incl. cache + output), `tok` the sum of all
  calls.
- `!cmd`: the command and its `run_command` result. `@path`: one `attached: N files (…)`
  line (and `not attached: …` for binary or too large files) instead of the `[context]
  [file …]` notes. `[hook]` and `[check]` notes are not shown; the hook and check lines
  are.
- Notice lines: each run event the frontends show as a line (notices, compaction,
  pruning, scope widened, hooks, checks, delegation, step limit, max tokens, refusal) is a
  `notice` record in the log with the number of messages before it, and shows at that
  place. The TUI also logs its `error: …` and `stopped: …` lines. Notices of compacted
  messages are dropped with them. Logs from before these records load without notices.

In `connor tui`:

| Command | Does |
| --- | --- |
| `/compact` | Compact now. |
| `/summary` | Print the summary. |
| `/handoff` | Start a new thread with the same scope and goal, seeded with the summary, and switch to it. |

The web UI has "Compact history" and a handoff action in the agent panel, and a Context
view where you can read and edit the summary.

Attached images go to the summarizer as `[image: name, W×H]` only (no bytes).

## Images

A user message can carry images (web paste or drop, TUI `@image.png`, ACP image blocks;
see [Images](interfaces.md#images)). Limits: PNG, JPEG, GIF or WebP, ≤ 5 MB each, ≤ 8
per message. Connor saves each image as `.connor-state/attachments/<thread>/<sha256>.<ext>`
in the main tree and keeps only the reference in the thread log, so the log stays small
and readable. Before each model call Connor reads the files into the request: Anthropic
`image` blocks (base64), OpenAI / OpenRouter `input_image` (`data:` URL). A fork keeps
the references, so it shows the same images. Images go to Anthropic, OpenAI and
OpenRouter; a provider error about images (e.g. a model without vision) is reported as
`model … did not accept the attached image(s)`.

## Context preview

Before you send, see exactly what the model gets:

- `connor chat` prints a line when the thread opens:

      ≡ context ~225 tokens: instructions 119, AGENTS.md 412, ...

- Web UI: **Inspect prompt…** in the thread's **Actions ▾** menu opens a center view with tabs Message (the message
  as sent, with prefix and suffix), System (each part with a token estimate),
  Pack (the scope context pack: its sections, their sizes, and its full text),
  Prefix/suffix, Rules, Tools (each tool definition sent with every call: name, description,
  input schema and its token estimate; MCP tools are added once their servers start), History, and Model (the model picker and provider keys).
- TUI: `c` opens the context view; pack sections are marked `(scope pack)` and the pack
  text follows the parts.
- API: `POST /api/agent/threads/{id}/preview` with `{"text":"…"}`.
- Before Start (#728): the "Agent with this selection" dialog (new thread), the New thread
  dialog, and **Context for this component** (chart node menu, and the file tree's
  right-click menu, which also has **New thread here…**) show what a thread on that scope
  gets: the system prompt with its parts, the rules and the scope pack. No thread is made.
  API: `POST /api/agent/preview` with `{"scope":"…","text":"…"}`.
- The center view's bar names it: "Context for <scope>".

### Turn parts off, pin files (#728)

In the System, Pack and Rules views each rule part (AGENTS.md files, the
prefix and suffix, component statements) and each pack section has an **On/Off** switch
for this thread. **Pinned files** (System view) adds a repo file to the system prompt, after
the pack: at most 8 files of up to 16 KB; never a `.env*`, `.git` or outside path. The
pinned text is the file as it was when pinned, so the system prompt (and the prompt cache)
changes only when you change a switch or a pin. The instructions, plan mode, goal and
summary cannot be turned off. A part turned off is listed with `off` and its size, and is
not counted in the totals. Saved on the thread (`prompt_parts` in the state record). API:
`PUT /api/agent/threads/{id}/prompt-parts` with `{"off":[sources],"pins":[paths]}`; the
thread view has `promptParts {off, pins}`.

**Pin by drag**: drag a file-tree row, or the glyph of a chart card, onto the thread's
composer. A file pins that file; a component folder pins its `.connor.md`. The same limits
apply (`api/pinDrag.ts`, drag type `application/x-connor-pin`).

### Context across fork, compact and handoff (#728)

- **Fork**, and a fresh thread from the thread menu (`POST …/handoff`), keep the switches
  and pins (`AgentThread::carry_context_from`). They keep the pack only when the scope stays; a
  fork on another scope builds its own pack.
- **Compact** summarises only the messages. The summary prompt says the system prompt
  (rules, pack, pins) stays and must not be repeated.
- **Handoff** to an API model: the pack and pins stay in the system prompt. To a CLI
  instance: the first prompt of its new session gets the pack sections that are on and the
  pinned files as they are (not summarised), within a quarter of the handoff budget.
- An accepted **change request** (`request_change`) starts a thread on the target
  component, so its pack has the target's spec. The `[context]` note adds the code edges
  between the requester's component and the target, both ways, with one `file:line` each,
  from the index on disk (`ScopePack::boundary`; no indexer runs).

### Save lessons, measure use (#728)

- **Save lessons to .connor.md…** (thread **Actions ▾** menu) puts a message in the composer that
  asks the agent to add what the thread learned as prose under `## Lessons` in the
  component's `.connor.md`, without changing the ```` ```connor ```` block. You send it. The
  write is a spec write, so it waits for your approval with the spec diff
  (Tightens/Weakens). Nothing is written without it. Only on demand.
- **Context use**: each thread records `context_use` (saved in the state record; the
  thread view's `contextUse {tools, pack}`): tool calls per tool, and per pack section the
  tool calls whose input names a path, `file:line` file, `Type::member` or type-like name
  that the section lists (the scope folder and its parents do not count). It is an
  estimate, shown under "Used in this thread" in the Pack view, to tune the budgets. No
  budget changes on its own.

## Decision log

Each decision you make on a suggestion (approve or reject an inferred edge, a review
answer, allow once / allow always / deny) appends one JSON line to
`.connor-state/feedback/decisions.jsonl`. It stays local and holds no file contents, tool
output or secrets. Read it with `/feedback` (counts by source and decision, and the last
20 records) or `GET /api/feedback?limit=N`. Turn it off with `CONNOR_FEEDBACK=off`.

## Goal and title

`/goal` shows the thread's goal; `/goal <text>` changes it. The model gets the new goal
from its next call. `/rename <title>` gives the thread a title for thread lists and trees
(title, else goal, else the first message); the model does not see it, and `/rename -`
removes it. Both append a header record to the thread log; the last one wins. API:
`POST /api/agent/threads/{id}/goal {goal}`, `POST /api/agent/threads/{id}/title {title}`.

## Settings

Some `CONNOR_*` variables can also be set in files. Each key takes its value from the
first source that sets it, highest first:

1. managed `~/.connor/settings.managed.jsonc`. A key here is locked: the sources below
   and the `--provider` / `--model` / `--effort` flags cannot change it;
2. the `CONNOR_*` variable;
3. repo-local `.connor/settings.local.jsonc` (git-ignored, this machine only);
4. repo-shared `.connor.jsonc` at the repo root (committed);
5. user `~/.connor/settings.jsonc`;
6. the built-in default.

| Key | Variable | Default | In `.connor.jsonc` |
| --- | --- | --- | --- |
| `model.provider` | `CONNOR_PROVIDER` | `anthropic` (or `openai`, `openrouter`, an API instance `<provider>:<id>`, a CLI instance `cli:<id>`) | no |
| `model.name` | `CONNOR_MODEL` | the provider's default | no |
| `model.effort` | `CONNOR_EFFORT` | `high` | no |
| `model.fallback` | `CONNOR_FALLBACK` | `off` (see [Rate limits](#rate-limits-and-fallback)) | no |
| `notify` | `CONNOR_NOTIFY` | `on` (or `off`, `blocked`, `done`) | no |
| `notify.os` | `CONNOR_NOTIFY_OS` | `off` (`on`: macOS notifications from `connor serve`) | no |
| `worktrees` | `CONNOR_WORKTREES` | `on` | no |
| `feedback` | `CONNOR_FEEDBACK` | `on` | yes |
| `watch` | `CONNOR_WATCH` | `on` | yes |
| `index.skip` | `CONNOR_SKIP_INDEX` | none (`typescript`, `rust`, `python`, `go`, comma-separated: like `--skip-index`) | no, nor `.connor/settings.local.jsonc`: `~/.connor/settings.jsonc` only |
| `tools.fetch` | `CONNOR_FETCH_TOOLS` | `ask` (`on`: fetch the pinned indexers (rust-analyzer, scip-typescript, scip-python, scip-go) without asking; `off`: never ask) | no, nor `.connor/settings.local.jsonc`: `~/.connor/settings.jsonc` only |
| `permissions` | `CONNOR_PERMISSIONS` | `auto` (calls that need approval run without asking; `ask`: they stop and ask; see [Permissions](#permissions-auto-or-ask)) | no, nor `.connor/settings.local.jsonc`: `~/.connor/settings.jsonc` only; the `mode` of `~/.connor/permissions.jsonc` (web Settings → Permissions) comes after the variable and before `~/.connor/settings.jsonc` |
| `threads.costCap` | `CONNOR_THREADS_COST_CAP` | `10` (USD the children of one lead thread may spend, estimated; `off` = no cap; see "Lead threads") | no, nor `.connor/settings.local.jsonc`: `~/.connor/settings.jsonc` only |
| `threads.cliRuns` | `CONNOR_THREADS_CLI_RUNS` | `10` (runs of children on CLI instances one lead thread may start; `0` = none; see "Lead threads") | no, nor `.connor/settings.local.jsonc`: `~/.connor/settings.jsonc` only |

`model.provider` may name a provider instance from `~/.connor/providers.jsonc` (#669):
`openrouter:work` (an API instance, its own key only, with `model.name` or the provider's
first curated model) or `cli:claude-work` (a CLI instance). New threads with no provider
then start on it: the web UI's New thread (`GET /api/agent/models` `defaultProvider`),
`POST /api/agent/threads` without `provider`, `connor chat` without `--provider` /
`--instance`, and `connor tui` until `/model` picks another default. `--provider` still
picks a provider's own key. An instance that is not in the providers file (or has the
other kind) is an error that names the setting: the server logs it, `GET /api/agent/models`
gives it as `defaultError`, a new thread without a provider is refused with it, and
`connor chat` / `connor tui` stop with it; no other account is used instead. One-shot asks
that use the server's default model (chart asks without a chosen model) need an API model,
so with a CLI default they say so; `connor init --auto` says to use `--instance`. A managed
`model.provider` lock may name an instance too: other choices (flags, `/model`, the picker,
`connor chat --instance`) are refused unless they are that same label.

Keys are nested objects; `true` / `false` mean `on` / `off`. `notify` is a value, or an
object with `kinds` (the value) and `os`:

    // ~/.connor/settings.jsonc
    { "model": { "provider": "openrouter", "name": "openai/gpt-5-nano" }, "notify": false }

    // .connor/settings.local.jsonc
    { "notify": { "kinds": "blocked", "os": true } }

A per-machine key ("no") in the committed `.connor.jsonc` is ignored. No setting runs repo
code, and only `permissions` (user-level sources only) changes what asks for approval: `hooks`, `mcp` and `checks` stay in `.connor.jsonc`
behind the repo trust gate; `scripts` and `copy` may also be in the main checkout's
`.connor/settings.local.jsonc` (see "Setup and archive scripts, ports"), behind the same
gate; `CONNOR_SANDBOX`, `CONNOR_TURN_GATE` and `CONNOR_TRUST_REPO` are variables only.
`connor init` adds `.connor/settings.local.jsonc` to `.gitignore`.

A locked model key also holds in the TUI (`/model`, `/effort`) and in the web UI: the model
picker shows each locked key with its reason and disables the choices it refuses, and
the API refuses another provider, model or effort (HTTP 400 with the reason). A managed, local or user file that is not valid
JSONC stops every `connor` command (exit 2).

`connor config show` prints each value; `--origin` adds the layer and file of each value
and each value it hides, with the reason (`overridden by local (…)`, `locked by managed
settings (…)`, `a per-machine key: …`).

### Usage and cost

Each thread sums the tokens of its model calls. The thread list (web thread picker,
`GET /api/agent/threads`: `usage`, `cost`), the web thread header, the `connor tui` status
line and `/status` show the tokens and an estimated cost in US dollars. `connor usage`
(and `threads` in `GET /api/usage`, shown on the Usage page) sums the saved threads per
provider instance and model; `connor usage --prices` prints the price table.

Costs are estimates, never a bill: they use the built-in list prices of the date in
`PRICES_AS_OF` (`apps/backend/src/llm/prices.rs`, now 2026-11-10), the thread's current
model for all its tokens, and no discounts, batch tiers or long-context surcharges.
OpenRouter models use the price of the model id after `vendor/`. A model without a price
shows `cost n/a`. CLI provider instances (`cli:<id>`) report no tokens, so their tokens and
cost are `n/a`, never a guess.

CLI quota windows (#669): a CLI instance row (`connor usage`, `GET /api/usage`
`threads.instances[].quota`, `GET /api/agent/models` `instances[].quota`,
`GET /api/agent/providers` `cliQuota`, web Settings → Providers) shows the last 5-hour and
weekly subscription windows its ACP adapter reported, as reported (`utilization`,
`status`, reset time, when Connor saw it), else `n/a`. Connor asks for nothing (no
session, no login): it keeps what a turn's `usage_update` `_meta` carried, per instance,
in `.connor-state/cli-quota/<id>.json`, so a value is as old as its `seen` time and
another repo's turns do not update it. What the adapters send (checked 2026-11-10):
`claude-agent-acp` forwards the Claude SDK's `rate_limit_info` under
`_meta["_claude/rateLimit"]` (`rateLimitType` `five_hour`, `seven_day`, per-model
`seven_day_*`, `utilization`, `resetsAt`, `status`), and only when the SDK emits one,
usually near a limit; `codex-acp` stores Codex's rate-limit snapshots but was not found to send them, and
`opencode acp` sends none, so Codex and OpenCode windows stay `n/a`. ACP itself has no
quota field (`usage_update` carries context tokens and cost only).

The `prices` key, in any settings file above (managed, local, shared or user; there is
no variable), sets the price of a model id in USD per million tokens; a higher file wins
per model, and `cacheRead` / `cacheWrite` default to `input`:

    // ~/.connor/settings.jsonc
    { "prices": { "gpt-5": { "input": 1.25, "output": 10, "cacheRead": 0.125 } } }

## Providers

The default model comes from the settings above: `CONNOR_PROVIDER`, `CONNOR_MODEL` and
`CONNOR_EFFORT`, or their keys in the settings files.

| `CONNOR_PROVIDER` | Key | Base URL (optional) | `CONNOR_MODEL` |
| --- | --- | --- | --- |
| `anthropic` (default) | `ANTHROPIC_API_KEY` | `ANTHROPIC_BASE_URL` | default `claude-opus-5-5` |
| `openai` | `OPENAI_API_KEY` | `OPENAI_BASE_URL` | required, e.g. `gpt-5` |
| `openrouter` | `OPENROUTER_API_KEY` | `OPENROUTER_BASE_URL` (default `https://openrouter.ai/api/v1`) | required, e.g. `anthropic/claude-sonnet-5-5` |

`CONNOR_EFFORT` sets the Anthropic effort (`low`, `medium`, `high`, `xhigh`, `max`;
default `high`). `connor chat` and `connor tui` read the same variables; `--provider`,
`--model` and `--effort` override them.

    export ANTHROPIC_API_KEY=...
    connor chat "Explain this repo"

    connor chat --provider openrouter --model openai/gpt-5-nano "Explain this repo"

Without `--model`, OpenAI and OpenRouter fail:

    error: invalid model settings: a model is required for the openrouter provider (use --model)

### `/login` keys

`/providers` lists each provider: where its key comes from (the environment variable, a
`/login` key, or none), its curated models, and which one has the default model. The
web model picker (the Providers page, also opened by the model chip; it picks for the open thread) asks for the provider first, each named with how
it bills (an API key per token, or a CLI instance's own login or subscription), so the same
model is not run through the wrong account by mistake (an API provider without a key is
listed too, off: selecting it says which variable to set, or to enter a key under
Providers); then it lists every model that
provider offers, from the provider's own `GET /models`, cached a day in
`.connor-state/model-catalog.json` (↻ fetches again; a failed fetch keeps the last list,
else the curated ids). API: `GET /api/agent/models/catalog[?refresh=true]`. A CLI instance's
models are read only on request: **Load models** (or ↻) starts its adapter once, opens a
session in the repo root, reads the session's model selector and stops the adapter; no
prompt is sent (`POST /api/agent/models/cli/{id}/refresh`, saved as `cli:<id>` in the same
file). A model picked from that list is kept on the thread and selected in each of its
sessions (the instance's `model` setting is the default; **CLI default** keeps the CLI's own).

`/login <provider>` sets an API key for the running Connor process only. The terminal UI
asks in a masked prompt; the web UI has a password field in Settings → Providers
(`POST /api/agent/providers/{provider}/key {key}`).

- The key is held in memory in the model client pool. It is never written to disk (not in
  the thread log, the input history or any state file), never logged, and never sent back:
  every answer says only where a key comes from. It is gone when Connor stops.
- It replaces the environment key of that provider. Threads use it from their next
  request; a thread on that provider can be created at once. When the default provider
  had no key at startup, a `/login` key for it makes the default model usable.
- `/logout <provider>` (`DELETE …/key`) forgets it. An environment key cannot be cleared
  from Connor: unset it and restart.
- The chart's structured asks (generate, expand, revise, propose edges, refresh stale
  descriptions, `/init`) get their client from the same pool on each ask, so they use the
  `/login` key of the default provider at once, and work when that provider had no key at
  startup.

OAuth sign-in is not offered: a key comes from the environment or `/login`.

### API instances (several accounts per provider)

An API instance is one more account of an API provider, for example a work and a personal
OpenRouter key. It runs on Connor's own agent loop like the provider itself. Instances are
in the same file as the CLI instances below, `~/.connor/providers.jsonc`:

    {
      "instances": {
        "work": {
          "driver": "openrouter-api",
          "displayName": "OpenRouter, work",
          "keyEnv": "OPENROUTER_WORK_KEY"
        },
        "personal": { "driver": "anthropic-api" }
      }
    }

- Drivers: `anthropic-api`, `openai-api`, `openrouter-api`. A thread names an instance
  `<provider>:<id>` (`openrouter:work`).
- Base URL: an optional `baseUrl` (`"baseUrl": "https://proxy.example/v1"`) is this
  instance's endpoint and wins over the provider's `*_BASE_URL` variable; without it the
  variable (or the provider default) applies as before. It must be an `http` or `https`
  URL with no user or password in it (the key stays in `keyEnv`); a bad value is refused
  without echoing it. Only the providers file sets it, and that file is user-level
  (`~/.connor/providers.jsonc` or `CONNOR_PROVIDERS`), never a repo file. `connor config
  show --origin` lists each API instance's base URL and its source, and
  `GET /api/agent/providers` returns it as `baseUrl` on the instance.
- The file never holds a key. `keyEnv` names the environment variable that holds the key
  (`A-Z`, `0-9`, `_`; a value that looks like a pasted key is refused without echoing it).
  Without `keyEnv`, only `/login openrouter:work` (memory only, as above) gives it a key.
  `env`, `command` and `mode` are for CLI drivers only.
- An instance uses only its own key. It never falls back to the provider's key, to
  another instance, or to the `/login` key of another account: without its key, a thread
  on it stops with "no key for openrouter:work; set OPENROUTER_WORK_KEY or use /login
  openrouter:work".
- Where it shows: `connor providers` and `/providers` list each instance and its key
  source; the web model picker and `/model` show an instance with a key as its own group
  of the provider's curated models (`/model openrouter:work/openai/gpt-5`, or a bare
  model id stays on the thread's instance); `POST /api/agent/threads`, `…/fork` and
  `…/model` take `"provider": "openrouter:work"`; Settings → Providers has a key field per
  instance (`POST /api/agent/providers/openrouter:work/key`). `connor chat --instance work
  --model <id> "…"` starts a thread on it; `--resume` keeps it, and `--provider` moves the
  thread back to the provider's own key.
- A thread can move between the provider and its instances at any time (same history;
  raw items replay to the same provider). Usage and cost (`connor usage`, the Usage page)
  count per instance: the instance column shows `openrouter:work`.
- A managed `model.provider` lock (for example `openrouter`) also refuses its instances.
- The server's default model (`model.provider`) is a provider, not an instance; `delegate`
  children run on the caller's instance.
- Rate limits count per instance (a limit on `openrouter:work` does not mark
  `openrouter`). An API instance is not a `model.fallback` target: nothing moves work to
  another account on its own.

### CLI instances (local use)

A CLI instance runs a vendor's own agent CLI on your own login, through its ACP adapter.
You install the CLI and sign in with the vendor's own flow; Connor finds it on `PATH`,
never bundles it, never signs in, and never reads, copies or stores credentials. The env
and `/login` API providers above stay as they are.

No file needed for the usual setup: with the default file, Connor lists `claude` (when
`claude` is on `PATH`), `codex` (`codex` or `codex-acp`) and `opencode` (`opencode`) with
each driver's defaults, unless the file configures an instance of that driver or with that
id. A file named with `CONNOR_PROVIDERS` is the whole list.

Claude Code and Codex speak ACP only through an adapter (OpenCode has its own). You do not
need Node or `npm install -g`: Connor pins both adapters like its indexers, installed by
the pinned Bun from a lockfile in this repo (`apps/backend/src/scip/bun_locks/`) without
their optional packages, so no copy of the vendor's CLI comes with them. The adapter is
found in this order: the instance's `command`; Connor's pinned adapter, bundled beside
`connor` (release archives carry `codex-acp`) or fetched into
`~/.connor/tools/<adapter>/<version>/`; then the first one on `PATH`. The version check
below applies to each of them.

- Fetch an adapter once with `connor tools install claude-agent-acp` (or `codex-acp`);
  `connor tools list` shows both. Nothing fetches by itself: until then the listed
  instance is unavailable with that command as the reason.
- `connor init` asks once per installed CLI whose adapter is missing (`[y/N]`; without a
  terminal it prints the command). With `tools.fetch: off`, or with no Bun build for the
  machine, it offers `npm install -g @agentclientprotocol/<adapter>` instead.
- `claude-agent-acp` is not in the release archives: its Claude Agent SDK is under
  Anthropic's terms, not an open-source license, so it comes from npm on your machine.
- The pinned `codex-acp` runs your own `codex` (Connor sets `CODEX_PATH`, unless the
  instance's `env` sets it), so `codex` must be on `PATH`. A `codex-acp` from `PATH` runs
  as before (with the Codex it installed).

Instances are in `~/.connor/providers.jsonc` (`CONNOR_PROVIDERS` names another file).
Each one is one account with its own config folder:

    {
      "instances": {
        "claude-work": {
          "driver": "claude-cli",
          "displayName": "Claude (CLI), work",
          "env": { "CLAUDE_CONFIG_DIR": "~/.claude-work" }
        },
        "codex-home": { "driver": "codex-cli", "env": { "CODEX_HOME": "~/.codex-home" } },
        "opencode": { "driver": "opencode-cli" }
      }
    }

| Driver | Adapter: Connor's pinned one, else first found on `PATH` | Oldest adapter | Also needs | Account folder | Pinned mode |
| --- | --- | --- | --- | --- | --- |
| `claude-cli` | pinned `claude-agent-acp` 0.103.0 (fetched on demand); `PATH`: `claude-agent-acp`, `claude-code-acp` | 0.103.0 (`@agentclientprotocol/claude-agent-acp`) | `claude` on `PATH` (passed as `CLAUDE_CODE_EXECUTABLE`) | `CLAUDE_CONFIG_DIR`, default `~/.claude` | `default` |
| `codex-cli` | pinned `codex-acp` 2.6.0 (bundled, or fetched on demand); `PATH`: `codex-acp` | 2.6.0 (`@agentclientprotocol/codex-acp`) | `auth.json` in the folder (`codex login`); with the pinned adapter, `codex` on `PATH` (passed as `CODEX_PATH`) | `CODEX_HOME`, default `~/.codex` | `read-only` |
| `opencode-cli` | `opencode acp` | 2.2.6 (`opencode upgrade`) | no saved "Always allow" approvals in the folder (below) | `XDG_DATA_HOME`, default yours (`~/.local/share`) | `build` (agent) |

- `command` (argv, no shell) replaces the adapter; `mode` replaces the pinned mode.
- Two instances of one driver cannot share a folder: one folder per account. `HOME` is
  never changed, and an `env` name that looks like a credential (`*KEY*`, `*TOKEN*`, …) is
  refused: set it in your own environment.
- Adapter version: Connor cannot pin the flags an adapter passes to the CLI, so it runs
  only adapters it was built against. The status check runs `<adapter> --version` (5 s
  limit, the answer kept per adapter file and modification time); an older version shows
  `<adapter> <found> is older than the supported <min>; update it`, and output without a
  version (or a timeout) shows `could not read the version`. The old `claude-code-acp`
  has no version flag and is always refused: install `claude-agent-acp`.
- `connor providers` lists the API providers, the API instances, and each CLI instance as
  available, or unavailable with the reason (adapter or CLI not found, adapter too old or
  its version unreadable, folder missing, Codex not signed in). It only looks up programs
  and folders and asks the adapter for its version: it starts no session and no login
  (it creates Connor's own OpenCode folder under `~/.connor`).
- A signed-out Claude CLI account shows as available until its first turn, which then
  fails with "Authentication required" (only that thread). Claude keeps its login in the
  keychain, so the status check cannot see it; Codex is detected from `auth.json` in
  `CODEX_HOME`. Sign in with `CLAUDE_CONFIG_DIR=<folder> claude`.
- `connor chat --instance <id> --scope <folder> "…"` starts a saved thread on the instance
  (`provider` `cli:<id>`, its own worktree like any thread; `--no-worktree` opts out) and
  runs one turn in its scope folder. `connor chat --resume <thread> "…"` runs the next
  turn in the agent's own session (`session/load`), also after a restart. `connor chat`
  and `connor tui` turns get no `delegate` (only `connor serve` does, see below). The thread log keeps the user and agent text;
  tool calls stay in the agent's session.
- One-shot structured asks (#671): `/review`, `/init`, `/bisect` (web and `connor tui`)
  on a CLI thread, chart Refresh stale with a CLI instance as the model (the queue's Model
  picker lists the available instances; the request sends it as `model`), and
  `connor init --auto --instance <id>` ask the instance with a read-only one-shot turn
  (`acp::client::CliOneShot`): a new session in an empty scratch folder (no repo files, no
  Connor MCP tools), every permission request refused (reads, writes, commands, fetches,
  other tools), and a 5 min limit (a timeout is an error and stops the adapter, never an
  answer). The agent's text is parsed as an API model's answer: one JSON object, its
  required keys checked, one repair ask. Tokens and cost are n/a.
- State reports: each turn reports `working` (with the agent's session id), `blocked`
  while a permission waits for you, and `idle` at the end, to
  `.connor-state/threads/<id>.cli.json`. Each report has a rising sequence number; a report
  not newer than the saved one is dropped. Thread lists (`connor tui`, the web UI, the
  attention queue) show `working` or `blocked` from it while the turn's process holds the
  thread's writer lock, so a crashed turn does not stay `working`.
- The session is put in the pinned mode, where the agent asks before every write and
  command. An adapter that reports no modes, does not offer the pinned one, or leaves it
  during the turn is stopped (fail closed). Each `session/request_permission` goes
  through Connor's scope check: reads inside the repo and edits inside the scope pass;
  other edits, commands, fetches and unknown tools ask you; a mode switch is refused. No
  answer denies, and "always" is sent to the agent as "once", so no standing rule in the
  CLI can skip the check.
- Web UI and `connor serve`: Settings → "CLI instances" (from `GET /api/agent/models`,
  `instances`) moves a thread to one (with history: see "History handoff" below);
  `POST /api/agent/threads` takes
  `"provider": "cli:<id>"` too. A message runs as a normal server run (`…/start`, events,
  cancel). A permission request of the CLI agent waits inside the run: the thread view
  shows it as `pending`, lists and the attention queue show the thread `blocked` (so
  notifications fire), and a decision on `…/start` or `…/decision` answers that run. Cancel
  denies a waiting request and sends `session/cancel`.
- `connor tui`: `/model cli:<id>` moves the open thread to the instance (a new agent
  session, seeded with the history handoff), or starts a new thread on it; `/model` lists the instances. A request of the
  CLI agent shows the usual permission prompt during the run; o / a / d answer it.
- What applies to a CLI turn: scope check and approvals (above), the write rules of
  Connor's own write tool (an edit of a `.connor.md`, `.connor.jsonc` or
  `connor-api.json` or `connor-wire.json` asks even inside the scope; a diff that changes a component's review
  fields is refused; a diff that changes a `holds` test asks), thread status and
  attention, notifications, cancel, worktrees, and the turn-end gate (with the evidence
  tests of the touched components) in part: new findings send the agent back once with
  the `[gate]` note; findings that remain are a notice, not a pause (the agent's session
  cannot wait once its turn ended). The gate's baseline runs before each turn while the
  gate is on. What does not apply: Connor's hooks (`user_prompt_submit`, `pre_tool`,
  `post_tool`, `turn_end`), component checks, plan mode, `!cmd`, `/compact`, images,
  and MCP servers from `.connor.jsonc` (the agent uses its own tools and
  config). An edit sent without a diff cannot be checked against `holds` tests.
- `delegate` on a CLI thread (#670, `connor serve` only): each turn gets one MCP server
  that offers only `delegate { component, task }`, passed in `session/new|load`
  `mcpServers` when the adapter takes HTTP MCP servers (`mcpCapabilities.http`; else a
  notice says the turn has no `delegate`). It listens on 127.0.0.1 on a free port for
  that turn only, and each request needs the turn's secret (`Authorization: Bearer …`,
  256 random bits); a request with a browser `Origin` is refused. The rules are those of
  API threads: a component inside the scope (not the scope itself), depth 2, 3 calls per
  turn, and a call whose component overlaps a running one waits for it. The child is a
  CLI thread under the caller (`delegated_by_call` `mcp-…`, same instance and worktree,
  cwd = the component folder) that runs on the server like any run: its permission
  requests show in Fleet and the attention list, and the MCP call blocks until the
  child's run ends, then returns its last message and the summary line. A 2 h timeout,
  a stopped turn or a cancelled call returns "delegation interrupted; open thread <id>",
  never an allow; the child keeps its own run. A restart loses the call with the adapter
  process: the waiting children are kept in `.connor-state/threads/<id>.delegating.json`,
  and the caller's next turn starts with the interrupted result.
  A lead on a CLI instance also gets the lead tools from this server (#783; see "Lead
  threads", "CLI leads").
  `connor acp` (Connor as an editor's agent) does not run CLI threads.
- Account fallback is opt-in only: see [Rate limits and fallback](#rate-limits-and-fallback).

#### OpenCode (`opencode-cli`)

Detected as instance `opencode` (above). It runs on your own OpenCode data folder
(`XDG_DATA_HOME`, default `~/.local/share`), so every model your OpenCode has logins for is
offered. That folder's database also keeps the approvals saved as "Always allow", and a
saved approval skips every ask, so the instance is unavailable while the folder holds
any: `connor init` offers to clear them (it asks first; a later "Always allow" clicked in
OpenCode makes the instance unavailable again until cleared). Connor counts the rows of
the `permission` table of each `opencode*.db` in the folder, read only, never the
credentials; a database it cannot read makes the instance unavailable. An "Always allow"
clicked in OpenCode during a Connor turn applies until the next turn's check. To keep
Connor apart from your OpenCode, set `XDG_DATA_HOME` in the instance's `env` (Connor
creates a folder under `~/.connor`; sign in there with
`XDG_DATA_HOME=<folder> opencode auth login`; `opencode auth export` does not copy logins
on OpenCode 2.2.6).

Model: `"model": "provider/model"` in the instance (as `opencode models` lists it) is
selected in each session; a model the session does not offer stops the turn. Without it,
Connor selects the first of your recent OpenCode models
(`$XDG_STATE_HOME/opencode/model.json`, default `~/.local/state`) that the session offers,
else OpenCode's own default (which can be a retired free model).

OpenCode has no approval mode: its agents (`build`, `plan`) are not permission policies,
its own defaults allow most tools, and its config can come from the checked repo. Connor
starts `opencode acp` with a policy it forces, so every tool goes through Connor's scope
check as above (checked on OpenCode 2.2.6, #632):

- `OPENCODE_DISABLE_PROJECT_CONFIG=1`: the repo's `opencode.json` and `.opencode/`
  (agents, plugins, commands) are not loaded, so the checked repo cannot loosen the policy.
- `OPENCODE_CONFIG_CONTENT`: `{"*": "ask", "subagent": "deny"}` globally and on the pinned
  agent. It merges after your global config, so a global `allow` (also one on the agent)
  loses. Subagents are denied: they run under their own agents' rules.
- `OPENCODE_DISABLE_AUTOUPDATE=1`: the version check holds only while the program stays.
- The session is pinned to the agent through ACP's `mode` config option; an agent switch
  stops the turn. Set `mode` to pin another agent (the policy follows it).
- No saved approvals in the data folder (above); Connor never sends "always". Shell
  commands the agent runs see the folder as `XDG_DATA_HOME`.
- These variables cannot be set in the instance's `env`. Your global OpenCode config
  (`~/.config/opencode`: providers, `model`, global plugins and agents) still applies; a
  global plugin is your own code, like a Claude hook.
- OpenCode ends its turn when a request is denied (the turn shows as cancelled).

## Rate limits and fallback

When a provider refuses a model call because a rate limit or quota is hit, the run ends
with an error (no retry when the provider asks to wait more than a minute) and Connor
shows the limit and when it resets:

- What counts as a limit: HTTP 429, an error body of type `rate_limit_error`,
  `rate_limit_exceeded` or `insufficient_quota`, an OpenRouter body with `code: 429`, and
  on a CLI instance an adapter error that names a rate or usage limit, or a short agent
  reply that says the limit is used up (`usage limit reached|<time>`, `hit your limit`).
- The reset time: `retry-after-ms` / `retry-after`, else the latest reset header of an
  exhausted limit (Anthropic `anthropic-ratelimit-*-reset`, OpenAI
  `x-ratelimit-reset-*`, OpenRouter `x-ratelimit-reset`), else a time in the CLI's text
  (`try again in 2 hours`). Without one the notice says "reset time not given".
- The thread gets a notice line (web and `connor tui`, kept in the thread log):
  `Rate limit hit (HTTP 429), resets at 2026-11-10 14:05 UTC (in 12 min): …`. The
  thread's state is `error`; until the limit resets (15 minutes when no reset was given)
  thread lists show `error · rate limit, resets 14:05` (web, local time) or `rate limit,
  resets in 12 min` (TUI), `GET /api/agent/attention` and `thread.attention_changed`
  carry `rate_limit {status?, reset_ms?, at_ms, message}`, and a browser notification says
  "hit a rate limit". The next run of the thread clears it.

Fallback is off by default. `model.fallback` (`CONNOR_FALLBACK`) lists targets in order,
comma separated: an API provider (`openrouter`: its first listed model), a provider and
model (`openai/gpt-5`), or a CLI instance (`cli:claude-home`):

    // ~/.connor/settings.jsonc
    { "model": { "fallback": "openrouter, cli:claude-home" } }

- Only a new thread moves: when the provider it would start on has a limit
  that holds now (a thread on it stopped on that limit), it starts on the first target
  that has a key or can start, is another provider, and is not limited too. The new
  thread gets a notice that names the limit and says `model.fallback` moved it; it stays
  on that provider. A running or saved thread never changes its provider.
- A CLI instance is a target only when its entry in `providers.jsonc` sets
  `"fallback": true`. Vendor terms limit the use of several subscription accounts to get
  round their limits (#513), so Connor never moves work to a subscription account unless
  you allow it per account. Other skipped targets are logged with the reason.
- Applies to new threads from the web UI and `POST /api/agent/threads` (also `connor
  thread`), and to `connor tui` (`/new`, `/issue`). `connor chat` does not fall back.
- A managed lock wins (owner decision in #76): when `~/.connor/settings.managed.jsonc`
  locks `model.provider` (which also covers its API instances, `openrouter:work`), no
  thread moves and the run ends with the usual rate-limit error; a target on another model
  than a locked `model.name` is skipped.

## Per-thread models

Each thread keeps its own provider and model. Every provider with a key is available.

- Web UI: the model chip in the composer bar, New thread, and Fork. Settings in the agent center
  view.
- `connor chat --resume <id> --provider … --model …` moves the thread to that model from now on.
- API: `GET /api/agent/models`; `provider` and `model` on `POST /api/agent/threads` and
  on fork; `POST /api/agent/threads/{id}/model` between turns.

After a change to another model of the same provider, the history goes to it as it is.

### History handoff (#544)

A move to another provider or CLI instance (`POST /api/agent/threads/{id}/model`, `/model`
in `connor tui` and the web UI, `connor chat --resume <id> --provider …`) sends a
size-limited selection of the history, not the raw history (`HandoffHelpers`, code in
`apps/backend/src/agent/threads/handoff.rs`; no model call):

- Budget: half the target's context budget (the compaction threshold, 150,000 tokens:
  75,000), estimated at 4 characters per token.
- An API model: when the summary and the history fit the budget, the history goes over
  as it is. Else the newest whole turns that fit half the budget stay as they are; the
  summary (clipped to a quarter of the budget) gets the newest part of the older turns as
  a plain transcript (tool results cut to 2,000 characters) in the rest, and the todo
  list. The older turns leave the history sent to the model as with compaction.
- A CLI instance: a new agent session starts (the old session record is replaced). Its
  first prompt starts with a `[handoff]` block: the goal, the summary (clipped to a
  quarter), the todo list, the pending `[context]` notes (pinned context) and the newest
  part of the transcript in the rest of the budget. The thread's messages do not change.
  The block is sent once; when the agent did not start, the next message sends it.
- The unsent user message (pending `[context]` notes) always stays.
- A notice in the thread says what was carried over. The thread log keeps the full
  transcript.

## Record and replay

For tests, without network or cost:

- `CONNOR_RECORD=<dir>` writes each model call (request and response) to
  `<dir>/0001.json`, `<dir>/0002.json`, …
- `CONNOR_REPLAY=<dir>` returns those responses in order instead of calling a provider.
  It fails when the system prompt, message roles, block kinds (an image by its media type
  and SHA-256, never its bytes) or tool names differ:

      error: replay mismatch: .../0001.json: system prompt differs (...); first difference at line 3: ...

Example fixture and test: `apps/backend/tests/fixtures/replay/`, `apps/backend/tests/it/cases/replay.rs`.
