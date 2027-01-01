# Interfaces

The terminal interfaces use the same agent loop and the same saved threads
(`~/.connor/repos/<repo>/threads/`). A thread started in one can be opened in another.

## Session data

Your threads, images, review queues, feedback log, input history and model list of a repo
are in `~/.connor/repos/<repo>/`. `<repo>` is the name of the main checkout and a hash of its
path; all git worktrees of the repo share it. `.connor-state/` in the repo keeps only what
belongs to the checkout: thread worktrees, locks, change requests and the repo id.

- **Older versions** kept this data in `.connor-state/`. `connor chat`, `tui`, `usage` and
  `acp` move it at their start and print how many files moved. No file is overwritten: when
  the new place has a different file of that name, the old one stays in the repo as
  `<name>.kept`. A thread that is open in an older Connor moves at a later start.
- **Moved repo:** Connor finds its data by the id in `.connor-state/repo-id`. A copy of the
  repo starts with no threads.
- **Deleted repo:** its data stays. `connor state list` marks it `(gone)`, and
  `connor state remove <name>` deletes it.
- `/delete` in the TUI deletes all files of a thread; images stay while a fork shows them.
- Without a home folder (`HOME` is not set) the data stays in `.connor-state/`.

## `connor chat`

One message to the agent, then exit. For an interactive session, use `connor tui`.

    connor chat "Add a test for hello"                 # one message, then exit
    connor chat --scope crates/core "Add a test"        # one message in a scope
    connor chat --resume fae9095922ca "Now the docs"    # continue a saved thread
    connor chat --list                                  # saved threads
    connor chat --diff fae9095922ca                     # what a thread changed
    connor chat --remove-worktree fae9095922ca [--force]

When a thread opens it prints the thread id, scope, model, worktree and a context summary:

    thread fae9095922ca · scope `crates/core` · anthropic claude-opus-5-5
    worktree .connor-state/worktrees/fae9095922ca · branch connor/fae9095922ca (Connor never merges it: ...)
    ≡ context ~225 tokens: instructions 119, ...

Other options: `--goal`, `--provider`, `--model`, `--effort`, `--max-steps` (default: no
limit; 0 = no limit), `--compact-at` (default: the model's own context window, never when unknown), `--no-worktree`, `--root`. `--resume <id>` without a
message answers a pending approval. See [agent.md](agent.md).

## `connor tui`

`connor tui [--scope DIR] [--resume ID] [--goal G]` opens a full-screen UI (ratatui) over
the same agent loop and thread store as `connor chat`. It has three views at full width;
`Tab` goes to the next one:

- **Chat**: the conversation. What the agent only read or ran between two replies is one
  line (`Looked at 14 things, ran 2 commands, 1 failed`); an edit and a step that waits for
  you keep their own (`Edited src/a.rs  +2 −1`). `Ctrl+O` shows more: first a line for each
  step, then also what each one printed, then the short view again. The `steps` setting
  (`short`, `each` or `full`) says which one it starts with.
  A [plan](#a-plan-of-the-agent) is a list of short steps.
  Below it the message being written, and what goes on (the current step of the todo list,
  the queue).
- **Changes**: the files the open thread changed, with the diff of the chosen one. Enter
  reviews or applies them, or undoes one file.
- **Fleet**: "+ New fleet", then every thread: first the ones that need you with what they wait for, then the
  working ones, then the rest (forks and delegated threads under their parent). Type to
  filter, Enter opens, `/` shows what else can be done with it. A lead shows its
  [workers](#a-lead-and-its-workers) under it.

The top bar names the thread, the views and how many threads wait for you. The row above the
keys says where the agent works: the directory, the Git branch, and `worktree` or `main
checkout` (not below 80 columns). A message of two rows covers it for a moment. The bottom line
shows the keys that work now and, at the right, the thread's tokens (`↑` sent, cached ones
too, `↓` received), the average output speed (`tok/s`), the size of the last
call and the estimated cost. A narrow terminal drops them in that order, so the cost stays
longest. For a Claude or Codex thread the numbers are the agent's own: the context against what it
can hold (as it grows), and at the end of each turn the tokens and the cost of the whole
conversation (Codex tells no cost). With a subscription the cost is what the API would
charge, not a bill. The speed
is the output tokens divided by the time of the model calls (the wait for the first token
and retries count; tools and questions to you do not). It is saved with the thread.

The line above the message says what runs the thread, at every width: the provider, the
model and the effort (`Anthropic → claude-opus-5-5 → high`). A provider without an effort
setting shows none (`OpenRouter → openai/gpt-5-nano`). A CLI instance shows its name, then the
model and effort that its agent reports (`Claude (CLI) → opus → high`), from the first
message on.

During a run, the line above it says what Connor does now (`Editing src/x.rs`, `Running
cargo test`, `Thinking`, `Writing a reply`, `Waiting for your answer`), how long that
takes and, at the right, how long the run goes. The mark at its start turns while the run
is alive; after a long silence the line says `nothing new for 3 min`.

On the start screen, ↓ opens the recent threads; Esc or any other key closes them.

Each color has one meaning: cyan is active or chosen, yellow waits for you, green worked,
red failed or loses data, magenta is code or a command, gray is side text. A provider's
name has its own color. A mark or the words always say the same, so you can read the
screen without the colors. Most of them are your terminal's own colors and follow its theme.

The model runs in the background; events show as they arrive. Linear agents and CLI instances (`claude`, `codex`) run as background threads, including lead
children and delegates.
Without `--resume`, the first message starts a
new thread in `--scope`. When Connor ends, it prints the command that opens the thread again. Also: `--provider`, `--model`, `--effort`, `--max-steps`,
`--compact-at`, `--no-worktree`, `--root` as for `connor chat`.

| Key | Where | Action |
| --- | --- | --- |
| Enter | everywhere | send the message, open or confirm the choice |
| Esc | everywhere | go back one step: close what is open, leave Changes or Fleet; with nothing open, stop the run (a running command or model call stops at once) |
| Tab | everywhere | next view: Chat, Changes, Fleet |
| ↑ ↓ | everywhere | move the choice; in the message, earlier and later messages of this thread |
| PgUp / PgDn, mouse wheel | everywhere | scroll, also while the agent waits for an answer. In the chat the wheel never changes the message, and new output does not move what you scrolled up to. To select text with the mouse, hold Shift (Option in iTerm2, Fn in Terminal.app), or use `/copy` |
| / | empty message, Changes | the menu, a short list above the message: the common commands first, ↓ goes on to all of them; type to filter, Enter runs, Tab completes, Esc closes. A command that needs words (`/rename`, `/issue`, `/login`) asks for them in a list of its own, as "Send it a message" in Fleet and "Write another answer" in `/bisect` do; the message you were writing stays |
| / | Fleet | what can be done with the chosen thread |
| 1-9 | a choice (a permission, a question from the agent, a confirmation) | pick that option. Letters never answer: they start a message |
| Shift+Tab | everywhere | plan mode on / off |
| Ctrl+O | everywhere | show the steps in short, one line each, or with their full output |
| Paste | everywhere | the text goes into the message with its line breaks and is not sent; it never answers a question. In a field of one line the line breaks become blanks. A terminal without bracketed paste sends the text as keys, and there a line break is Enter |
| Ctrl+C (Cmd+C where the terminal sends it) | everywhere | clear the message (↑ brings it back). With no message: stop the run; idle, press twice to quit |
| Ctrl+Q | everywhere | quit (during a run: stop, then quit). A second Ctrl+Q, or 10 s, ends without waiting for the runs; no run starts after the first one. Closing the terminal and SIGTERM do the same, for at most about 10 s |
| Alt+Enter, Ctrl+J (Shift+Enter where the terminal reports it) | message | new line |
| `!cmd` + Enter | message | run a command through the agent's gate; the output goes with the next message (`!!text` sends `!text`) |
| @ | message | file picker: ↑ ↓ choose, Enter or Tab inserts `@path `, Esc closes. The list keeps its height while you type (see [`@path` mentions](#path-mentions)) |
| ? | empty message | help: every key and command |
| Enter | message, during a run | send the message: Connor reads it after its current step. An agent CLI other than Claude or Codex may not take it: then it starts when the run ends done |
| Ctrl+R | message | search earlier messages: type to filter, Ctrl+R older, Enter use, Esc cancel |
| Ctrl+G | message, in-app editor | write in `$VISUAL` / `$EDITOR` (fallback `vi`); a non-zero exit keeps the text. From the in-app editor, a changed text is saved |
| Ctrl+S | message | put the draft aside; on an empty message, bring it back |
| Ctrl+L | everywhere | draw the screen again |
| Ctrl+Z | everywhere | suspend to the shell (Unix only); `fg` comes back |

### A plan of the agent

In plan mode the agent ends with a plan. The chat shows its title and short steps, and when
the run ends it asks "Start this plan?":

1. **Approve and start**: plan mode goes off, the steps become the to-do list, and the agent
   starts.
2. **Edit plan**: change the title, steps, files and order as text in the in-app editor. The
   question comes back, and the agent works from your version. `/plan edit` does the same.
3. **Ask for a change**: write what to change; plan mode stays on.
4. **Show details**: the files of each step and how the plan is checked.
5. **Keep planning** (Esc): the plan stays, nothing starts.

A letter starts a message, as "Ask for a change" does. `/plan approve` starts the plan later,
also after you open the thread again.

Requests: when the agent needs you, a panel opens under the transcript with the edit or
the command and its options. "Allow every edit in `<folder>` from now on" names the folder
the thread may then write in. "Don't allow it, and tell Connor what to do instead" refuses
the request and sends your next message. A request that appears while you have a draft
does not take the keys: one line above the message says what it wants, and it opens when
you send or delete the draft, or with Esc. On a short screen it gets all the rows. While the in-app editor is open, its status line shows
"Connor waits for your answer" and the request opens when you close the editor. If a refusal
or its message cannot be sent, the message stays in the input.

Unsaved editor text: when Connor ends while the in-app editor has unsaved text, it writes the
text to a private file in `~/.connor/repos/<repo>/unsaved/`. It never writes over the edited
file. The first line of the private file names the edited file; your text follows. The next start and the next edit of that file show the path. Delete the file when you do
not need it.

Queue (#781; docs/agent.md "Message queue"): each message sent during a run waits in the
thread's queue, which the thread store keeps (so the TUI, a lead and the queue file see the
same list, and it survives a restart). Connor reads your messages after its current step,
and they show in the conversation at that place; so do Claude and Codex. After you stop a
run, the messages that wait go along with your next one.
When the agent has answered but a command or sub-agent of its still runs, the status line
says "In the background: …": write as usual, the agent answers and the work goes on; Esc
stops the work (docs/agent.md "Background work").
`/queue add <text>` always waits for the end of the run.
When a run ends, the first message that still waits starts the next run: after a done run,
the step limit and a hook block. A request for your permission holds the queue until you
answer; a cancel or an error keeps it for you, and the TUI says how to go on. `/queue` lists it (a lead's or the CLI's messages are
labelled; a lead's wake notes show as `wake: N threads ended`, #780, see
docs/agent.md "Lead threads"), `/queue send` starts the first message now, `/queue drop <n>` drops one,
`/queue clear` drops all. History: in memory and in `~/.connor/repos/<repo>/tui-history.jsonl`
(git-ignored, last 500 entries, no repeats in a row).

### A lead and its workers

Each thread that you start can lead others. In the Fleet view (`/fleet`, Tab), a lead has a
total line and one row for each thread that it started:

```text
 › Split the work                                    3m ago
   1 needs you, 2 working, 1 done                ~$0.48/$10
     needs you  apps/web         Wants to run gi…    3m ago
     working    apps/backend     Editing par… 2/5  just now
     working    …tui/controller  Thinking          just now
     done       docs             Added the page …    9m ago
```

- **Total:** the workers by state, the estimated cost, and the CLI runs used of
  `threads.cliRuns`.
- **Row:** the state (`needs you`, `error`, `stalled`, `working`, `stopped`, `done`, `idle`),
  the component, what the worker does now with the count of its to-do list, the speed, the
  cost, and the changed files. A worker that stopped shows its last reply.
- **Width:** a narrow terminal drops the speed, then the changed files, then the cost. `/`
  shows all values.
- **Updates:** what a worker does now changes at once. The other values change when a run
  starts or ends, and every 5 s.
- **Order:** the workers that need you are first, then those with an error. The others stay in
  the order in which they started. The choice stays on its thread.
- **CLI workers** report no tokens: speed and cost are `n/a`.
- **Details:** the speed, cost and changed files of the chosen worker are under the list (on a
  screen of 14 rows or more), and in its `/` menu.
- **`/` on a worker:** send it a message, answer its request, stop it (after a question), or
  see its changes. Enter opens a worker that does not run. For one that runs, Enter shows this
  menu.
- **`/` on a lead:** stop the threads it started (or the lead too), go on with an interrupted
  wait, or "Continue it when its threads end" (off by default, only you set it;
  docs/agent.md "Lead threads").
- **Message:** a worker that runs reads it after its step. A CLI worker reads it when its turn
  ends. A worker that waits for you reads it after your answer. Another worker starts a run.

#### A new fleet

Enter on "+ New fleet", the first row, opens the in-app editor:

```markdown
# Goal
Rate-limit the API

## Worker 1
component: apps/api
task: Add the limiter.

## Worker 2
component: apps/web
after: 1
task: Show the limit.
```

- **Only a goal:** the default model drafts the workers, and the draft opens in the editor.
- **Checks:** a save refuses an unknown component, a circle of `after`, and two workers that change
  the same component with no order. A fleet has at most 10 workers.
- **Start:** Connor asks after the editor closes. Nothing starts before you confirm.
- **`after: N`** (one worker): the worker starts from the last commit of worker N, when N is done
  and has no uncommitted changes. Else the lead's details say what it waits for.
- **A deleted worker:** a worker that waits for it does not start by itself. The lead's `/` menu
  starts it without that work, or cancels it.
- **`mode: plan only`:** the worker reads and plans, and changes nothing.
- **Limits:** 5 workers at once and the CLI run cap of a lead apply.
- **After a restart** no worker starts by itself: use "Start the workers that wait" in the lead's
  `/` menu. Stopping the lead's threads also keeps the waiting ones from starting.

### Slash commands

One command catalog (`apps/backend/src/commands`). A command is recognized only at the
start of the input and is never sent to the model. An unknown command shows an error
(with a "did you mean") in the bottom line and keeps the input. `//text` sends the message
`/text`. Arguments split on spaces; quotes keep spaces; a last free-text argument takes
the rest of the line. Read-only commands also run during a run; the others say "a run is
in progress".

| Command | Action |
| --- | --- |
| `/help [command]` | list keys and commands, or one command |
| `/new [goal]` | new thread in the current scope with an optional goal |
| `/clear` | clear the context the model sees (messages, summary, CLI session) and the view; the thread log keeps the old messages |
| `/quit` (`/exit`) | quit (same as Ctrl+Q) |
| `/diff [path]` | the thread's worktree diff against its base: the Changes view, with +/- counts per file; `path` chooses a file; also during a run |
| `/worktree` | path, branch, base commit, whether the folder exists, uncommitted files, and the merge command; without a thread the same as `/worktree list` |
| `/worktree list` | every worktree of the repo: pull request, size, uncommitted files, who uses it. Needs no thread |
| `/worktree clean [--all] [--builds]` | the worktrees whose work is merged; removes them after you confirm, the branches stay. `--all`: also those Connor did not make; `--builds`: only build folders. Needs no thread (see [agent.md](agent.md)) |
| `/worktree merge-command` | `git merge connor/<id>` (printed). Connor never merges |
| `/worktree apply [ff\|merge\|cherry-pick]` | preview the apply to the main checkout; `/worktree apply confirm [--remove]` applies it |
| `/worktree remove [--force]` | delete the worktree folder, keep the branch; refuses uncommitted changes without `--force`, during a run, and for a delegated thread |
| `/requests [accept\|dismiss <id>]` | open change requests (component, title, from); Enter on one asks: start a thread for it (scoped to the component, opened) or dismiss it |
| `/fleet` (`/resume`) | the Fleet view: every thread; the choice starts on the first [worker](#a-lead-and-its-workers) of the open lead. `/` on a thread: allow or deny its request once, send it a message, see its changes, go on with an interrupted wait, continue a lead when its threads end, stop the threads a lead started (or the lead too), rename, hide, delete |
| `/check [component]` | `connor check` (all stages) in the background for the component that holds the thread's scope, or the named one, in the thread's checkout (its worktree): code, file:line, message, help. Enter opens the file at the line in the TUI |
| `/copy [N]` | copy the Nth-latest finished reply (default 1): OSC 52 plus the first of `pbcopy`, `wl-copy` (Wayland) or `xclip` (X11) found; it says which worked. Also during a run |
| `/export [file] [--force]` | the thread as Markdown: goal, scope, model, summary, then the messages; tool calls and `[context]` notes are collapsed `<details>` (tool results cut to 2000 chars). Writes `connor-thread-<id>.md` (or `file`; a folder gets the default name) in the current folder and refuses to overwrite without `--force` |
| `/trace` | Session inspector. ↑ ↓ select calls, → or Enter goes to the details, ← or Esc back; there Enter folds a section. / searches, n N go to matches, [ ] switch threads, f filters context changes or errors, PgUp/PgDn page, r reloads. |
| `/context` | what goes with your messages, for every agent: with the next one only, with every message of this thread, with every message of every thread (`.connor.jsonc`); and the conversation. Enter edits, Space turns off or on, `x` removes, "+ Add text" and "+ Add a file" ask there (see [agent.md](agent.md#what-goes-with-your-messages-context)) |
| `/plan [on\|off\|approve]` | `approve` starts the agent's [plan](#a-plan-of-the-agent). Plan mode: the agent reads and proposes; writes and commands that are not read-only are refused without asking (Shift+Tab) |
| `/permissions` | the `permissions` mode and where it comes from, and your command rules in order (first match wins); Enter picks the mode; from `~/.connor/permissions.jsonc` (see [agent.md](agent.md#command-rules)) |
| `/scope [revoke <item>]` | the scope, components root → scope with their one-liners, what the agent writes without asking, and what "allow always" remembered (folders, commands, MCP tools). `revoke` takes the number or the text; a folder narrows the scope back. Without a thread: the scope of the next one |
| `/mcp [restart <name>]` | the thread's MCP servers (`.connor.jsonc` `mcp`, root → scope): command, state (running / starting / not started / failed with the last start error), the tools the model sees or the allowlist. `restart` stops the server and starts it again from the current config (waits for a run). Without a thread: the servers a new thread gets |
| `/hooks` | your own hooks, then the thread's, root first: event, command, tools filter, timeout, the folder or settings file that lists it, and the last result in this process (blocked / allowed / context / failed / ok, how long ago, the first line of the text). Without a thread: the hooks a new thread gets |
| `/spec [component]`, `/spec edit [component]` | the `.connor.md` of the component that holds the scope, or the named one. Overlay with the notes, the ```` ```connor ```` block and its C0008 problems; `/spec edit` opens it in Connor's own vim editor (`:w` saves, `:q` quits, `:wq` does both); a save reports C0008 problems, and `:w` refuses a file that changed on disk (`:w!` overwrites, `:e!` reloads) |
| `/components` | every component: folder, title, one-liner, findings in its `.connor.jsonc` / `.connor.md` (not the slow stages). Enter starts a new thread scoped to it |
| `/feedback` | the local feedback log: counts by source and decision, and the last 20 records (when, source, decision, subject, scope, thread) |
| `/goal [text]` | show the thread's goal, or change it; the model sees the new goal from its next call |
| `/rename <title>` | a title for thread lists and trees (title, else goal, else first message); the model does not see it. `/rename -` removes it |
| `/providers` | anthropic, openai, openrouter: where the key comes from (environment variable, `/login` key, none), the curated models, which one has the default model. Keys are never shown |
| `/login <provider>` | set an API key for this Connor process only (see [agent.md](agent.md#login-keys)). A masked prompt (dots; Enter saves, Esc cancels). Threads use it from their next request |
| `/logout <provider>` | forget the `/login` key. An environment key stays (unset it and restart) |
| `/archive [off\|show\|hide]` | hide the open thread from thread lists (log, worktree and branch stay); `off` shows it again; `show` / `hide` lists archived threads or not (marked archived). The open thread stays listed |
| `/delete [--force]` | delete the open thread after a choice (keep it, hide it from the list instead, delete it for good): the thread log, its delegated threads, and its worktree folder; the branch `connor/<id>` is kept. Refused with uncommitted worktree changes unless `--force`, during a run, and for a delegated thread (it shares its parent's worktree) |
| `/terminal-setup` | find the terminal and show how to make Shift+Enter send Esc+Enter (a new line). Kitty, Alacritty, Ghostty: Enter adds the lines to the config file (a `.connor-backup` copy first); iTerm2, Apple Terminal, WezTerm, VS Code: instructions |
| `/init [component]` | draft or refresh the `.connor.md` of the component that holds the scope, or the named one; see [`/init`](components.md#init). `/init --auto --refresh` does the changed, the new or all components; while it runs, `/init` shows its window (Enter acts on a component, Space pauses, / has the run menu) and `/init --stop` cancels it; see [options](init-contracts.md) |
| `/<custom> [arguments]` | a [custom command](#custom-commands) from `.connor/commands/<custom>.md` |
| `/review [base]` | the thread's model reviews the thread's changes: the worktree against the commit it started from, or the thread's checkout against the git rev `base` (a thread in the main tree needs one, e.g. `/review HEAD`; without a thread it reviews the main checkout with the model of the next thread). Connor sends the diff (whole files only, at most 20 KB per file and 60 KB in total; larger files are listed as "not reviewed"), the `connor check` findings (all stages) of the components the diff touches, and those components' ```` ```connor ```` blocks; the model returns findings `{file, line, severity: high\|medium\|low, title, detail, suggestion}` (bugs and scope or architecture violations, no style nits). A window grouped by file, most severe first; Enter shows the code, "Send these findings to Connor" (or `/review send`) adds the findings as a `[context]` note for the next message. The findings belong to the thread that `/review` ran in. Not during a run |
| `/bisect [request]` | this thread's One-by-One review queue. When the queue is empty, or with a request, the model adds 2–4 items for the request (default: the thread's goal). A window with each item's status, options and staged answer; Enter on an item asks for its answer or splits it (the model, else Part A / Part B in place), the last rows submit the batch (a changed answer starts the submit over; the submit first shows the `unverified "<item>: <answer>" reason "proposed by model"` lines it would add to the scope's `.connor.md`; `/bisect submit accept` / `/bisect submit reject`; nothing is written before that. The answers are added to the thread as a `[context]` note; a staged answer whose target file is outside the scope pauses the submit: `/bisect submit allow`); `/bisect answer <n> <text>` stages a free answer, `/bisect split <n> [question]`, `/bisect submit`, `/bisect reopen <n>` makes a submitted (locked) item editable again. The queue is `~/.connor/repos/<repo>/queues/<thread id>.json`. Not during a run |

### Custom commands

A Markdown file in `.connor/commands/` is a slash command named after the file:
`.connor/commands/bugs.md` is `/bugs`. The format is the one Claude Code
(`.claude/commands`) and opencode (`.opencode/commands`) use, so those files work when
copied. Optional YAML frontmatter, then the prompt:

```markdown
---
description: Review one file for bugs
argument-hint: <file> [focus]
model: anthropic/claude-sonnet-4-5
scope: apps/backend
---
Review $1 for bugs. Focus on: $2.
Read the tests next to it first. Full request: $ARGUMENTS
```

- `description`: the line in the `/` popup and `/help` (marked custom).
- `argument-hint`: what to type after the name (shown in usage lines).
- `model` (`provider/model`): the thread switches to this model before the prompt is
  sent, and the UI says so. The thread stays on it (as after `/model`).
- `scope` (a component folder, from the repo root): when it differs from the thread's
  scope, the command starts a new thread scoped there (the UI says so) and runs in it.
- Other keys (`allowed-tools`, `agent`, `subtask`, …) are ignored.

The body is the prompt. `$ARGUMENTS` is all the text after the name; `$1`, `$2`, … are
its words (quotes keep spaces; a missing word is empty). When the body has no
placeholder, the arguments are added at the end as `Arguments: …`. `` !`cmd` `` and
`@file` inside the body are not expanded (type `@path` in the arguments to attach a
file). Running the command sends the prompt as your message in the open thread.

Where Connor looks: `.connor/commands/` at the repo root and in each folder from the root
down to the thread's scope, so `apps/cli/.connor/commands/*.md` serve threads scoped at
`apps/cli` or below. On a name clash the deeper folder wins. A built-in command always
wins: a file named like a built-in or an alias (`help.md`) is skipped. A file is also
skipped when its name is not `a-z`, `0-9` and `-`, its frontmatter has a line that is not `key: value`, its
prompt is empty, its `model` has no `/`, or it is over 64 KB. `/help` lists skipped files
with the reason. Files are read again on each use (typing `/`, Enter), so edits show at
once. Custom commands do not run during a run. They use the main tree, not the thread's
worktree.

### `@path` mentions

Type `@` in the TUI input for a file picker: the files git does not
ignore (tracked and untracked; never `.connor-state`), the scope's files first, then by a
fuzzy score (file-name matches first), at most 50. A pick inserts `@path `. When the
message is sent, each `@path` that names a text file under the thread's root (its
worktree) is attached to that message as a `[context]` note: `[file path]` and the
content, cut like `read_file` (2000 lines, 30 KB). A binary file or a file over 1 MB
gets a note instead of its content; folders, missing files and paths outside the repo
are not attached. The UI says `attached: N files (…)`. `@` starts a mention only at the
start of the input or after a space; trailing punctuation is not part of the path; `@@`
sends a literal `@`.

An `@path` to a PNG, JPEG, GIF or WebP file attaches the image itself (see
[Images](#images)); the UI says `attached: N images (…)` and the TUI transcript shows
`[image: name (size)]`.

### Images

Attach images to a message:

- **TUI**: mention an image file with `@` (`@docs/shot.png`, from the picker). The
  transcript shows `[image: shot.png (12 KB)]`.
- **ACP**: `promptCapabilities.image` is `true`; image content blocks of a prompt are
  attached.

Limits: PNG, JPEG, GIF or WebP (the type is read from the bytes), at most 5 MB each and 8
per message. A file over a limit or of another type is refused with the reason.

Each image is saved once as `~/.connor/repos/<repo>/attachments/<thread>/<sha256>.<ext>`
(ignored by git); the thread log keeps only `{media_type, path, sha256, name, width,
height, bytes}`, and the bytes are read again for each model call. Anthropic gets an
`image` block (base64 source), OpenAI and OpenRouter an `input_image` with a `data:` URL.
When an attachment file is missing, the model gets the text `[image: name, W×H] (the
attachment file is missing)` instead. When a provider refuses a request with images
(for example, a model without image input), the error says `model … did not accept the
attached image(s): …`. Compaction gives the summarizer `[image: name, W×H]`, never the
bytes.

## `connor context <folder>`

Prints the component Scope Context Pack (`agent/scope_pack/mod.rs`) for a component folder
to stdout. External agents and Terminator prompts can use it to pull the spec, direct
child components, code edges, public API and no-index findings of the component without
starting a thread. The pack obeys the same token budgets and cut lines as the thread
system prompt.

## Use with Terminator

Connor stays a standalone binary on `PATH`; it has no server to start and no web UI.

- Run `connor tui` in Terminator panes. The Terminator daemon keeps the PTY alive when
  a pane detaches.
- Run `connor check` from Terminator Tasks, Flows and Swarm checks. It exits 0 when
  clean, 1 on findings, 2 when it could not run.
- Use `connor context <folder>` in external agents and Terminator prompts.
- For Problems integration, `connor check --format sarif` writes SARIF and
  `connor check --format json` writes JSON (a direct SARIF feed into Terminator
  Problems is planned).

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
- The editor's model selector (ACP config option `model`) lists the API model Connor started
  with and each CLI instance that is ready (`cli:claude`, `cli:codex`, …; with its models once
  `connor tui` saved their list). A pick moves the thread from the next prompt on; another
  provider gets the [history handoff](agent.md#history-handoff-544). Without an API key a new
  session starts on the first CLI instance that is ready, and `CONNOR_PROVIDER=cli:<id>` names one.
- A thread on a CLI instance streams the agent's text, tool calls and permission requests
  ("always" is not offered). It has no `delegate` tool here.
- `connor acp` cannot show the trust prompt. In a repo that is not trusted, `session/new`
  and `session/load` return an error and nothing from the repo runs. To trust the repo, run
  `connor check` in it in a terminal, add `--trust` to `args`, or set
  `"CONNOR_TRUST_REPO": "1"` in `env`.
- By default the thread works in its own worktree; the first reply says where.
  `"CONNOR_WORKTREES": "off"` in `env` works in place.
- Writes outside the scope, commands not on the allowlist and MCP calls show the editor's
  permission prompt.
- Connor uses its own tools (scope gate, sandbox), not the editor's file system or
  terminal. MCP servers come from `.connor.jsonc`; servers set in the editor are ignored.
- Images in prompts are attached to the message (see [Images](#images)); audio is not
  supported.
- `connor acp --max-steps N --compact-at TOKENS` as for `connor chat`.

The Zed setup was not tested for this guide. The ACP handshake was: an `initialize`
request on stdin returns `agentInfo` `{"name":"connor","title":"Connor","version":"0.1.0"}`
and `promptCapabilities` with `image: true`, `audio: false`.
