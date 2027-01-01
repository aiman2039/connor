# The agent

Connor's agent works on one thread at a time. Each thread has a scope (a folder), an
optional one-line goal, a provider and model, and usually its own git worktree. Threads
are saved in `~/.connor/repos/<repo>/threads/` and are shared by `connor chat`,
`connor tui` and `connor acp`.

    connor chat --scope crates/core --goal "Add a checked add" "Add checked_add to core"

> Most of this page comes from the code, `AGENTS.md` and the backend tests
> (`cargo test -p connor-backend --lib agent::` passes). The parts that need a live model
> (hooks firing, checks after a turn, MCP calls, delegation, compaction, handoff,
> recording) were not run by hand for this guide.

## Diagrams

Drawn from the code; edit the `.excalidraw` files at excalidraw.com and export the SVG again.

- [The agent loop](diagrams/agent-loop.svg): one message until the turn ends, with the hooks ([source](diagrams/agent-loop.excalidraw))
- [What the model receives](diagrams/model-context.svg): system prompt, prefix and suffix, the scope context pack, notes, tools ([source](diagrams/model-context.excalidraw))
- [Tools and permissions](diagrams/tools-permissions.svg): the tools, and when Connor asks you ([source](diagrams/tools-permissions.excalidraw))

## Scope and write approval

- The agent can read any file in the repo.
- It can write inside its scope without asking.
- A write outside the scope, a command that is not on the allowlist, and an MCP call need
  approval. With `permissions: auto` (the default, see below) they run without asking;
  with `permissions: ask` they stop and ask you.
- In `auto`, Connor permits edits to component specs and their tests, including
  `.connor.md`, `.connor.jsonc`,
  and tests behind `holds`. In `ask`, these edits need approval.
- Paths never leave the repo, and `.git` is never writable.

### Permissions (`auto` or `ask`)

The `permissions` setting (`CONNOR_PERMISSIONS`, default `auto`; see [Settings](#settings))
decides what happens to a call that needs approval:

- `auto`: commands, MCP tool calls and writes outside the scope run as if you allowed
  them once. Commands still run in the OS sandbox. A command that the sandbox stops asks
  before it runs without the sandbox, unless an `allow` rule matches it.
- `ask`: each one stops and asks, as in the table below. `web_fetch` asks too, once for
  each new host: any allow holds for that host for the rest of the thread (`/scope` lists
  it and takes it back). Plan mode asks nothing for it.

The names of protected files and folders count in any case (`.connor/Settings.local.jsonc`
is the local settings file too).

These hold in both modes: plan mode stays read-only; the API snapshot and local settings ask;
a change of what Connor runs (`hooks`, `checks`, `mcp`, `scripts`, `copy` in `.connor.jsonc`)
asks, and so does an edit of that file by an agent CLI that Connor cannot check; an `ask`
rule stops its command also without the sandbox; the turn-end gate holds the turn;
agents never change `status`, `factsHash` or `facts`; nothing from an untrusted repo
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
applies the rules to a plain command line. In a line with a shell operator, substitution
or redirect (`;`, `|`, `&`, `<`, `>`, `$`, backticks, brackets), a `deny` or `ask` rule
for any of its commands counts (`cd app && git push`, also in `sh -c '…'`); `deny` wins.
An `allow` rule does not count there, because it says nothing about the rest of the line.
Comments and the text of a here-document are not commands, except when a shell reads the
here-document. Redirects do not hide a command (`>/dev/null git push`).
This catches ordinary commands, not hidden ones (`eval`, a script file, `env git push`):
the sandbox is the boundary.

One rule is built in: a package install asks, also with `auto`, because it downloads and
runs code (`npm install|i|ci|add`, `pnpm install|i|add`, `yarn install|add`,
`bun install|add`, `pip install`, `pip3 install`, `uv add`, `uv pip install`,
`cargo install`, `go install`, `gem install`, `brew install`, `apt install`,
`apt-get install`). It comes after your rules, so an `allow` rule for the command turns it
off. On a CLI thread it also catches an install inside a longer shell line
(`cd app && pnpm install`). `/permissions` lists it.

The rules and the mode you pick in the TUI are in `~/.connor/permissions.jsonc`, a file
of the user, never of the repo, so a cloned repo cannot give itself a rule. Connor reads
it again at each decision, so a change applies to the next command (the mode: to the next
run). Connor writes the whole file (comments are not kept). A file that does not parse
makes every command ask until you fix it.

    // ~/.connor/permissions.jsonc
    { "mode": "auto", "rules": [ { "match": "git push", "action": "deny" },
                                 { "match": "npm test", "action": "allow" } ] }

Where to change them: on a command's permission prompt, "Always allow" or
"Always deny" saves a rule for the whole command line as the first rule and answers the
prompt. `connor tui` `/permissions` lists the mode and the rules. The managed file and
`CONNOR_PERMISSIONS` win over the mode in the file. Code: `agent/toolbox/rules.rs`.

CLI threads follow the same setting through Connor's permission gate: the CLI stays in its
pinned mode and asks Connor, and with `auto` Connor answers at once (an edit of a rule
file still asks you). The CLI is not started in its own bypass mode, because then Connor
would see no request and could not keep plan mode read-only or guard the rule files.

You answer each request with one of:

| Choice | Effect |
| --- | --- |
| allow once | This one call; for `web_fetch`, the host for the rest of the thread. |
| allow always | Widen the scope (writes) or allow it for the rest of the thread (commands, MCP tools, web hosts). |
| deny | The model gets the denial. For another component, it is told to use `request_change`. |
| Always allow / Always deny | `connor tui`, a command only: save a [command rule](#command-rules) for every thread, then allow once or deny. |

In `connor chat` the prompt reads `[o]nce / [a]lways (…) / [d]eny >`.

### Tools

| Tool | What it does |
| --- | --- |
| `read_file`, `list_dir` | Read anywhere in the repo. |
| `glob`, `grep` | Find files by glob (`pattern`; without `/` it matches the file name at any depth) or lines by regex (`pattern`, Rust `regex` syntax; `glob` filter, `case_insensitive`), in-process, no subprocess. `path` = a repo folder or file, default the scope. They respect `.gitignore`, skip hidden entries and `target`, `node_modules`, `dist`, `__pycache__` below `path`, binary files and secret files (`.env*`), never follow symlinks, and refuse a path outside the repo, in `.git`/`.connor-state`/`.connor-cache`, or that names a secret file. Results are capped (`limit`, default 100, at most 500; lines cut at 240 characters; 50 000 files walked; 2 MB read per file). Code: `agent/toolbox/search.rs`. |
| `write_file`, `edit_file` | Write; outside the scope needs approval. `edit_file` replaces one unique `old_string`, every occurrence with `replace_all: true`, or a list of hunks `edits: [{old_string, new_string}]` applied in order to one file, all or none (one write, one approval). |
| `run_command` | Run an argv (no shell) from the repo root. `background: true` returns an id at once and the command goes on (see [Background work](#background-work)). |
| `command_output` | `connor tui` threads: the state and last output of a background command (`id`); `stop: true` stops it. |
| `load_rules` | Load the rules of a folder below the scope before working there. |
| `request_change` | Ask for a change in another component. |
| `delegate` | Hand a task to a sub-agent in a child component. |
| `spawn_thread`, `list_threads`, `read_thread`, `wait_threads`, `prompt_thread`, `thread_options`, `stop_thread` | A lead thread only (in `connor tui`; a CLI lead over its turn's MCP server, #783): start threads on components and follow them (see [Lead threads](#lead-threads-spawn_thread-657)). |
| `todo` | Keep a checklist for a task with several steps (see [Todo list](#todo-list)). |
| `propose_plan` | State the plan as steps with the files each one touches (see [Plan proposal](#plan-proposal)). |
| `scip_query` | Ask the code index (SCIP) of the thread's checkout: `query` = `definitions`, `callers`, `callees` or `references` of `symbol` (`name` or `Type::name`), with `path` (only symbols defined there), `cross_component` (only uses in another component) and `limit`. Each line has file:line and the component that owns the file; files in the scope come first. It reads the index that is already on disk (the worktree's, or the main checkout's for the same sources) and never runs an indexer: an index of older sources is used and the result says so. `refresh: true` builds a current index first; plan mode refuses that form. |
| `connor_check` | Run `connor check` (every stage) on the files as they are now and get the findings of one component and the components inside it (`component`, default: the one that holds the scope). Changes no files; refused in plan mode, because building the index runs indexers. |
| `web_fetch` | Read one public web page: `url`, `format` (`markdown` default, or `text`), `offset` (characters to skip), `max_chars` (default 20 000, at most 30 000; the whole result also stays within 30 000 bytes, and it names the `offset` of the next part). HTML comes back as its main content (`main`, `article` or `[role=main]`, else `body`) without menus, headers, footers, sidebars, scripts or forms (a page nested deeper than 256 levels is an error); other text types (plain text, JSON, XML) with their lines and indentation; any other type (a PDF, an image, an archive) is an error that names the type. `http`/`https` only; every address the host resolves to must be public (loopback, private, link-local, carrier-grade NAT and cloud metadata addresses are refused), each redirect hop is checked again, at most 5 hops; 2 MB of body and 20 s per request, and never through a proxy (`HTTP_PROXY` and the system proxy do not count). The body is decoded in its own charset (`encoding_rs`: the header, the `<meta>` or a byte-order mark, any label of the Encoding Standard). The page stays in the process for 15 minutes from its fetch, so a second read sends nothing. The result says that the text is untrusted data, not instructions. Read-only: it runs in plan mode, and at the same time as other reads. With `permissions: ask`, outside plan mode, it asks once for each new host and runs on its own; a redirect to a host you did not allow is an error that names the address. Code: `web/mod.rs` (guard, limits, cache), `web/extract.rs` (HTML to text), `agent/toolbox/web_tool.rs` (the tool). |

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
`web_fetch`, `scip_query` without `refresh`: `PARALLEL_TOOLS` in
`apps/backend/src/agent/toolbox/tools.rs`) run at the same time, each on its own
blocking thread. Plan mode, `pre_tool` hooks (in call order, before any of them runs),
`post_tool` hooks and the cancel still apply to each call, and the results keep call
order. Other tools run one at a time, in order.

## Plan mode

`/plan` (toggle), `/plan on`, `/plan off`; Shift+Tab in the terminal UI. `/plan approve`
starts the agent's plan (see [Plan proposal](#plan-proposal)). Saved on
the thread (a fork keeps it; a new thread starts without it, unless it
was turned on in the start screen of the TUI).
While it is on:

- These run as usual: `read_file`, `list_dir`, `glob`, `grep`, `load_rules`, `todo`, `propose_plan`, `web_fetch`, `scip_query` without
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
  (the turn's MCP server offers `propose_plan`).
- This rests on the same thing as the scope check: the instance's pinned `mode` makes the
  CLI ask before it writes or runs a command.

## `!cmd`

A message that starts with `!` runs the rest as a command for the thread, in the TUI input
(`!!text` sends `!text`). The line is split like a shell splits words
(quotes, backslash escapes), but no shell runs: `|`, `*` and `$X` are plain arguments.
The command goes through the same gate as the agent's `run_command`: plan mode, the
allowlist or an approval prompt (allow once / always / deny, as for agent calls), the OS
sandbox, and the unsandboxed escalation; `pre_tool` / `post_tool` hooks run too. The
output (exit code and the last 30 KB of stdout and stderr, as for the tool) is shown, and
added to the thread as a `[command] $ argv…` note at the start of the next message. It is
not sent to the model at once, and no model call is made. A denied or plan-refused command
adds no note. A reopened thread shows the note as it ran (`! argv` and the `run_command`
result), not as the raw note.

## Todo list

For a task with several steps the model keeps a checklist with the `todo` tool:
`{ "items": [{ "text", "status": "pending" | "in_progress" | "done" }] }`. Each call
sends the full list and replaces the old one (at most 50 items of 300 characters). It
needs no approval, also runs in plan mode, and is saved on the thread. Each change is an
`AgentEvent::Todo { items }`. The TUI shows the current step above the message (an item
`in_progress` only, and only while a run goes on); `connor chat` prints it; ACP shows it
as a thought. A run that ends (not a paused one), a `!cmd` run, a turn of a CLI thread, a
run that crashed, a cancelled child and a fork lower an item left `in_progress` to
`pending` (`AgentEvent::Todo`), and so does the start of a message or CLI turn: no saved
thread keeps a step that does not run.

A CLI thread gets the same `todo` tool from the turn's MCP server (beside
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
an `AgentEvent::Proposal { proposal }`. `connor chat` prints it, ACP shows it as
a thought. The tool asks the model for short steps (about 70 characters, no file names).

In `connor tui` the plan is in the chat as its title and steps; the files and checks show on
request. When the run ends in plan mode with a new plan, the TUI asks whether to start it:
`ProposalHelpers::approve` turns plan mode off, makes the steps the todo list, and the agent
gets a message to carry the plan out. The question does not open over a draft or a request;
then a line names `/plan approve`. A read-only child of a lead cannot leave plan mode.

"Edit plan" and `/plan edit` open the plan as text in the in-app editor (`agent/toolbox/plan_text.rs`, `ProposalHelpers::user_text` / `parse_user`):
a user step may name no file yet, or a component folder; paths stay repo-relative (no
absolute path, no `..`); a plan without steps is refused. The saved plan has `edited_by_user`; the
next message to the agent (in Connor's loop and on a CLI thread) starts with a `[plan]` note
that holds the plan, and the mark is cleared. So a plan the user wrote alone is sent the
same way. To change the plan, ask the agent: its next `propose_plan` call replaces the
user's plan.

A CLI thread gets the same `propose_plan` tool from the turn's MCP server (beside
`delegate`); the plan is saved on the thread when the turn ends.

## Trust

Hooks, checks and MCP servers from `.connor.jsonc` run outside the sandbox. Connor runs
them only in a repo you trust. `connor chat`, `tui`, `check`, `init` and `api`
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

### Message queue (#781)

A message sent while a thread runs waits in the thread's queue:
`~/.connor/repos/<repo>/threads/<id>.queue.json` beside the thread log (`ThreadQueue`, at most 20
messages). Each message has an id, its text, who queued it (`user`; `later` for
`/queue add`; `cli`; `wake`; or `lead` with the lead's id) and when. The TUI composer and a lead's `prompt_thread` add to the same
queue, and the thread view lists it (`queued`), so it survives a restart.

- Steering: a steered run (`connor tui`, `connor chat`, `connor acp`) reads your messages
  (`user`) between two steps: after the tool results, before the next model call. It takes all that wait, in
  order. The other messages keep their order and wait for the next run.
  - A command or a model call that runs is not interrupted by a message; Esc stops it.
    Nothing is read while the thread waits for your approval, or before the first step of a
    new message.
  - The `user_prompt_submit` hooks run on each message. A block drops only that message,
    with a notice. A cancel in a hook keeps it in the queue.
  - Your message does not end an open `wait_threads`: the wait goes on, and the run reads
    the message with the result. The threads go on.
  - The turn stays one turn: its limits, checks and gate do not start again. Compaction
    keeps your message with the first request.
  - The thread is saved with the message and its queue id before the queue loses it, so a
    crash does not lose a message or send it twice.
  - `/queue add <text>` keeps a message for after the run.
  - A thread on a CLI instance: Claude and Codex take the messages through
    `_session/steering`. The turns of `connor tui` (the open thread and its children) and
    of `connor acp` keep background work on, so they get the message also while a command
    runs: Claude moves the command to the background and answers. A run without background
    work (`connor chat`) waits for the command, because the end of the turn would stop it.
    What waits when a turn starts goes along with its prompt. A message leaves the queue
    only when the agent took it. An agent without `_session/steering` gets one message per
    run.
  - `connor chat` and `connor acp` read the queue too (their runs are steered). A prompt
    that an editor sends while its session runs a turn joins the thread's queue instead of
    an error; the answer waits for the end of that turn. `session/cancel` also ends the
    prompts that wait: they leave the queue and answer `cancelled`. A prompt sent after
    the cancel runs.
- When a run ends, the process that ran it (`connor tui`) starts the first queued message
  as the next run (`ThreadQueue::drains_after`): also at the step limit and after a hook
  block. The run hands its run lock to the next run, so no other message or client gets in
  between.
- A pause for an approval does not drain the queue: the queue waits until the user
  decides. Then the run reads the user's messages after that step. A cancel keeps the
  queue for the user (the TUI says so); nothing is put back in the input. A cancel that
  comes as the run ends keeps the queue too.
- An error (a bad key, no network) keeps the queue: the next message would fail too. The
  TUI says so; a child's kept queue shows when you open the child. Repair the cause, then
  use `/queue send` or send a new message.
- No model call after a restart without the user: nothing drains at start-up. After
  opening a thread in `connor tui` a kept queue waits, the same way an interrupted
  `wait_threads` waits for Resume. It goes on only when the user acts: Send now
  (`/queue send`), a new message (it goes first; its run reads your kept messages after its
  first step, and the rest follows when the run ends done), or dropping items.
- A queued message is text. The files it names with `@path` (images too) are attached when
  the run takes it. A message that joins a turn of Claude or Codex takes its text files along;
  an image stays a path there, which the agent can open.

### Background work

In `connor tui` you can talk to the agent while a command or sub-agent of its goes on.
When the agent has answered and work still runs, the run stays open: the status line shows
"In the background: npm test", a message starts the agent's next answer at once, and Esc
stops the work and ends the run. When the work ends, the agent hears it and can react.

- API models start a command with `run_command` and `background: true`, and read or stop it
  with `command_output`. The approval rules are those of `run_command`. At most 8 run at
  the same time, without a time limit; each has its own process group, and all are killed
  when the run ends. A message of yours starts the step limit again.
- Claude: Connor offers `claude-agent-acp` the `asyncTasks` capability, so the adapter
  reports its background tasks, and Esc stops them (`_session/async_task/stop`).
- Codex and OpenCode: Connor reads the work that goes on from their own reports. When an
  agent does not react to the end of its work within a few seconds, Connor tells it with a
  `[background]` message.
- The end-of-turn checks and the gate run once, when no work is left. Until then the
  thread counts as running, so you cannot switch to another thread.
- A worker of a lead that runs on an agent CLI also stays open, and its lead's messages join
  the run while only background work goes on. When that work has no news for 10 min, Connor
  stops it and ends the run. The lead reads what was stopped in `list_threads`, `wait_threads`
  and `read_thread`. A thread that you started has no such limit.
- `connor chat`, one-shot asks and the workers on an API model do not wait for background
  work: it stops with the turn.

### Stalled runs

A run that is `working` but has sent no event (a model piece, a message, a tool call or
result, a phase change, a sub-agent's progress) for 2 min, or for 15 min while a tool
call or the work at the turn end (hooks, gate, checks) runs, is stalled: a hung HTTP stream or CLI subprocess no longer looks healthy. The
limits are constants (`STALL_AFTER`, `STALL_AFTER_TOOL` in `agent/threads/attention.rs`),
so the warning cannot be turned off. Time a CLI run spends waiting for your answer to a
permission request does not count.

A stalled run keeps its state `working` and its place in the sort order; the thread row
gets `stalled_secs` (seconds since the last event). It shows in `connor tui` (the thread
row, and the bottom line for its own run). Nothing stops the
run; cancel it if it hangs.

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

- `connor tui`: the reasoning and reply as they grow, under the transcript (`thinking ›`,
  then `connor ›`). The saved reasoning stays in the transcript as a collapsed **Thinking**
  section before each reply (from the turn's raw output: Anthropic thinking text, OpenAI
  reasoning summaries; encrypted reasoning cannot be read, so it shows none).
- `connor chat`: reasoning lines start with `~ `; the reply is written as it comes.
- `connor acp`: `agent_message_chunk` and `agent_thought_chunk` updates per piece; the
  full message is not sent a second time.

A replay (`CONNOR_REPLAY`) and CLI instances send no pieces.

The thread is saved after each step (`connor tui`, `connor chat` and `connor acp`). A
restart leaves the last saved step: the results of calls that ran are kept, calls with no
result are answered "interrupted" the next time the thread runs (the transcript shows
them), and the thread goes on. Until then the thread shows as an error. A saved request
that cannot be answered any more (its calls do not match) ends its run the same way, with
a notice. `connor spec replay` shows the run as
ended by `interrupted`.

## Command limits

`run_command`, hooks and checks run in their own process group. The group is killed when
the command exits, when it times out, and when the turn is cancelled, so background
children do not stay behind; only a command started with `background: true` goes on, until
the run ends (see [Background work](#background-work)). Connor keeps the last 256 KB of each output stream of a
command or check (1 MB for a hook) and says how many bytes it dropped.

## Sandbox

Commands run in an OS sandbox: they can read anywhere except secret files and write only
to allowed folders.

- macOS: Seatbelt (`/usr/bin/sandbox-exec`).
- Linux: bubblewrap (`bwrap`). Install it; without it, commands run without a sandbox and
  Connor says so.
- `CONNOR_SANDBOX=off` turns the sandbox off.
- Commands (sandboxed or not) and every other child process never get a provider API
  key: each provider's key variable (`ANTHROPIC_API_KEY`, `OPENAI_API_KEY`,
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
  `.connor.jsonc` and `.connor.md`, `.git`, `.connor-state`, the session data in
  `~/.connor/repos`, `.connor-cache` (the SCIP index and the evidence passes the check and the turn gate trust) and `connor-api.json`
  at the repo root. The `write_file` and `edit_file` gates apply the same rules. A sandboxed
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
  uncommitted spec changes, …`), in `connor chat` and `connor tui`.
- Tools, sandbox, checks and hooks run in the worktree. The code index uses your main
  checkout.
- The turn-end gate and `connor_check` index the worktree itself. While its sources equal
  the main checkout's (the cache key is a hash of them), they read the main checkout's
  cached index instead of building one, and never write to it. After an edit, an index whose
  key changed is built in the worktree; a TypeScript project then needs its `node_modules`
  in the worktree, so
  set `scripts.setup` (for example `cd web && npm ci`) or `copy`. Without it the
  gate pauses as unverified and says so.
- Connor never merges by itself. You merge the branch, open a pull request, or use
  "Apply to main checkout" (below): a preview, then only your confirm applies it.

See what a thread changed:

    $ connor chat --diff fae9095922ca
    connor/fae9095922ca vs 80f81b24f375: 1 file(s) changed
      crates/core/src/lib.rs
    diff --git a/crates/core/src/lib.rs b/crates/core/src/lib.rs
    ...

Take the work, then remove the worktree (the branch stays):

    git merge connor/fae9095922ca
    connor chat --remove-worktree fae9095922ca
    connor chat --remove-worktree fae9095922ca --force   # discard uncommitted changes

See what all worktrees of the repo are for, and remove the ones that are done:

    connor worktree list                  # pull request, size, uncommitted files, who uses it
    connor worktree clean                 # a preview; removes nothing
    connor worktree clean --yes
    connor worktree clean --builds --yes  # only build folders (`target/`), merged or not

- `clean` removes a worktree only when its pull request is merged into the default branch at
  the worktree's commit, and it has no uncommitted changes, no lock, no open thread and no
  process that works in it, and no other worktree is in its folder. Branches stay.
- The pull requests come from `gh`. Without an answer, nothing counts as merged.
- The preview names the ignored files that go too (`.env`).
- Only worktrees that Connor made; `--all` includes the others. An entry whose folder is gone
  is removed too, unless it is locked by something other than a process that ended.
- A build folder is an ignored folder with a `CACHEDIR.TAG`.

In `connor tui`, `/worktree list` and `/worktree clean [--all] [--builds]` do the same, also
without an open thread. `clean` shows the preview and removes only after you confirm.

Or apply it from Connor, with a preview first ("Apply to main checkout"):

- `connor tui`: `/worktree apply [ff|merge|cherry-pick]`.
  The preview names the method, the branch tip and the main checkout's branch and HEAD,
  the commits and files it brings in, and the files a merge would conflict on (cherry-pick
  cannot predict conflicts). It writes nothing.
- Methods: fast-forward (only when the main branch has no commits the thread branch does
  not have; the default then), merge (a merge commit, `Merge branch 'connor/<id>'`; the
  default otherwise), cherry-pick (copies the commits; not for a branch with merge commits).
- Confirm: `/worktree apply confirm`. It applies only the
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
  "copy": [".env", "web/.env.local"],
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
  in the thread; the worktree is kept and the setup does not run again for it. Stop the
  run to stop the setup; it then runs again at the next run.
- `scripts.archive`: runs in the worktree before Connor removes it (remove worktree,
  delete thread). A failure is logged; the worktree is still removed.
- `scripts.run.<name>`: named actions, such as a dev server, that you start and stop.
  In `connor tui`: `/run` lists them, `/run <name>` starts one, `/run <name> output` shows
  its output (the last 64 KB), `/run <name> stop` stops it. Stop sends SIGTERM to the
  action's process group, then SIGKILL after 5 s. Actions have no time limit; they stop
  when the worktree is removed and when Connor quits.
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

Archive and delete threads (TUI):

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
  text is a `[context]` note of that message. It needs an API model: a CLI instance
  refuses it (`/issue` in `connor tui` works there).
- `/issue 123` in `connor tui`: the issue text is a `[context]` note of your next
  message.
- The worktree branch is `connor/123-<title-slug>` (`-<id>` is added when the name is
  taken). A pull request's worktree starts from its head commit, fetched from GitHub.

The fetch and the push never ask for a password on the terminal and stop after 10 minutes, so
sign in first (`gh auth setup-git`, or an SSH key in the agent). `ssh` runs with
`BatchMode=yes`, unless you set your own `GIT_SSH_COMMAND`, `GIT_SSH` or `core.sshCommand`.

Connor never opens or merges a pull request by itself: push the branch and open the
pull request in your own GitHub client. Links are saved in
`~/.connor/repos/<repo>/forge/<thread>.json`.

## Forks

A fork copies a thread up to a finished reply and continues from there on a new branch.
It branches from the source branch tip; uncommitted changes in the source worktree are
not carried over.

- CLI: `connor chat --fork <thread> "message"` copies the thread to a new thread with a
  new ID and the source as its parent, and continues there. Like `--resume`, but on the
  copy, also with `--provider` and `--model`: they move the copy and leave the source as it
  is. A thread on a CLI instance refuses these two flags. The TUI has no fork command.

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
  "progress": {"steps", "phase", "tool", "todos_done", "todos_total"}}`). `connor tui`
  shows them as one live status line (`⇢ a/c (thread …): step 3 · read_file · todo 2/5`).
  They are for display only: not saved, and never sent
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
- A cancel of the caller also ends its children that wait for an answer, and asks nothing
  more.
- Limits: depth 2, and 3 `delegate` calls per user turn (so at most 3 children at once).
  A hook or gate note and compaction do not start a new count; your next message does.
  CLI threads get the same tool over MCP (see "CLI instances").
  The per-turn limit is fixed, not a setting: a repo's `.connor.jsonc` could otherwise
  raise how many children write in your worktree at once.
- For a component outside the scope, the model must use `request_change`.

## Lead threads (`spawn_thread`, #657)

A lead thread starts other threads and follows them.

- Each new root thread (no `parent`) of `connor tui` is a lead: it has the header flag
  `orchestrate`, set when the thread is made. No tool, repo file or setting changes it.
- Host: `connor tui`. A child's run must outlive the lead's tool call, so the TUI passes
  a host to the runner (`AgentRunner::threads`, the `ThreadHost` trait in
  `agent/thread_host.rs`, implemented by the TUI's `tui/host/mod.rs`). `connor chat` and
  `connor acp` have no host and do not offer the tools. A lead on a CLI instance gets
  them over its turn's MCP server (#783, see "CLI leads" below).
- In `connor tui` the children run in the terminal's process, on its runtime, each
  holding its thread's writer lock while it runs (no other process runs it meanwhile, and
  the terminal cannot open it until it stops). The thread list, `/fleet` and
  `list_threads` show them `working` (with their stall time). New worktrees follow
  `--no-worktree`. `/fleet` lists a lead's children with their state, what they do now, speed, cost and
  changed files (see [interfaces.md](interfaces.md#a-lead-and-its-workers)). The menu of a
  child (`/`) answers its request in the background (the open thread and the lead's run,
  for example its `wait_threads`, are not touched), sends it a message, or stops it after a
  question. The menu of a lead stops its children that run in this terminal, and resumes an
  interrupted wait. Quitting stops the children (each saves
  when it stops) and waits for them before the terminal ends, for at most 10 s; a second
  Ctrl+Q does not wait. No run starts after the first one. Closing the terminal
  (SIGHUP) and SIGTERM do the same within a time limit: 5 s for the runs to stop and
  save, 3 s for the `session_end` hooks. A run that takes longer, and every run after
  SIGKILL, stays as a restart leaves it (see Restart).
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
    (`LayeredSettings::model_conflict`); an API provider needs a key, and a CLI child
    counts toward the CLI run cap. Its run starts
    in the background with `prompt` as the first message, and the call returns the id and
    model at once. A replayed call (same call id) does not make a second child.
    `from: <child id>` (#782, dependent work): the worktree branches from that child's
    branch tip instead of the lead's (the child's uncommitted changes are not carried, so
    tell it to commit). Refused while that child works or waits for approval (its tip
    would move), for a thread this lead did not start, and for a child with no branch.
    `plan: true` (#782): a read-only child, for research or review. Its thread starts in
    plan mode and stays in it (`plan_locked` in its state record): every run turns plan
    mode back on, the model has no way out, and the user's `/plan off` (in the TUI) is
    refused; fork it to change files. It still gets its own worktree. It writes
    nothing; it counts toward the 5 working children.
    `list_threads` marks it `read-only`.
    The `spawn_thread` calls of one message start at the same time
    (`agent/runner_spawns.rs`): each child has its own worktree, so they do not wait for
    each other (or for an active child on the same component). The working children of
    the lead count once for the whole message: the calls past the limit are refused.
  - `thread_options {}` (#782): what `spawn_thread` accepts now: the lead's own
    model (the default), each provider and API instance with a key and its models (the
    short list `/model` shows; a managed `model.name` lock shows only that model), the
    ones refused and why (a managed lock via `LayeredSettings::model_conflict_in`, no
    key; CLI instances when the host runs none or the CLI run cap is reached), the working
    children left of 5, the estimated spend of your threads and
    the CLI runs used of `threads.cliRuns`. Keys come from the host's model pool
    (`ThreadHost::pool`). Read-only; runs in plan mode.
  - `list_threads {}`: the lead's children: status, how the last run ended (`done`,
    `stopped`, `stopped at the step limit`, `interrupted`, …), stall time, scope, branch, label,
    tokens, cost estimate, model calls, files written, and what a blocked child waits for.
  - `read_thread { id, last? }`: the child's last `last` replies (default 1, at most 5; up
    to 8 KB), its `checks` results and the turn-end gate, and the files it wrote. Never
    the transcript. The text is marked as data from another agent.
  - `wait_threads { ids?, until: any|all, timeout_secs }`: waits inside the call until
    the threads stop working (done, error, blocked or idle), on the same attention
    signal (a run here starts or ends, a thread is seen) and every 5 s. `ids` default: the working children. `timeout_secs` is at most 900
    (`STALL_AFTER_TOOL`, so a waiting lead is not flagged stalled). No model call is made
    while it waits; a cancel of the lead ends the wait at once. A message of the user does
    not end it: the wait goes on, and the run reads the message at its next step, with
    the result. While it waits, the run
    sends `threads_waiting { tool_call_id, threads }` (display only, not saved):
    `connor tui` shows "waiting on N threads" until the call's result.
    The wait is saved in the lead (`parked_wait` in its state record: the call id, the
    thread ids, `until`, the start and the deadline) and cleared when it ends; see
    Restart.
  - `prompt_thread { id, prompt }`: a follow-up message to a child that is done, idle or
    ended with an error; its run starts in the background (`ThreadHost::prompt`) and the
    call returns at once. A child that works or waits for the user's approval gets the
    message in its queue instead (#781, `ThreadHost::queue`, see [Message queue](#message-queue-781)):
    it starts as the child's next run when the current run ends done, and `wait_threads`
    sees that run. The lead still cannot answer a request (only the user's answer does).
    Refused for an archived child and for a thread the lead did not start. The child's
    header keeps the call id (`prompted_by_call`, saved before its run starts) and a
    queued message keeps it too, so a replayed call (same call id) sends or queues
    nothing twice. A queued prompt counts toward the 10 calls per turn.
  - `stop_thread { id, reason? }` (#779): stops a working child the lead started, through
    `ThreadHost::cancel`: the same path as the user's Stop (the child's `RunCancel` in
    `connor tui`), so the child's run ends `cancelled`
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
  keeps `delegate` with its own limits). There is no rule that children must not overlap
  each other: each child writes in its own worktree, and merging is the user's step.
  `list_threads` ends with the estimated spend of the children (nothing refuses a child
  for its cost).
- CLI run cap (#783): a child on a CLI instance reports no tokens, so each run of such a
  child that the lead starts (`spawn_thread` or
  `prompt_thread`) counts, and one lead may start `threads.cliRuns` of them (default 10;
  `0` = no CLI children), on top of the 5-at-once and depth-1 limits. Once reached, a
  spawn or prompt of a CLI child is refused with the count and the cap; API children go
  on. The count is kept in `~/.connor/repos/<repo>/threads/<lead>.cli_runs.json` (a restart does
  not reset it; a child that failed to start gives its run back). A prompt queued on a working or blocked CLI child (#781) counts when it is queued, even if the queue later drops it. Runs the user starts in
  the child do not count. It is a user-level key
  (`~/.connor/settings.jsonc`, managed file or `CONNOR_THREADS_CLI_RUNS`); no repo file
  sets it.
- CLI leads (#783): a lead on a CLI instance (`provider` `cli:<id>`, `orchestrate`
  set) gets the six tools from its turn's MCP server (see
  "CLI instances": `delegate` over MCP), beside `delegate`. The implementation is the one
  of API leads (`LeadCall` in `agent/runner_threads.rs`): the same checks, limits and
  CLI run cap; its children default to the lead's CLI instance. In plan mode
  the permission gate refuses the lead tools (see [Plan mode](#plan-mode)). `wait_threads` waits inside the MCP call (the adapter's own MCP
  timeout may end it sooner; pass a shorter `timeout_secs`); a stopped turn or a
  cancelled call ends it. Approvals stay with the user as above: no MCP tool approves,
  denies or grants. After a restart nothing runs by itself: the adapter process and its
  call are gone, the threads of an open wait are kept in
  `~/.connor/repos/<repo>/threads/<id>.lead_wait.json`, and the lead's next turn (only when the
  user sends one) starts with a note that the wait was interrupted.
- Approvals: a child is a normal thread. Its requests go to the user: attention state
  `blocked`, a notification, and the Fleet board (the child sits under its lead). A
  blocked child does not mark the lead blocked, and the lead
  runs on. The lead has no approve, deny or grant tool, and "allow always" grants are per
  thread. `list_threads`, `read_thread` and `wait_threads` show a blocked child and its
  request, so the lead can tell the user what to approve.
- Plan mode: `list_threads`, `read_thread`, `wait_threads`, `thread_options` and
  `stop_thread` (#779: stopping a child's run changes no file) run; `prompt_thread` is
  refused, and `spawn_thread` runs only with `plan: true` (it never widens: a lead in
  plan mode starts only read-only children).
- Stop: Stop on the lead stops only the lead. In the thread list of `connor tui`, the lead's
  menu (`/`) stops the threads it started: after a confirm, it cancels each working child the
  lead spawned; blocked children keep their requests, and the lead runs on.
  "Stop it and the threads it started" (#779) is in the same menu, also with a confirm.
  It stops the lead's run first (so it starts no child meanwhile), then each working child
  it spawned (blocked children keep their requests).
- Connor never merges a child. Each child's branch reaches main only through the user
  ("Apply to main checkout", `git merge`, or a pull request).
- Fault: when the task of a child's run panics, the child's run ends with an error line,
  its lock is free, and its lead hears of an error.
- Restart: children are saved threads; their runs end with the `connor tui` that ran
  them, and nothing resumes by itself: no model call is made until the user acts. A lead
  whose run stopped inside `wait_threads` (its saved wait still has no result) shows an
  interrupted wait: `interrupted_wait` on its thread row. Resume
  (`AgentRunner::resume_wait`, run event `resume_wait`) waits again on the same threads
  until the saved deadline (one that passed ends the wait at once), and the model then
  goes on as after any `wait_threads`. The other calls of that step get the "interrupted" result and never run
  again, so no spawn or prompt is repeated. A new message instead of Resume answers the
  wait "interrupted" and drops it, like any other open call. In `connor tui`, opening
  such a lead says so, the thread list puts it first, and "Go on waiting for its threads"
  in its menu is Resume (`AgentRunner::resume_wait`).
- Wake on child done (#780, `agent/threads/wake.rs`, `LeadWake`): a per-lead switch,
  off by default, saved on the thread (header `wake_on_child_done`, so it survives a
  restart). Only the user sets it: "Continue it when its threads end" in the lead's menu
  (`/` in `/fleet`), once it has started a thread. No tool sets it. When it is on and a spawned child of the
  lead ends (done, at the step limit, error or stopped; an approval pause or a hook block
  is not an end), the process that ran the child adds one line to the lead's queue
  ([Message queue](#message-queue-781)): "- thread `<id>` (<title or goal>): done |
  stopped | error: <first line>", under a "[wake on child done] …" head. The queue has at
  most one wake item (`QueuedFrom::Wake`, shown as "wake: N threads ended"); a note that
  comes while it waits joins it. After 2 s (`LeadWake::SETTLE`, so children that end
  close together give one run) the wake item starts as a lead run when the lead has no
  run, no request waits for the user's approval, it has no interrupted wait, the wake
  item is first in the queue (no kept message waits before it) (`LeadWake::ready`). A
  lead that runs takes the note when its run ends, like any queued message. So there is
  one wake run at a time per lead, and the lead holds no run open while it waits.
  After 10 wake runs in a row (`MAX_WAKES`) with no message from you, the lead stops, the note
  stays in the queue and the chat says so. Your message, `/queue send` or turning the switch
  on starts the count again; a restart does not.
  Otherwise the note waits in the lead's queue for the user (Send
  now, `/queue send`, or drop it). After a restart the switch stays, but nothing fires
  by itself: a note kept over the restart waits for the user, as an interrupted wait
  waits for Resume (#746). Turning the switch on starts a note that already waits, when
  the lead is ready. In `connor tui` the wake run starts when the lead is the open
  thread; for another lead the note waits in its queue. A lead on a CLI instance (#783)
  wakes the same way: its wake run is a message to its CLI agent.
- Later (#657): a wait that holds no run slot while it waits.

## Change requests

For a change in another component (a folder with `.connor.jsonc` outside the scope), the
agent calls `request_change { component, title, details }` instead of editing across the
boundary. It needs no approval and writes `.connor-state/requests/<id>.json`.

In `connor tui`, `/requests` lists them; Enter on one asks what to do. Accept opens a new thread scoped to that
component, with the title as goal. Dismiss closes the request.

## Hooks

Hooks run your commands on agent events. `hooks` in `.connor.jsonc` count for threads
scoped to that folder or below (collected root first), in a trusted repo. `hooks` in
`~/.connor/settings.jsonc` are your own: they count in every repo, run first, and run from
`~/.connor`, so a relative path in them never names a file of a repo.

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
| `permission_request` | Before Connor asks you to allow a write, a command or an MCP call (`tools` filters) | Deny it; your own hooks can also allow it |
| `notification` | The thread waits for you | Only told; the thread does not wait for the hook |
| `session_start` | Before the first message of a thread in this process | Add context |
| `session_end` | The thread is closed, a delegated run ended, or Connor stops | Only told |
| `pre_compact` | Before older messages become a summary | Add context: what the summary must keep |

The command is an argv, run without a shell from the repo root (the thread's worktree) or,
for your own hooks, from `~/.connor`. Stdin is a JSON object with `event`, `threadId`,
`scope`, `goal`, `root` (the folder the thread works in), plus:

| Event | Fields |
| --- | --- |
| `user_prompt_submit` | `prompt` |
| `pre_tool`, `post_tool` | `tool` (`id`, `name`, `input`); `post_tool` also `result` |
| `turn_end` | `lastMessage` |
| `permission_request` | `tool`, `approval` (what you would be asked), `canAllow` |
| `notification` | `reason` (`permission`, `question` or `turn_gate`), `approval` |
| `session_start` | `source` (`new` or `resume`) |
| `session_end` | `reason` (`closed`, `finished` or `exit`) |
| `pre_compact` | `focus` (from `/compact <focus>`, or null), `contextTokens` |

Default timeout: 30 s (`session_end`: 5 s).

- Exit 0: continue. Stdout may be `{"decision":"block","reason":"…"}`,
  `{"context":"…"}`, or plain text (added as context).
- Exit 2: block, with stderr as the reason.
- Any other failure is reported and does not block.
- A cancel while a hook runs never counts as an answer: the call does not run, and the run
  ends `cancelled`. A message whose hooks did not finish is not sent and not kept.
- Exit 2 from `notification`, `session_start`, `session_end` or `pre_compact` is reported
  as a failure: these cannot block.

### Permission requests

A `permission_request` hook answers with `{"decision":"allow"}` or
`{"decision":"deny","reason":"…"}` (or exit 2). With no answer, or when it fails, you are
asked as usual.

```jsonc
// ~/.connor/settings.jsonc
"hooks": [
  { "event": "permission_request", "command": ["./hooks/allow-docs"], "tools": ["write_file", "edit_file"] },
  { "event": "notification", "command": ["./hooks/tell-me"] }
]
```

- Any deny wins, and the model reads the reason.
- Only your own hooks can allow: a repo's hook can deny, so a cloned repo cannot approve
  its own commands.
- A hook can allow what `permissions: auto` would (`canAllow`). Connor still asks you about
  the API snapshot, local settings, a command one of your `ask` rules names, a command that
  leaves the sandbox, the turn-end gate and a question of the agent.
- An allow counts once. The conversation shows each decision.
- With `permissions: auto` (the default) few calls reach these hooks; `pre_tool` sees every
  call.
- `!cmd` and sub-agents go through the same hooks. So do threads on a signed-in CLI
  (Claude, Codex): there `tools` matches `write_file`, `run_command`, or `cli` for
  anything else.

`scripts/hooks/connor-check.sh` in this repo is an opt-in `turn_end` hook that sends the
agent back when `connor check` has findings. It is not on by default because it is slow.

`/hooks` lists the thread's hooks (without a thread: those of the next one) with the folder that lists each one and its last
result: blocked, allowed, context, failed or ok, when, and the first line of the text. The last
result is kept in memory per process (`connor tui`) and is keyed by event, command and
tools.

## Component checks

`checks` in `.connor.jsonc` verify a component:

```jsonc
"checks": [{ "command": ["cargo", "test", "-q", "-p", "connor-cli"], "timeoutSecs": 300 }]
```

When a turn ends, Connor runs the checks of each component (deepest `.connor.jsonc`) that
the turn wrote into. A failure is shown to you and sent to the model as a `[check]` note in
its next request. It never blocks the turn. Default timeout: 300 s.

## Prompt prefix and suffix

`prompt` in `.connor.jsonc` puts fixed text around the system prompt and around each of
your messages:

```jsonc
"prompt": {
  "systemPrefix": "You work on the core library.",
  "userSuffix": "Run the tests before you finish."
}
```

Fields: `systemPrefix`, `systemSuffix`, `userPrefix`, `userSuffix`, and `files` (see
[What goes with your messages](#what-goes-with-your-messages-context)). Each text field is
a string, or an array of strings joined by a blank line. `files` lists repo-relative files
whose text goes with every message, in the system prompt. Values from the root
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

Rule files over `rules.budgetTokens` estimated tokens (default 128000:
`CONNOR_RULES_BUDGET_TOKENS`) give one notice: they are re-sent every turn.

### Memory (`connor memory`)

`MEMORY.md` at the repo root holds one line for each thing the agent must keep,
`connor memory add "<text>"` appends one and `connor memory list` prints them.
In the TUI, use `/memory add <text>` to append a line and `/memory` or `/memory list` to show the file.
Every thread of the repo gets the file once in its system prompt, as a part that is not a
rule file: it does not count against the rules budget, and `/context` can turn it off.
A CLI thread (an agent CLI with its own prompt) gets it in the `[context]` note
(`PromptParts::lasting`), so it reads no rules by itself.
A thread in a worktree uses the file of the checkout that owns the worktree, so it sees a new
line at once. A file that is over 16 KB, is not text, or is a link out of the repo is not used:
the thread gets a notice, and `add` leaves the file as it is.

## Session inspector

In `connor tui`, open `/trace`. The calls are at the left, the sections of the picked call at the right.
→ or Enter goes to the details, ← or Esc goes back; ↑ and ↓ move in the pane that has the keys.
In the details, Enter folds or opens the picked section, and PgUp and PgDn move one page.
Use / to search and n or N for the next or previous match; a match opens its section.
The search also finds the label, time and model of a call; such a match picks the call in the list.
Use [ and ] to change threads, f to cycle through all calls, context changes and errors, and r to reload.
Below 72 columns, one pane shows at a time; PgUp and PgDn then move through the calls while the list shows.
Times are UTC.

For saved threads, Connor stores the system sections and new inputs of each API step,
or the prompt it passed to the CLI adapter for a turn, with the reply or error.
This is a local record of Connor's messages. It omits image bytes and provider internals.
An agent CLI keeps its internal calls private. Older messages have no prompt snapshot.
The file `~/.connor/repos/<repo>/threads/<id>.trace.ndjson` can contain private prompts,
file content and tool results. Deleting the thread removes the file.
A system prompt that did not change is stored once: later calls name it by its hash.
At 64 MB the oldest calls are dropped.

## Scope context pack (#724)

Each thread also gets a scope context pack in its system prompt, after the rules and
before the goal. Connor builds it the same way for every start (`connor tui`,
`connor chat`, ACP), the first time it builds the thread's system prompt. `connor context
<folder>` prints the same pack for a component folder. The thread keeps
it, so the system prompt stays the same (and the prompt cache stays valid) while the thread
runs; a new scope (an "allow always" grant) gets a new pack. A repo with no `.connor.jsonc`
gets no pack.

| Section | What it holds | Token budget |
|---|---|---|
| `pack: about` | What the pack covers, the budgets, and the tools for the rest. | – |
| `pack: spec` | `.connor.jsonc` metadata and `.connor.md` of the scope and each parent, nearest first. | 3000 |
| `pack: children` | Title, one-liner and the dependency restrictions (`uses`, `never`, `never direct`, packages, `effects`, `forbid`) of each direct child component. | 500 |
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
- Agent CLI threads (#960): the pack goes with the first message as a `[context]` block
  (`LastingNote`); each section is kept by digest in the session's record, so a new session
  gets the pack once, a changed section is sent again, and turning a section off in
  `/context` removes it. `/context` lists the sections Connor sends and says that the
  agent CLI's own prompt, tools and file reads are private to it.
- Local rules on access (#960): when a read or write tool (`read_file`, `write_file`,
  `edit_file`, `list_dir`, `load_rules`) names a path in a component below the thread's
  scope, the tool result gets a `[context]` block with that component's `AGENTS.md` (or
  other rule files), `.connor.jsonc` metadata and `.connor.md` spec (budget 1500 tokens).
  The thread keeps the component in `loaded_components` (saved), so it is sent once.
  `clear_context` resets it. When pruning, compaction or a handoff cuts the block, also in
  part, the component is forgotten (`forget_cut_rules`) and the next access adds it again. Paths, secrets and symlinks use the same checks as the pack.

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
  starts it again from the current config.

## Compaction and handoff

Once a model call uses more tokens than the context window (`--compact-at`, or `/window` in
`connor tui`; default: the model's own context window, or never when the catalog has none; 0 = never), Connor makes the context smaller before the next
call, in two steps. `/window <tokens|max>` saves `context.window` in the user settings and
refuses a value above the selected model's context window (from the model catalog when the
provider reports it; a CLI instance sets its own window).

1. **Prune** (no model call). Connor shortens old tool results of the current turn,
   oldest first. The last 4 tool steps stay as they are. A result longer than 1500
   characters keeps its first and last 20 lines (600 characters at most each) with a
   `[… N lines / M chars pruned by Connor to save context …]` marker. Connor stops when
   the estimate is below 70% of `--compact-at`. You see "pruned N old tool results
   (X → Y chars)".
2. **Compact**, only if the estimate is still over `--compact-at`. Connor puts older
   history into a summary (in the system prompt, editable). The cut is at your latest
   prompt, also when that prompt joined tool results (after a cancel or the step limit);
   those results then go into the summary. If the current turn is the whole history (one prompt, many tool calls), the
   cut is at a finished tool step inside the turn: the last 4 steps stay, and the
   history then starts with a note "[Connor] Earlier steps of this turn were
   summarized; continue the task." that repeats your prompt verbatim.
   A summary that is cut off is asked for once more, shorter. When that one is cut off too,
   or the model refuses, the thread keeps its messages and the run ends with an error.

The thread saves where the turn starts, and which tools it called and files it wrote in
the steps that a cut removed (`agent/threads/turn.rs`), so limits and checks still count
them. Older logs have no such record: Connor then looks for your latest message.

A reply that fills the model's own context window (Anthropic stop reason
`model_context_window_exceeded`) is cut off. Connor then compacts at the same cut, whatever
`--compact-at` says, and the run goes on. With nothing to compact the run ends with
"stopped: the model's context window is full". At most 5 cut-off replies in a row go on.

`/compact` uses the same cut: at the latest prompt, else inside the turn. Pruned results
and the cut are saved: the thread log is append-only, so the state record keeps the
changed messages and Connor applies them on load.

## Reopening a thread

`connor acp` refuses `session/load` for a session while its prompt runs. When a load fails,
the open session stays as it was.

A thread opened again (TUI, `connor acp` `session/load`) shows what the live run
showed:

- Tokens: the footer and `/status` show the same numbers, from the thread log: `ctx` is
  the tokens of the last model call (input incl. cache + output), `tok` the sum of all
  calls.
- `!cmd`: the command and its `run_command` result. `@path`: one `attached: N files (…)`
  line (and `not attached: …` for binary or too large files) instead of the `[context]
  [file …]` notes. `[hook]` and `[check]` notes are not shown; the hook and check lines
  are.
- Notice lines: each run event the TUI shows as a line (notices, compaction,
  pruning, scope widened, hooks, checks, delegation, step limit, cut-off reply, refusal) is a
  `notice` record in the log with the number of messages before it, and shows at that
  place. The TUI also logs its `error: …` and `stopped: …` lines. Notices of compacted
  messages are dropped with them. Logs from before these records load without notices.

In `connor tui`:

| Command | Does |
| --- | --- |
| `/compact` | Compact now. |
| `/context summary` | Print the summary (`/context summary edit` edits it). |
| `/handoff` | Start a new thread with the same scope and goal, seeded with the summary, and switch to it. Your queued messages go along. A handoff that you cancel, or that fails, makes no thread. |

Attached images go to the summarizer as `[image: name, W×H]` only (no bytes).

## Images

A user message can carry images (TUI `@image.png`, ACP image blocks;
see [Images](interfaces.md#images)). Limits: PNG, JPEG, GIF or WebP, ≤ 5 MB each, ≤ 8
per message. Connor saves each image as `~/.connor/repos/<repo>/attachments/<thread>/<sha256>.<ext>`
in the main tree and keeps only the reference in the thread log, so the log stays small
and readable. Before each model call Connor reads the files into the request: Anthropic
`image` blocks (base64), OpenAI / OpenRouter `input_image` (`data:` URL). A fork keeps
the references, so it shows the same images. Images go to Anthropic, OpenAI, OpenRouter
and the agent CLIs (ACP image blocks; one that takes no images gets the name); a provider error about images (e.g. a model without vision) is reported as
`model … did not accept the attached image(s)`.

## Context preview

Before you send, see exactly what the model gets:

- `connor chat` prints a line when the thread opens:

      ≡ context ~225 tokens: instructions 119, AGENTS.md 412, ...

- TUI: `/context` (see below). "Connor's instructions, rules and tools" lists the parts of
  the system prompt with token estimates and the tools (MCP tools are added once their
  servers start); "See all of it as the model gets it" shows the whole text. The pack comes
  from the code index, which takes a moment to read in a large repo: `connor tui` reads it in
  the background when it starts.
- `connor context <folder>` prints the pack of a component folder.

### What goes with your messages (`/context`)

`/context` in `connor tui` lists what the agent reads besides your message, by how long it
holds. It is for the open thread or, before the first message, for the next one.

| Group | Holds | Where it is saved |
| --- | --- | --- |
| Next message only | then it is removed | the thread |
| This thread | until you remove it | the thread (`prompt_parts`) |
| Every thread, this project | until you remove it; only you have it | `~/.connor/repos/<repo>/context.json` |
| Every project | until you remove it; only you have it | `~/.connor/context.json` |
| Everyone in the repo | text before and after each message, and files | `prompt` in `.connor.jsonc` |
| Already there | the conversation; for a model of Connor's own loop also Connor's instructions, rules and tools | |

Enter opens the text in Connor's own vim editor (`:w` saves, `:q` goes back to the list),
Ctrl+G opens it in `$VISUAL` / `$EDITOR` instead, and saves what you saved there. Space turns
it off or on for this thread, `x` removes it, ← → makes it hold for fewer or more threads.
"+ Add text" and "+ Add a file" ask in a small list, where ← → chooses for how long: `next`
(text only), `thread`, `project` (the first choice) or `everywhere`. For a file outside the repo type (or paste) a path that starts with `~/`, `/` or `../`:
the list shows that folder, and Enter opens a folder or adds a file. Words after `/context` open the list and stay in the message box; it has no
subcommands. Nothing can change while a run is in progress or a request waits.

    // .connor.jsonc
    "prompt": {
      "userPrefix": "Be brief.",
      "userSuffix": "Run the tests before you finish.",
      "files": ["docs/style.md"]
    }

Both `context.json` files can have comments, and you can edit them by hand. The commands that
update the comments of `~/.connor/settings.jsonc` (see [Settings](#settings)) also make
`~/.connor/context.json`, with every key and its comment, and keep those comments up to date.
The file of a project is made when you first add something for it:

    // ~/.connor/context.json
    {
      "texts": ["Be brief and concise."],
      "files": ["~/notes/style.md"]
    }

Limits: 8 texts and 8 files for each group, 8 files in `.connor.jsonc` (root to scope), 16 KB
each; never a `.env*`, `.git`, `.ssh` or `.gnupg` path. `prompt.files` cannot name a file
outside the repo: only you can add one, so a repo cannot read your files. A file of the thread is sent as it was when you
added it or changed it in the list; a file of another group is read again each time. A file
that cannot be read shows so in the list and is left out.

**How it is sent.** A model of Connor's own loop gets texts and files in the system prompt
after the pack, so the prompt cache holds until something changes. Claude, Codex and OpenCode
have their own system prompt and keep the conversation, so Connor sends them the texts and files
with your next message, and after that only what changed (`acp/client/lasting.rs`; the thread's
state record says what the session has). Limits there:

- When you remove a text, the agent is told so, but it can still remember it.
- When the agent shortens its conversation, it can lose a text. Change it to send it again.

The text before and after goes around each message for every agent. A command of the agent CLI
(`/compact`) goes alone.

**Parts of Connor's prompt** (rule files, component statements, pack sections) have the same
switch in their own list, under "Connor's instructions, rules and tools". The instructions,
plan mode, goal and summary cannot be turned off. A part that is off is listed with its size
and is not counted.

**The conversation**: the summary, and every message, reply and tool result. The model reads
the new text from the next message on. A tool call can only be read, because its result
answers exactly that call. An emptied text becomes `[removed by the user]`. The thread log
keeps the old text and adds the change (`rewritten_messages`); the chat on screen keeps the
old text until the thread is opened again. The next call costs more once, because the prompt
cache starts again at the changed place. Claude, Codex and OpenCode keep the conversation
themselves, so there it can only be read.

### Context across fork, compact and handoff (#728)

- **Fork** and **handoff** keep the switches and pins (`AgentThread::carry_context_from`).
  They keep the pack only when the scope stays; a fork on another scope builds its own
  pack.
- **Compact** summarises only the messages. The summary prompt says the system prompt
  (rules, pack, pins) stays and must not be repeated.
- **Handoff** to an API model: the pack and pins stay in the system prompt. To a CLI
  instance: the first prompt of its new session gets the pack sections that are on as they are
  (not summarised), within a quarter of the handoff budget, and the texts and files for every
  message.
- An accepted **change request** (`request_change`) starts a thread on the target
  component, so its pack has the target's spec. The `[context]` note adds the code edges
  between the requester's component and the target, both ways, with one `file:line` each,
  from the index on disk (`ScopePack::boundary`; no indexer runs).

### Context use (#728)

Each thread records `context_use` (saved in the state record): tool calls per tool, and
per pack section the tool calls whose input names a path, `file:line` file, `Type::member`
or type-like name that the section lists (the scope folder and its parents do not count).
It is an estimate, to tune the budgets. No budget changes on its own.

## Decision log

Each decision you make on a suggestion (approve or reject an inferred edge, a review
answer, allow once / allow always / deny) appends one JSON line to
`~/.connor/repos/<repo>/feedback/decisions.jsonl`. It stays local and holds no file contents, tool
output or secrets. Read it with `/feedback` (counts by source and decision, and the last
20 records). Turn it off with `CONNOR_FEEDBACK=off`.

## Goal and title

`/goal` shows the thread's goal; `/goal <text>` changes it. The model gets the new goal
from its next call. `/rename <title>` gives the thread a title for thread lists and trees
(title, else goal, else the first message); the model does not see it, and `/rename -`
removes it. Both append a header record to the thread log; the last one wins.

## Settings

Some `CONNOR_*` variables can also be set in files. Each key takes its value from the
first source that sets it, highest first:

1. managed `~/.connor/settings.managed.jsonc`. A key here is locked: the sources below
   and the `--provider` / `--model` / `--effort` flags cannot change it;
2. the `CONNOR_*` variable;
3. repo-local `.connor/settings.local.jsonc` (git-ignored, this machine only);
4. repo-shared `.connor.jsonc` at the repo root (committed);
5. user `~/.connor/settings.jsonc` (the first `connor tui` or `connor chat` makes it, with
   examples as comments). `connor init` and each `connor tui`, `connor chat`, `connor usage`,
   `connor worktree` and `connor spec replay` start bring the comments of each key up to
   date: missing ones are added, and old ones that Connor wrote are replaced. Your values and
   your own comments stay, and a file that does not parse is left alone;
6. the built-in default.

| Key | Variable | Default | In `.connor.jsonc` |
| --- | --- | --- | --- |
| `model.provider` | `CONNOR_PROVIDER` | `anthropic` (or `openai`, `openrouter`, an API instance `<provider>:<id>`, a CLI instance `cli:<id>`) | no |
| `model.name` | `CONNOR_MODEL` | the provider's default | no |
| `model.effort` | `CONNOR_EFFORT` | `high` | no |
| `model.fallback` | `CONNOR_FALLBACK` | `off` (see [Rate limits](#rate-limits-and-fallback)) | no |
| `notify` | `CONNOR_NOTIFY` | `on` (or `off`, `blocked`, `done`) | no |
| `worktrees` | `CONNOR_WORKTREES` | `on` | no |
| `feedback` | `CONNOR_FEEDBACK` | `on` | yes |
| `index.skip` | `CONNOR_SKIP_INDEX` | none (`typescript`, `rust`, `python`, `go`, comma-separated: like `--skip-index`) | no, nor `.connor/settings.local.jsonc`: `~/.connor/settings.jsonc` only |
| `tools.fetch` | `CONNOR_FETCH_TOOLS` | `ask` (`on`: fetch the pinned indexers (rust-analyzer, scip-typescript, scip-python, scip-go) without asking; `off`: never ask) | no, nor `.connor/settings.local.jsonc`: `~/.connor/settings.jsonc` only |
| `permissions` | `CONNOR_PERMISSIONS` | `auto` (calls that need approval run without asking; `ask`: they stop and ask; see [Permissions](#permissions-auto-or-ask)) | no, nor `.connor/settings.local.jsonc`: `~/.connor/settings.jsonc` only; the `mode` of `~/.connor/permissions.jsonc` comes after the variable and before `~/.connor/settings.jsonc` |
| `threads.cliRuns` | `CONNOR_THREADS_CLI_RUNS` | `10` (runs of children on CLI instances one lead thread may start; `0` = none; see "Lead threads") | no, nor `.connor/settings.local.jsonc`: `~/.connor/settings.jsonc` only |
| `rules.budgetTokens` | `CONNOR_RULES_BUDGET_TOKENS` | `128000` (estimated tokens of the rule files before the warning that they are re-sent every turn; see [Rules](#rules)) | yes |
| `steps` | `CONNOR_STEPS` | `short` (`each`: one line for each step; `full`: with its output; how the TUI shows the agent's steps at the start, Ctrl+O switches) | no |

`model.provider` may name a provider instance from `~/.connor/providers.jsonc` (#669):
`openrouter:work` (an API instance, its own key only, with `model.name` or the provider's
first curated model) or `cli:claude-work` (a CLI instance). New threads with no provider
then start on it (`model.name` is then the tool's model): `connor chat` without `--provider` / `--instance`, and `connor tui`
until `/model` picks another default. `--provider` still picks a provider's own key. An
instance that is not in the providers file (or has the other kind) is an error that names
the setting: a new thread without a provider is refused with it, and `connor chat` /
`connor tui` stop with it; no other account is used instead. One-shot asks without a
chosen model (`/review`, `/bisect`) need an API model, so with a CLI default they say so;
`connor init --auto` says to use `--instance`. A managed
`model.provider` lock may name an instance too: other choices (flags, `/model`, the picker,
`connor chat --instance`) are refused unless they are that same label.

Keys are nested objects; `true` / `false` mean `on` / `off`. `notify` is a value, or an
object with `kinds` (the value):

    // ~/.connor/settings.jsonc
    { "model": { "provider": "openrouter", "name": "openai/gpt-5-nano" }, "notify": false }

    // .connor/settings.local.jsonc
    { "notify": { "kinds": "blocked" } }

A per-machine key ("no") in the committed `.connor.jsonc` is ignored. No setting runs repo
code. Only `permissions` and your own `hooks` change what asks for approval, and both count
from user-level sources only (see [Hooks](#hooks)). `mcp` and `checks` stay in `.connor.jsonc`
behind the repo trust gate; `scripts` and `copy` may also be in the main checkout's
`.connor/settings.local.jsonc` (see "Setup and archive scripts, ports"), behind the same
gate; `CONNOR_SANDBOX`, `CONNOR_TURN_GATE` and `CONNOR_TRUST_REPO` are variables only.
`connor init` adds `.connor/settings.local.jsonc` to `.gitignore`.

`/model`, `/effort` and `/window` in `connor tui` save the choice in `~/.connor/settings.jsonc`
(`model.provider`, `model.name`, `model.effort`, `context.window`; comments stay), so the next start has it. The
flags of one start are not saved. When a variable or a repo-local file wins over the saved
value, a notice names it. A file's `model.name` counts only while the `model.provider` of the
same file is the provider in use.

A locked model key also holds in the TUI (`/model`, `/effort`): the model picker shows
each locked key with its reason and disables the choices it refuses. A managed, local or
user file that is not valid JSONC stops every `connor` command (exit 2).

`connor config show` prints each value; `--origin` adds the layer and file of each value
and each value it hides, with the reason (`overridden by local (…)`, `locked by managed
settings (…)`, `a per-machine key: …`).

### Usage and cost

Each thread sums the tokens of its model calls. The thread list in `connor tui`, the
`connor tui` status line and `/status` show the tokens and an estimated cost in US
dollars. `connor usage` sums the saved threads per provider instance and model;
`connor usage --prices` prints the price table.

Costs are estimates, never a bill: they use the built-in list prices of the date in
`PRICES_AS_OF` (`apps/backend/src/llm/prices.rs`, now 2026-11-10), the thread's current
model for all its tokens, and no discounts, batch tiers or long-context surcharges.
OpenRouter models use the price of the model id after `vendor/`. A model without a price
shows `cost n/a`. CLI provider instances (`cli:<id>`) report no tokens, so their tokens and
cost are `n/a`, never a guess.

CLI quota windows (#669): a CLI instance row (`connor usage`, `connor providers`) shows
the last 5-hour and weekly subscription windows its ACP adapter reported, as reported
(`utilization`,
`status`, reset time, when Connor saw it), else `n/a`. Connor asks for nothing (no
session, no login): it keeps what a turn's `usage_update` `_meta` carried, per instance,
in `~/.connor/repos/<repo>/cli-quota/<id>.json`, so a value is as old as its `seen` time and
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
model picker (`/model`) lists the providers and agent CLIs; Enter opens the models of one, Esc goes
back. It has every model of each provider with a key, from the provider's own
`GET /models` (the curated ids first), and of each agent CLI that is ready. To read a CLI's
models Connor starts its adapter once in an empty folder of its own, opens a session, reads the
model selector and stops the adapter; no prompt is sent. The saved lists show at once
(`~/.connor/repos/<repo>/model-catalog.json`, CLIs as `cli:<id>`); one older than a day is read
again in the background when the picker opens. A list that does not load says why, and the
last list (else the curated ids) stays.

Type to search by id or name (in the provider list a model's name finds its providers), Ctrl+R
reads all lists again. A CLI's model (`/model cli:codex/<model>`) is kept on the thread and selected in
each of its sessions; **Default** leaves the choice to the instance's `model` setting, else the
CLI's own. A provider without a key is one row: Enter asks for the key.

`/login <provider>` sets an API key for the running Connor process only. The terminal UI
asks in a masked prompt.

- The key is held in memory in the model client pool. It is never written to disk (not in
  the thread log, the input history or any state file), never logged, and never sent back:
  every answer says only where a key comes from. It is gone when Connor stops.
- It replaces the environment key of that provider. Threads use it from their next
  request; a thread on that provider can be created at once. When the default provider
  had no key at startup, a `/login` key for it makes the default model usable.
- `/logout <provider>` forgets it. An environment key cannot be cleared
  from Connor: unset it and restart.
- Structured asks (`/init`, `/review`, `/bisect`, `connor init --auto`) get their client
  from the same pool on each ask, so they use the `/login` key of the default provider at
  once, and work when that provider had no key at startup.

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
  show --origin` lists each API instance's base URL and its source.
- The file never holds a key. `keyEnv` names the environment variable that holds the key
  (`A-Z`, `0-9`, `_`; a value that looks like a pasted key is refused without echoing it).
  Without `keyEnv`, only `/login openrouter:work` (memory only, as above) gives it a key.
  `env`, `command` and `mode` are for CLI drivers only.
- An instance uses only its own key. It never falls back to the provider's key, to
  another instance, or to the `/login` key of another account: without its key, a thread
  on it stops with "no key for openrouter:work; set OPENROUTER_WORK_KEY or use /login
  openrouter:work".
- Where it shows: `connor providers` and `/providers` list each instance and its key
  source; the TUI model picker and `/model` show an instance with a key as its own group
  of the provider's curated models (`/model openrouter:work/openai/gpt-5`, or a bare
  model id stays on the thread's instance). `connor chat --instance work --model <id> "…"`
  starts a thread on it; `--resume` keeps it, and `--provider` moves the thread back to
  the provider's own key.
- A thread can move between the provider and its instances at any time (same history;
  raw items replay to the same provider). Usage and cost (`connor usage`) count per
  instance: the instance column shows `openrouter:work`.
- A managed `model.provider` lock (for example `openrouter`) also refuses its instances.
- The default model (`model.provider`) is a provider, not an instance; `delegate`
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
  turns get no `delegate`; `connor tui` CLI turns get `delegate`, `propose_plan` and
  `todo` over the turn's MCP server (see below). The thread log keeps the user and agent
  text, and tool calls (cut to 4,000 characters) for display only: no model gets them.
- One-shot structured asks (#671): `/review`, `/init`, `/bisect` in `connor tui` on a
  CLI thread, and `connor init --auto --instance <id>` ask the instance with a read-only
  one-shot turn
  (`acp::client::CliOneShot`): a new session in an empty scratch folder (no repo files, no
  Connor MCP tools), every permission request refused (reads, writes, commands, fetches,
  other tools), and a 5 min limit (a timeout is an error and stops the adapter, never an
  answer). The agent's text is parsed as an API model's answer: one JSON object, its
  required keys checked, one repair ask. Tokens and cost are n/a.
- State reports: each turn reports `working` (with the agent's session id), `blocked`
  while a permission waits for you, and `idle` at the end, to
  `~/.connor/repos/<repo>/threads/<id>.cli.json`. Each report has a rising sequence number; a report
  not newer than the saved one is dropped. Thread lists (`connor tui` and the attention
  queue) show `working` or `blocked` from it while the turn's process holds the
  thread's writer lock, so a crashed turn does not stay `working`.
- The session is put in the pinned mode, where the agent asks before every write and
  command. An adapter that reports no modes, does not offer the pinned one, or leaves it
  during the turn is stopped (fail closed). Each `session/request_permission` goes
  through Connor's scope check: reads inside the repo and edits inside the scope pass;
  other edits, commands, fetches and unknown tools ask you; a mode switch is refused. No
  answer denies, and "always" is sent to the agent as "once", so no standing rule in the
  CLI can skip the check. When the agent asks several things at once, you see one request
  at a time; a cancel denies those that wait.
- `connor tui`: `/model cli:<id>` moves the open thread to the instance (a new agent
  session, seeded with the history handoff), or starts a new thread on it; `/model` lists
  the instances. A request of the CLI agent shows the usual permission prompt during the
  run; o / a / d answer it. Lists and the attention queue show the thread `blocked` while
  it waits (so notifications fire). Cancel denies a waiting request and sends
  `session/cancel`.
- What applies to a CLI turn: scope check and approvals (above), the write rules of
  Connor's own write tool (an edit of a `.connor.md`, `.connor.jsonc` or
  `connor-api.json` asks even inside the scope; a diff that changes a component's review
  fields is refused; a diff that changes a `holds` test asks), thread status and
  attention, notifications, cancel, worktrees, and the turn-end gate (with the evidence
  tests of the touched components) in part: new findings send the agent back once with
  the `[gate]` note; findings that remain are a notice, not a pause (the agent's session
  cannot wait once its turn ended). The gate's baseline runs before each turn while the
  gate is on. Connor's `permission_request` and `notification` hooks apply. What does not:
  its other hooks, component checks, plan mode, `!cmd`, `/compact`, images,
  and MCP servers from `.connor.jsonc` (the agent uses its own tools and
  config). An edit sent without a diff cannot be checked against `holds` tests.
- `delegate` on a CLI thread (#670): each turn gets one MCP server
  that offers `delegate { component, task }` (and `propose_plan`, `todo`, and the lead
  tools for a lead), passed in `session/new|load`
  `mcpServers` when the adapter takes HTTP MCP servers (`mcpCapabilities.http`; else a
  notice says the turn has no `delegate`). It listens on 127.0.0.1 on a free port for
  that turn only, and each request needs the turn's secret (`Authorization: Bearer …`,
  256 random bits); a request with a browser `Origin` is refused. The rules are those of
  API threads: a component inside the scope (not the scope itself), depth 2, 3 calls per
  turn, and a call whose component overlaps a running one waits for it. The child is a
  CLI thread under the caller (`delegated_by_call` `mcp-…`, same instance and worktree,
  cwd = the component folder) that runs like any run: its permission
  requests show in Fleet and the attention list, and the MCP call blocks until the
  child's run ends, then returns its last message and the summary line. A 2 h timeout,
  a stopped turn or a cancelled call returns "delegation interrupted; open thread <id>",
  never an allow; the child keeps its own run. A restart loses the call with the adapter
  process: the waiting children are kept in `~/.connor/repos/<repo>/threads/<id>.delegating.json`,
  and the caller's next turn starts with the interrupted result.
  A lead on a CLI instance also gets the lead tools from this server (#783; see "Lead
  threads", "CLI leads").
  `connor acp` (Connor as an editor's agent) runs CLI threads without this server.
- Account fallback is opt-in only: see [Rate limits and fallback](#rate-limits-and-fallback).

#### Cursor (`cursor-cli`)

Run `cursor-agent login`. Connor detects `cursor-agent` on PATH.
Use `connor tui --provider cli:cursor`. The native ACP server uses
`agent` for work, `plan` for planning and `ask` for one-shot requests.
Connor passes workspace trust to Cursor for trusted threads and scratch sessions.
Cursor's own permissions can affect which requests reach Connor.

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
- The thread gets a notice line (`connor tui`, kept in the thread log):
  `Rate limit hit (HTTP 429), resets at 2026-11-10 14:05 UTC (in 12 min): …`. The
  thread's state is `error`; until the limit resets (15 minutes when no reset was given)
  thread lists show `rate limit, resets in 12 min` (TUI). The next run of the thread
  clears it.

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
- Applies to new threads from `connor tui` (`/new`, `/issue`). `connor chat` does not
  fall back.
- A managed lock wins (owner decision in #76): when `~/.connor/settings.managed.jsonc`
  locks `model.provider` (which also covers its API instances, `openrouter:work`), no
  thread moves and the run ends with the usual rate-limit error; a target on another model
  than a locked `model.name` is skipped.

## Per-thread models

Each thread keeps its own provider and model. Every provider with a key is available.

- `connor tui`: `/model` picks the provider and model for the open thread or the next
  new thread; a fork keeps its own model. The provider in use is first; its models have
  their price per million tokens in and out; providers without
  a key and tools that are not ready are one row each under "Not set up".
- `connor chat --resume <id> --provider … --model …` moves the thread to that model from now on.

After a change to another model of the same provider, the history goes to it as it is.

### History handoff (#544)

A move to another provider or CLI instance (`/model` in `connor tui`,
`connor chat --resume <id> --provider …`) sends a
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
