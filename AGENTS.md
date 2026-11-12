# Connor Workspace Rules

> Editing this file: one bullet per feature; append new features as new bullets; don't rewrap other bullets.
> Keep one sentence or clause per line (a line break inside a bullet renders as a space).

## General

- Follow `rust.md` for all Rust crates and backend code.
- Keep responses brief, concise, and in ASD-STE100 Simplified Technical English.
- Use established packages first; do not reinvent existing libraries.
- Do not run tests or lints in the middle of implementation; run them once at the end.
- Testing: run Rust tests with `cargo nextest run` (CI does too).
  Tests that start a real indexer (`rust-analyzer scip`, `scip-typescript`, …), also through `connor check`/`connor init`,
  share the nextest group `indexers` in `.config/nextest.toml` (at most 3 at once).
  A new indexer test must be in the group: put it in a module the overrides already list, or name it `real_index_…` in connor-backend, or add a filter for it.
  To find which tests start an indexer, put a `rust-analyzer` script first on `PATH` that logs `$NEXTEST_TEST_NAME` and runs the real program,
  then check the group with `cargo nextest show-config test-groups`.
- Before finishing a change, run `cargo run -q -p connor-cli -- check` (or `connor check`); it must exit 0.
  Declare new cross-component dependencies with `uses` in the ```` ```connor ```` block of the component's `.connor.md`;
  use `allow <code> <target> reason "…" [until YYYY-MM-DD] [issue #N]` only when the exception is intentional and temporary
  (after `until` it expires: the finding returns with the warning C0025;
  `connor check -v` lists allows that end within 30 days;
  root `require allow until` makes `until` required).
- Flows: keep `flow` steps true: a flow is a connected path (`branch` to leave an earlier point),
  `->` needs a real call from non-test code,
  `~>` a chain of at most 4 such calls (`within <n>`, up to 8),
  `=>` a real type or value use,
  and methods are written `Type::method`.

## Specs

- Component files: each component folder owns a `.connor.jsonc` (JSONC metadata, hooks),
  a `.connor.md` (Markdown notes plus exactly one ```` ```connor ```` fenced block with the intent; statements below),
  and an optional `AGENTS.md`.
  Only the block is checked, and finding lines are lines of the `.connor.md`.
  `connor spec mermaid` renders the specs.
- Spec statements in the ```` ```connor ```` block, one per bullet:
  - `uses`, `never`, `expose`, `generated`, `allow`, `flow`.
  - `forbid unsafe|panic|index|blocking_in_async` (C0035; Rust and TypeScript, `index` Rust only).
  - `machine` (also `compose <m1>, <m2>` with `always` / `eventually` properties, model-checked with stateright: C0017;
    the web MachineDiagram highlights a finding's shortest trace;
    `connor trace verify <log.jsonl>` replays a `tracing` log against a machine or composition).
  - `machine` variables: `var <name> <min>..<max> [= <initial>]`, transitions `<from> -> <to> on <event> [<guard>] / <updates>` (#692).
    A `compose` block checks guards exactly and reports an update out of range (C0017); atoms may test `<machine>.<var> <op> <n>`.
    C0016 and the flat search see only the `(From, Event, To)` shape; same state and event need disjoint guards.
    In the spec diff, a smaller range or a stricter guard tightens; `connor trace verify` checks a record's `vars` object.
  - Third-party rules: `uses crate:x`, `never npm:y`, `effects none`, `never effect net` with effect sets defined in the root spec
    (`never transitive effect net` / `effects transitive none` also follow non-test calls into other components, #687).
  - `guard <from> -> <sink> via <gate>` (every non-test call path from `from` to `sink` passes `gate`, else C0036 with the shortest bypass;
    a claim on the chart, #686).
  - `holds "<text>"` with indented `by <folder>.<test>` / `by <file> "<vitest title>"` / `by kani <folder>.<harness>` lines
    (each claim gets a tier: `example`, `property` from proptest/quickcheck/bolero/fast-check SCIP references, `proof` for Kani;
    `require holds property|proof` in any component makes each of its own `holds` claims reach that tier, else C0040).
  - `unverified "<text>" reason "<why>"` (a statement a structural rule can express is that rule).
- Spec coverage: this repo's root `.connor.md` has `require flows for entries`, `require boundary`, `layer`, `expose`, `effects`, `holds`.
  A new HTTP route (or `entry <folder>.<symbol>` line) needs a flow step that names its handler (else C0033);
  a new component needs a `never`, `layer` (own or inherited), `effects` and `holds`/`unverified` line,
  and `expose` when a component other than its descendants and ancestors uses it (else C0034).
  The gaps known when the rules were turned on are in `connor-coverage.json`: they do not fail; `connor check -v` counts them.
  After closing gaps, run `connor check --update-coverage` and commit the file; never use it to hide a new gap.
- Generated symbols (#641): the index has no code that `build.rs` and proc macros generate (see "No build").
  Declare such symbols in the owning component's spec with `generated <name>, … by "<what makes them>"` (names as for `expose`, a type covers its members):
  `expose` and flow steps accept them (no C0019, C0012 or C0011 for them),
  each claim that rests on one is `unchecked` with the reason, never `proven`;
  `entry` does not accept them;
  a `generated` name the index has is C0012 (the index wins).
  Adding one is `Weakens:` in the approval, removing one `Tightens:`.
- Approval and stale components: `connor check` computes the code facts of each component
  (its real dependencies, top-level public Rust items, `Cargo.toml` / `package.json` package names) and their fingerprint.
  `connor approve <component>… | --all` (or `POST /api/graph/approve-facts {"component"}`, the chart's Approve)
  stores the fingerprint as `factsHash`, the lists as `facts`, and sets `status: approved`;
  it prints what changed since the last approval.
  An approved component whose facts differ, or that has no `factsHash`, gives the warning C0027 naming what changed;
  the root `require reviewed` makes it the error C0028.
  Agents can never change `status`, `factsHash` or `facts` in `.connor.jsonc`, not even with approval
  (the write is refused; sandboxed commands cannot write `.connor.jsonc`).
  Do not approve components for the owner.
  The chart node's `freshness` is `{state: "stale", reason}` when the facts differ, `fresh` when they match, and `unreviewed` with no `factsHash`;
  an approved and fresh card shows a check mark.
- Refresh stale descriptions: `POST /api/graph/refresh {"components"?}` asks the model to rewrite the stale approved (or listed) descriptions
  and saves them as `draft`, keeping the stored approval
  (a new summary, spec `purpose` or, without a spec, `.connor.jsonc` `oneLiner`,
  and the statements the model proposes come back as `statements` and go into the spec block,
  statements as `unverified "…" reason "proposed by model"`, only when the user accepts them, `POST /api/graph/statements`;
  never into `.connor.jsonc`);
  it needs a configured model (400 otherwise).
- Spec consistency (#688, docs/check.md "Spec consistency"): stage 2 encodes `uses`, `layers`/`layer`, `tag` rules, `never`/`never direct`,
  flow steps (`->`/`=>` need a dependency, `~>` a chain; a `generated` end adds nothing),
  `uses crate:x` against `never [transitive] effect`/`effects`, and `guard` against a direct-call step
  as clauses for the SAT solver `varisat` (`check/consistency`).
  No model is C0037 (error, not allowable) with a minimal unsatisfiable core as `.connor.md` lines.
  A `never` line the `layers`/`tag` rules already imply is C0039 (warning, allowable).
  An `allow` for C0004/C0005/C0010/C0011/C0022/C0023/C0024 takes its line out of the formula.
- Declared `uses` everywhere (#723, docs/components.md): every component needs a `uses` entry for each non-test dependency (C0004), also without a `uses` line.
  Test-only pairs (tests, dev-dependencies; `Edge::test`) need no entry but still make one used (no C0005).
  A bare `shared` line marks a module any component may use without an entry (no C0004, no SAT `has no uses` clause); `never`, layers and `expose` still apply, and `require expose` covers it.
  `connor check --fix --fix-uses` and `connor init` write the missing entries (`CheckHelpers::dependencies` skips test-only and shared pairs); `--fix-uses` prints the diff.
  Adding `shared` weakens the spec diff, removing it tightens.
  The chart shows a shared card with a `shared ⇢N` badge on every level; its edges in, declared or not, are drawn on focus only (`sharedFanIn`).

## Public API and HTTP contracts

- Public API baseline: `connor-api.json` holds each component's approved public items:
  exported TypeScript items (from the `export` statements of the component's `index.*` file, or of every non-test source file when it has none;
  signature = declaration text without the body)
  and public Rust items (`pub` and reachable from the crate root through `pub mod` steps or a `pub use` re-export;
  a `pub` item in a private module is not public).
  A breaking change (a public item removed or its signature changed: semver major) gives C0013 in `connor check`;
  added items, or any change in a component whose `.connor.md` says `stability unstable`, give the warning C0020.
  Review with `connor api diff` (semver class and the components that use each changed item),
  then run `connor api snapshot` and commit `connor-api.json` with the change.
- Expose: `expose <name>, …` in a `.connor.md` lists the only symbols other components may use (a type covers its members); any other use gives C0019.
  `connor api expose <folder>` proposes a list from today's uses.
- HTTP API contracts: `apps/frontend/src/api/generated-<module>.ts`
  (TypeScript types of the replies and request bodies, one file per backend module, from Rust types with `#[cfg_attr(test, derive(ts_rs::TS))]`;
  `generated.ts` exports them all)
  and `apps/backend/http-routes.txt` (each route and method under `/api`)
  are checked by `cargo test` (`apps/backend/src/routes/contract_test.rs`).
  After a change to an API type or route, run `CONNOR_UPDATE_CONTRACTS=1 cargo test -p connor-backend contract` and commit the changed files.
  `types.ts` re-exports the generated types that match; `generated.check.ts` makes `tsc` fail when a hand-written type no longer fits the server reply.
- Request types: every `*Body` struct in `routes` derives `ts-rs`
  (non-`Option` `#[serde(default)]` fields get `ts(optional = nullable)`, structs with `Option` fields `ts(optional_fields)`),
  so a new request body needs the derive and a line in `contract_test.rs`.
- Wire compatibility (#689, docs/check.md "HTTP wire compatibility"):
  `connor-wire.json` is a JSON Schema snapshot of those generated types
  (`api/wire`: parsed from the TypeScript text, no repo code runs; request types = what a `*Body` type reaches);
  `connor api diff --wire` classifies changes since it as breaking
  (reply: field removed / now optional or nullable / enum value or variant added;
  request: required field added / value or variant removed;
  type changed or removed)
  or additive;
  approve with `connor api snapshot --wire` (plain `api snapshot`/`api diff` include it).
  Agents cannot write `connor-wire.json` (same gates as `connor-api.json`).
- Rust semver: `connor api semver [--baseline <ref>]` / `connor check --semver` run `cargo-semver-checks`
  (PATH or `~/.cargo/bin`, never downloaded; missing = not checked)
  against the last commit that changed `connor-api.json`,
  only in a trusted repo and in the agent's sandbox (it builds rustdoc, which runs build scripts);
  `api/semver.rs` parses, `apps/cli/src/semver.rs` runs.

## Trust and security

- Repo trust: nothing from a repo
  (hooks, checks, MCP servers, worktree scripts, the toolchain its `rust-toolchain.toml` names for `rust-analyzer`/`cargo`, its `scip-typescript`)
  runs until the user trusts it:
  a prompt once per repo in a terminal, saved in `~/.connor/trusted-repos.json`;
  `--trust` or `CONNOR_TRUST_REPO=1` for CI.
  `connor acp` cannot prompt, so it refuses `session/new` and `session/load` in an untrusted repo with an error that says how to trust it.
  Git calls go through `GitHelpers`, which turns off settings that run a program from the repo's config until it is trusted.
  `cargo run` and `cargo test` in this repo set the variable through `.cargo/config.toml`.
- No build (#619): Connor never builds or runs the project's own code, trusted or not:
  indexing runs `rust-analyzer scip` with build scripts and proc macros off
  (`cargo.buildScripts.enable=false`, `procMacro.enable=false`, and the build-script command replaced with `true`, because `scip` ignores the flag),
  from a config file in the temp folder;
  it and `cargo metadata` run with `RUSTC=rustc` and no `RUSTC_WRAPPER`/`RUSTC_WORKSPACE_WRAPPER`,
  so a `rustc` or wrapper in the repo's `.cargo/config.toml` never runs (`NoBuild` in `apps/backend/src/scip`).
  So `build.rs` and proc macros never run, and the index has no code they generate (see "Generated symbols").
- `connor serve` security (`routes/gate.rs`, docs/interfaces.md "Web UI"): binds 127.0.0.1 only;
  a loopback `Host` check;
  the session token (`x-connor-token` header or the `connor_token` cookie, `HttpOnly; SameSite=Strict`) on `/api`;
  an Origin check (also with `CONNOR_TOKEN=off`):
  an `Origin` must be exactly `http://<Host>` (another localhost port, such as a worktree's `scripts.run.dev` server, is another origin),
  a request that is not GET/HEAD without `Origin` is checked on its `Referer`,
  a WebSocket upgrade needs an `Origin`;
  clients with neither header (`connor thread`) pass to the token check.
- Child environment (#732): no child process gets `CONNOR_TOKEN`, `CONNOR_URL` or a provider API key
  (each `Provider::key_var` and every `keyEnv` of the providers file, registered by `llm::ProviderKeys::protect` at start-up and on each providers-file read):
  every builder that starts one calls `scope::ChildEnv::scrub` (`ProcessHelpers`, `GitHelpers`, worktree run actions, MCP servers, ACP adapters);
  a new spawn site must use one of them or call it.
  An ACP adapter gets back only its own provider's key (`ProviderKeys::adapter_keys`), never a `keyEnv` key;
  no setting passes keys to commands, hooks or scripts.
- MCP `passKeys` (#775, decided in #609): `mcp.passKeys: { "<server>": ["KEY", …] }`, read only from the user or managed settings file (`LayeredSettings::mcp_pass_keys`; a repo file's is ignored with a warning, and `read_connor_meta` drops it from `.connor.jsonc` `mcp`), gives that server only those names that are `ProviderKeys::names` (`McpServer::pass_env`); shown in `connor config show --origin`.

## Agent threads

- Thread status (attention state): thread lists (`GET /api/agent/threads`, `connor tui`) show
  working (a run in progress here),
  blocked (saved `pending`; a blocked delegated child also marks its parents blocked),
  error (the last run ended on a failed model call),
  done (the last run ended otherwise)
  or idle.
  Error and done last until the user sees the thread (`POST /api/agent/threads/{id}/seen` or opening it), then the thread is idle.
- Thread sort: the web thread picker and the TUI list sort siblings blocked, error, done, working, idle
  (a root takes the best state of the threads under it), then newest first;
  the TUI reads the list again every 5 s.
- Web sidebar: the web sidebar's Threads list sorts the same way, shows the state and is the thread switcher
  (one active thread in `App.tsx` for the Agent tab, the Queue tab and the Thread lens;
  the Agent header shows its name and state, `/threads` opens a compact picker;
  the left rail above it has New thread (⌘N where the browser passes it),
  the nav — Threads, Chart, Worktrees, Files, Providers, Usage, Settings —
  and the Attention list: `GET /api/agent/attention` grouped Needs your OK / Failed / Done / Working with the server's counts and each thread's age,
  read again on each `thread.attention_changed`, `apps/frontend/src/attention`);
  the web dock opens on Agent, and a chart pick shows the Inspector unless the Agent tab waits for an approval.
- Fleet: `/fleet` shows every thread that is not idle
  (TUI overlay: Enter opens, `a` approves once, `d` denies, `v` diff;
  web: the center Fleet board, also the rail's Fleet item, with Approve once, Deny, Diff, Open and stalled runs).
- Attention API: `GET /api/agent/attention` gives the needs-you queue: the threads that are not idle or archived, in that order, with a count per state.
  `GET /api/agent/attention/events` (SSE) sends `thread.attention_changed` with `{id, status, label, parent, last_ms}` when a thread's state changes;
  it looks again when a run here starts or ends or a thread is seen, and every 5 s for other processes.
  The web UI reads the thread list on each event.
- Stalled runs (#668, docs/agent.md "Stalled runs"): a `working` run with no event for `STALL_AFTER`
  (2 min; `STALL_AFTER_TOOL`, 15 min, while a tool call runs; constants, `RunHeartbeat` in `agent/threads/attention.rs`)
  gets `stalled_secs` on its row and attention entry:
  a flag on `working`, not a state, so the sort order is unchanged;
  `AttentionReport.stalled` counts them;
  `thread.attention_changed` fires when the flag flips.
  Waiting for a CLI permission answer does not count.
  Web rows, the TUI (row and footer) and `connor thread list`/`wait` show it; nothing stops the run.
- Thread wait: `connor thread new|prompt --wait [--until] [--timeout] [--json]` starts, waits and prints the reply in one call,
  with `wait`'s exit codes (0 done, 1 error, 3 blocked, 4 timeout; docs/interfaces.md).
- One writer per thread: a thread log has a file lock, `.connor-state/threads/<id>.lock`.
  `connor tui`, `connor chat` and ACP sessions hold it while the thread is open; `connor serve` holds it during each write.
  A second writer is refused at once with "open in another process" (HTTP 409).
  The lock ends with its holder, also after a crash.
- GitHub (#526): `gh` on `PATH` (or `CONNOR_GH`), REST only (`gh api`), never GraphQL, never merges.
  `connor chat --issue 123`, `/issue <ref>` (TUI, web) or `POST /api/agent/threads {"issue"}` start a thread from an issue or pull request
  (goal `#123 <title>`, issue text as first message or `[context]` note, branch `connor/123-<slug>`, a pull request's worktree from its head commit).
  The web UI's GitHub row drafts a pull request (`GET …/pr/draft`), and only the user's confirm pushes and opens it (`POST …/pr`; trusted repo, not during a run).
  `GET …/pr/checks` gives check runs, unanswered review comments and blockers; `GET …/pr/checks/{check}/prompt` a fix prompt with the job log.
  Links: `.connor-state/forge/<thread>.json`; code in `apps/backend/src/agent/forge`.
- Notifications: a thread that moves to blocked, done or error (failed) notifies the user, except the thread on screen.
  `connor tui`: other threads (the list is read every 5 s) always;
  the open thread only while the terminal does not have focus (focus reports; a terminal without them counts as focused).
  `connor chat` notifies when its run pauses or ends.
  Terminal output: OSC 9 for iTerm2, WezTerm, Ghostty, foot; OSC 99 for kitty; tmux passthrough; the bell for other terminals; text sanitized.
  Web: a browser notification for each thread that newly needs the user, except the open thread while the tab is visible (permission asked at the first run);
  the hidden tab's title shows the count.
  `connor serve` on macOS with `CONNOR_NOTIFY_OS=on` (setting `notify.os`) also shows a system notification through `osascript`
  (the text is an argument, not part of the script).
  Settings: `CONNOR_NOTIFY=off` (quiet mode: none), `blocked` or `done` (one kind; `done` covers error), default both;
  the web reads them from `GET /api/agent/notify`.
- Feedback log: each human decision on a machine suggestion
  (inferred edge approve/reject, submitted review-item answer, agent permission allow once / allow always / deny, in the UI or `connor chat`)
  appends one JSON line to `.connor-state/feedback/decisions.jsonl` (git-ignored, local only):
  `{v, at_ms, source, decision, subject, scope, thread_id?, model?}`.
  No file contents or tool output; commands as argv, with secret-looking values redacted first (best effort); text cut to 2 KB.
  Read with `GET /api/feedback?limit=N`.
  Turn off with `CONNOR_FEEDBACK=off`.
- Scheduled runs (#784, docs/agent.md "Scheduled runs"): user timers only (web Settings, TUI `/schedule`, `connor schedule add|list|edit|pause|resume|rm`, `/api/schedules`); no agent tool (`toolbox` spec: `never apps/backend/src/agent/schedules`), repo file or webhook makes one.
  A schedule has a name, scope, prompt, optional API provider/model (`cli:` refused) and a timer: `every <n>m|h` (≥ 15 min), `daily HH:MM`, `weekly mon HH:MM` (local time).
  Stored in `.connor-state/schedules.json` (git-ignored, file lock; never a repo file); code in `agent/schedules` (tests use `ScheduleClock`) and `routes/schedule_api`.
  Only `connor serve` runs them (30 s tick): each due run is a new thread (goal = name, first message = prompt) whose row has `scheduled`, shown "scheduled" in Fleet.
  A due time more than 2 min late (server down) is skipped and counted in `missed`, the next time counts from now (no burst); an open last run skips the due time;
  `threads.costCap` holds the threads schedules started in the last 24 h.

## Models and settings

- Model catalog (`llm/catalog.rs`, `routes/model_catalog/`): `GET /api/agent/models/catalog[?refresh=true]` lists every model of each keyed provider/instance from its own `GET <base>/models` (OpenAI: chat ids only), cached 24 h in `.connor-state/model-catalog.json`; a failed fetch falls back to the saved list, else the curated ids. Web: `providers/ModelPicker`: provider first (each with how it bills: API key per token, or a CLI instance's login/subscription), then that provider's models (searchable; a typed id not in the list can be used); a CLI instance gets **Load models** (`POST /api/agent/models/cli/{id}/refresh`: `acp::client::CliModelProbe` runs `initialize` + `session/new`, reads the model selector, no prompt; saved as `cli:<id>`) and a per-thread model (thread `model` ≠ driver name → the session's `model`).
- Agent settings editor (`routes/agent_settings.rs`, `agentSettings/`): `GET`/`PUT /api/agent-settings` read and write only `rules`, `prompt`, `hooks`, `checks`, `mcp` of a component's `.connor.jsonc` (through `ConnorMetaLock`; comments and other keys kept; no file = not a component, refused);
  the reply lists what the folders above set (`inherited`). Web: Settings = root, Inspector = the picked component. The old rule/skill/hook toggles (`ToggleDef`) are gone; `HarnessConfig` is `source` + `model`.
- Rate limits (#543, docs/agent.md "Rate limits and fallback"):
  an HTTP 429 or a rate-limit/quota error body (`llm::RateLimit`, reset from `retry-after` or the providers' reset headers)
  or a CLI adapter error / short reply that names a used-up limit
  ends the run as `error` with a notice `Rate limit hit …, resets at … UTC (in …)`;
  the thread state keeps `rate_limit` until the next run, and thread lists, `GET /api/agent/attention` and the TUI show it while it holds.
- Fallback (#543): fallback is opt-in: `model.fallback` (`CONNOR_FALLBACK`, a layered setting, default off) lists targets (`openrouter`, `openai/gpt-5`, `cli:<id>`);
  only a NEW thread (web, `POST /api/agent/threads`, `connor tui`) whose provider is limited starts on the first usable target, with a notice;
  a running thread never moves.
  A CLI instance is a target only with `"fallback": true` on its `providers.jsonc` entry (no pooling of subscription accounts, #513).
  A managed `model.provider` lock turns the fallback off
  (the thread keeps its provider and gets the rate-limit error; a locked `model.name` skips other-model targets),
  checked inside `ModelFallback::pick` so every caller gets it.
  Code: `agent/threads/fallback.rs` (`ModelFallback`).
- CLI one-shot asks (#671, docs/agent.md "CLI instances"):
  `/review`, `/init`, `/bisect`, chart Refresh stale (`POST /api/graph/refresh` `model`) and `connor init --auto --instance`
  work on a `cli:<id>` instance through `acp::client::CliOneShot`:
  a new session in an empty scratch folder, every permission request refused (`CliScope::read_only`), a time limit whose timeout is an error.
  It plugs in as `ModelClient::OneShot` (`llm::OneShotClient`, refuses requests with tools), so `StructuredHelpers::ask_json` parses the answer as for API models.
  `RouteHelpers::thread_client` / `cli_client` and the TUI `client_for` pick it for CLI threads.
- Default instance (#669, docs/agent.md "Settings"): `model.provider` may be `<provider>:<id>` or `cli:<id>`
  (`llm::DefaultProvider`, checked against the providers file;
  unknown = an error naming the setting: `GET /api/agent/models` `defaultError`, new thread refused, `connor chat`/`tui` stop).
  New threads without a provider start on it (web `defaultProvider`, `POST /api/agent/threads`, `connor chat`, `connor tui`);
  one-shot default asks need an API model.
- CLI quota (#669, docs/agent.md "Usage and cost"): CLI quota windows (5-hour, weekly) are what the adapter's `usage_update` `_meta` reported
  (only `claude-agent-acp`'s `_claude/rateLimit` today),
  kept in `.connor-state/cli-quota/<id>.json` (`llm::CliQuotas`)
  and shown as reported or n/a in `connor usage`, `GET /api/usage`, `/api/agent/models`, `/api/agent/providers` `cliQuota`;
  never estimated, never asked for.
- Layered settings (`config::LayeredSettings`, docs/agent.md "Settings"):
  `model.provider|name|effort|fallback`, `notify`, `notify.os`, `worktrees`, `feedback`, `watch` resolve, highest first,
  from managed `~/.connor/settings.managed.jsonc`
  (locks the key, also against `--provider`/`--model`/`--effort`, `/model`, `/effort` and the web model picker:
  `LayeredSettings::model_conflict`, `GET /api/agent/models` `locks`),
  the `CONNOR_*` variable,
  `.connor/settings.local.jsonc` (git-ignored),
  root `.connor.jsonc` (not for per-machine keys: model, notify, worktrees),
  `~/.connor/settings.jsonc`,
  then the default.
  Read a variable through `LayeredSettings::var` / `EnvFlag::off`.
  No setting may run repo code or turn a safety check off (sandbox, turn gate, trust stay variables only); the one exception is `permissions` (#848: whether approvals ask, user-level sources only);
  the main checkout's `.connor/settings.local.jsonc` may set `copy`/`scripts`
  (`agent::worktrees`, local over shared, trusted repo only; the sandbox keeps it read-only and an agent write needs approval).
  `connor init` adds it to `.gitignore`.
  `connor config show --origin` prints each value, its file, and the hidden values with the reason.
  Tests use `LayeredSettings::load` with a TestRepo home, never the real one.
- Prices: `prices` (no variable) overrides the built-in price table per model (docs/agent.md "Usage and cost");
  costs are estimates with the table's date, and CLI instances show tokens and cost as n/a.
- Pinned ACP adapters (docs/agent.md "CLI instances"): `claude-agent-acp` 0.103.0 and `codex-acp` 2.6.0 are `BunPackage`s (`CLAUDE_AGENT_ACP_BUN`, `CODEX_ACP_BUN` in `scip/bun.rs`, locks in `scip/bun_locks/`, `skip_optional`: `--omit optional`, so no vendor CLI binary), fetched only by `connor tools install <adapter>` or the `connor init` question (`AgentSetup`; npm only with `tools.fetch: off` or no Bun build).
  Adapter order (`ProviderInstance::adapter_argv`): `command`, then `InstanceHost::pinned_adapter` (`ScipTools::present`: bundled, then `~/.connor/tools`; never fetches), then `PATH`; the version check applies to each.
  The pinned `codex-acp` gets `CODEX_PATH` = the user's `codex`; `claude` is detected by `claude` alone, `codex` by `codex` or `codex-acp`.
  Release archives carry `codex-acp` only (`BUNDLED_ADAPTERS` in `apps/cli/src/tools.rs`): the Claude Agent SDK is not open source, so Connor does not redistribute it.

## Worktrees

- Thread worktrees: when the repo root is a git top-level, each new agent thread works in its own git worktree,
  `.connor-state/worktrees/<id>`, on branch `connor/<id>` from HEAD.
  Tools, sandbox, checks and hooks run there; the chart, graph and SCIP use the main tree.
  A fork or handoff branches from the source branch tip; uncommitted changes in the source worktree are not carried over.
  Uncommitted `.connor.md` / `.connor.jsonc` changes of the main checkout are not in a new worktree:
  their paths are noted when it is made (`WorktreeHelpers::uncommitted_specs`),
  and the thread gets one notice at its first run (`take_spec_notice`; thread log, `connor chat`, `connor tui`, web UI).
  See the work with `GET /api/agent/threads/{id}/diff` or `connor chat --diff <id>`;
  remove the worktree (the branch stays) with `POST /api/agent/threads/{id}/worktree {"action":"remove"}` or `connor chat --remove-worktree <id>`
  (uncommitted changes need `force`).
  Opt out per thread with `worktree: false` / `--no-worktree`, or for all new threads with `CONNOR_WORKTREES=off`.
- Apply to main checkout (#648): Connor never merges by itself: use `git merge connor/<id>`, a pull request,
  or "Apply to main checkout" (`WorktreeHelpers::apply_preview` / `apply` in `agent/worktrees/apply.rs`):
  the web UI Agent status strip's Actions ▾ → Apply to main checkout…,
  `/worktree apply [ff|merge|cherry-pick]` then `/worktree apply confirm [--remove]` in the TUI,
  `GET`/`POST /api/agent/threads/{id}/apply`.
  The preview (method, commits, files, predicted merge conflicts, blockers) writes nothing;
  the confirm repeats the preview's `tip` and `target` and is refused when either moved, during a run, for a delegated thread,
  and when the main checkout is dirty (`.connor-state/` excluded), mid-merge/rebase or detached;
  a conflict aborts and leaves the main checkout unchanged;
  optional worktree removal after success (branch kept).
- Worktree terminal buttons (#667, buttons only; no shell in the browser): **Copy cd** and **Open in terminal** in the web Agent status strip's Actions menu and on each Fleet card of a worktree thread.
  `GET /api/agent/threads/{id}/terminal` gives the worktree's absolute `path`, its quoted `cd` and `canOpen`;
  `POST` opens the OS terminal app there (`open -a Terminal <path>`, macOS only; elsewhere 400 and the UI copies the `cd` instead) (`routes/terminal.rs`).
  The folder comes only from the saved thread, never from the request, and must be under `.connor-state/worktrees/`; both go through the token and Origin gate.
- Worktree scripts: the main checkout's root `.connor.jsonc` (or its `.connor/settings.local.jsonc`) may set
  `copy` (git-ignored paths copied into a new worktree)
  `scripts.setup` / `scripts.archive` (string = `sh -c`, array = argv; `timeoutSecs`, default 900)
  and named `scripts.run.<name>` actions:
  setup runs once before the thread's first model call (its output is a thread notice; a failure keeps the worktree and shows as `setupFailed` on the worktree),
  archive before the worktree is removed.
  Run actions start and stop from the web UI's Agent status strip (Actions ▾), `/run <name>` in the TUI,
  or `POST /api/agent/threads/{id}/run/{name}` (`GET …/run` gives state and the last 64 KB of output);
  stop sends SIGTERM to the process group, then SIGKILL after 5 s;
  they stop when the worktree is removed or Connor quits.
  All of them run unsandboxed, so only in a trusted repo, and are never read from the worktree.
- Worktree environment: scripts and agent commands in a worktree get `CONNOR_WORKTREE_PATH`, `CONNOR_ROOT_PATH`, `CONNOR_THREAD_ID` and `CONNOR_PORT`:
  each live worktree holds its own block of 10 ports in 20000–29999 (`.connor-state/worktrees/.ports.json`).
- Scope context pack (#724, docs/agent.md "Scope context pack"): `agent/scope_pack.rs` builds it on the first system prompt of a thread and keeps it in `AgentThread.scope_pack`
  (one path for chart, file-tree and CLI starts; the prompt stays byte-identical until the scope changes; no pack in a repo without `.connor.jsonc`).
  Sections, each with a token budget (`PackBudget::DEFAULT`) and a `… N more …; use <tool>` cut line:
  spec (`.connor.jsonc` without `OMITTED_KEYS`, and `.connor.md`, scope first), direct child components, code edges (`CheckHelpers::code_edges`, index on disk only) and public API of the holding component,
  findings of the no-index stages (`CheckHelpers::findings_without_index`).
  It never reads `.env*` paths or a spec that points outside the repo.
  `ContextItem.pack` marks its parts and `PromptPreview.pack` holds its text: the web context view's Pack tab, the TUI context view.
  A chart selection of one node carries all of its edges (`selectionContext`). Preview before Start, toggles and re-send on change: #728.
- Context before Start and per-thread prompt parts (#728, docs/agent.md "Context preview"): `POST /api/agent/preview {scope}` previews a prospective thread (no thread made);
  the selection and new-thread dialogs and "Context for this component" (chart node and file-tree menus) show it (`agent/panel/ScopePreview.tsx`).
  `AgentThread.prompt_parts` (`agent/prompt_parts.rs`, `PUT …/prompt-parts`) turns rule and pack parts off and pins files (text read at pin time, so the prompt changes only on a user change).
  The pack is rebuilt when `ScopePack::inputs` (scope chain specs, index file list) changes; a different pack (`pack_digest`, saved) adds a `[Connor] The scope context pack changed` note.
- Context transfer (#728, docs/agent.md "Context across fork, compact and handoff"): a fork keeps `prompt_parts` (and the pack on the same scope); the compaction summary leaves the system prompt out; a CLI handoff seed carries the pack sections that are on and the pins.
  An accepted change request's note adds the code edges between the two components (`ScopePack::boundary`). Drag a file-tree row or chart card glyph onto the composer to pin it (`api/pinDrag.ts`; a component pins its `.connor.md`).
  "Save lessons to .connor.md…" (thread menu) fills the composer; the write waits for the spec approval. `AgentThread.context_use` (`agent/context_use.rs`) counts tool calls and the pack sections they name.

## Agent tools

- Agent tools (#642, docs/agent.md "Tools"): consecutive read-only calls of one model turn
  (`PARALLEL_TOOLS` in `agent/toolbox/tools.rs`: `read_file`, `list_dir`, `glob`, `grep`, `load_rules`, `scip_query` without `refresh`;
  a new read-only tool joins there)
  run at the same time (`agent/runner_reads.rs`);
  plan mode, `pre_tool`/`post_tool` hooks and the cancel apply per call, results keep call order.
- Edit tool: `edit_file` takes `replace_all: true` or `edits: [{old_string, new_string}]` (in order, all or none, one write gate).
- Search tools (#643): the agent has native read-only `glob` (files by glob) and `grep` (lines by regex)
  next to `read_file`, `list_dir` and `scip_query` (`agent/toolbox/search.rs`, docs/agent.md "Tools").
  They respect `.gitignore`, skip hidden and build folders (`target`, `node_modules`, `dist`, `__pycache__`), binary and secret (`.env*`) files,
  never follow symlinks, refuse paths outside the repo, cap their results, and run in plan mode.
- TypeScript verify commands (#646, docs/agent.md "Tools"): in a trusted repo with an OS sandbox,
  `run_command` runs `tsc --noEmit`, `vitest run` and `eslint` (no `--fix`) without asking:
  the tool itself, `npx --no-install <tool>` or `<dir>/node_modules/.bin/<tool>`, never `npm run`/`npm test`.
  A fixed list (`agent/toolbox/ts_verify.rs`, no setting): only each tool's listed flags, repo-relative paths, `DENIED_FLAGS` apply;
  writing flags (`--watch`, `-u`, `--coverage`, `--outputFile`, `--cache`, …) need approval.
  Untrusted repos and plan mode never run them.
- Permissions (#848, docs/agent.md "Permissions"): the `permissions` setting (`CONNOR_PERMISSIONS`, default `auto`, user-level sources only; `agent/toolbox/permissions.rs`).
  `auto`: a command, an MCP call or a write outside the scope runs without asking (`PermissionMode::allows`; the runner retries the call as approved, `RunLimits::permissions`);
  `ask`: each one stops and asks.
  Always asked or refused, in both modes: plan mode, rule files (`.connor.md`, `.connor.jsonc`, the API and wire snapshots, the local settings file, a test behind `holds`), the unsandboxed escalation, the turn-end gate, review fields.
  CLI threads: the gate answers for the user (`CliScope::auto_allow`); the CLI is never started in its own bypass mode.
  `.cargo/config.toml` sets `CONNOR_PERMISSIONS=ask` for `cargo test` / `cargo run` (the tests check the prompts); `scripts/run_local.sh` sets `auto`.
  Command rules (docs/agent.md "Command rules"): `{match, action: allow|ask|deny}`, `match` an argv prefix, first match wins; order: plan mode, a rule, the allowlist, the mode; `deny` is an error result that names the rule (`CommandRules`, `agent/toolbox/rules.rs`).
  They apply to `run_command` and to a CLI thread's plain command line (no shell operator; else the mode decides).
  Built-in rule (`CommandRules::install`, `INSTALL_COMMANDS`): a package install asks, also with `auto`, after the user's rules (an `allow` rule turns it off); on a CLI line it is found in any part of the line; the view has `builtinAsk`.
  Stored only in `~/.connor/permissions.jsonc` (`PermissionStore`; rules and the web UI's mode, read again at each decision; mode order: managed, variable, this file, `~/.connor/settings.jsonc`), never in the repo.
  `GET`/`PUT /api/agent/permissions` (`routes/grants.rs`), web Settings → Permissions (`apps/frontend/src/permissions`: default, rules, open thread's grants), "Always allow"/"Always deny" on a command prompt, TUI `/permissions`.
- Plan proposal (#844, docs/agent.md "Plan proposal"): the `propose_plan { title, steps: [{ text, files, kind? }], verify? }` tool (`agent/toolbox/proposal.rs`)
  saves the model's plan on the thread (`AgentThread::proposal`, replace semantics, no steps = clear; `AgentEvent::Proposal`; thread view `proposal`).
  It runs in plan mode without approval, and the plan-mode prompt asks for it.
  A plan names files only: it never reads or changes Connor rules.
  The Plan lens (key `8`, `threadmap/planMap.ts`, docs/interfaces.md) draws the open thread's plan on the chart: step numbers on the cards that own the steps' files,
  dashed amber for a file outside the thread's scope, a step list in Options that fades the other cards; no arrows.
  The Agent panel shows the plan above the composer (`agent/panel/PlanPanel.tsx`): a step click shows it on the chart;
  Approve and run = `POST /api/agent/threads/{id}/proposal/approve` (`ProposalHelpers::approve`: plan mode off, steps become pending todos) and then one message to the agent;
  Ask for changes fills the composer. The user edits the plan too (Edit plan: add, edit, move, remove steps, title; Add a step with no plan yet; Plan lens card menu Add to plan / Remove from plan):
  `PUT /api/agent/threads/{id}/proposal` (`routes/agent_runs/plan.rs`, `ProposalHelpers::parse_user`: a step may name no file or a folder, paths stay repo-relative) marks it `edited_by_user`;
  the next message (`launch_run`, Connor's loop and CLI threads) starts with a `[plan]` note of the plan (`ProposalHelpers::take_user_note`). `planMap` puts a folder path on its card.
  The composer has a Plan mode on/off switch and, while no plan list shows, Show plan (the plan list, also empty, and the plan canvas).
  The center tab **Plan** (`CenterView` `plan`: the chart with the Plan lens; not in the Lens menu, key `8` opens it) shows the plan board beside the chart (`agent/panel/PlanBoard.tsx`, helpers in `planEdit.ts`): write steps from nothing, pick a step and click cards to add or take them out (`toggleStepFolder`), Approve and run or Ask the agent (App sends `planAction` to the Agent panel); the composer's plan list hides while the board shows.
  Turning plan mode on (the switch, `/plan`), Show plan, a step click and Show on chart bring the components chart forward (from Matrix, Files, Functions, a file, Fleet, an agent view or a top-bar page) with the Plan lens (`showPlanCanvas` in `App.tsx`).
  CLI threads: plan mode applies through the permission gate (`CliScope::in_plan_mode`: reads and one read-only command of `PLAN_COMMANDS` with no shell operator run,
  `propose_plan` runs, every other request is refused without asking) and a `[plan mode]` note at the start of the prompt;
  the turn's MCP server (`routes/cli_delegate`) offers `propose_plan`, saved on the thread when the turn ends.
  The same server offers `todo` (the turn's last list is saved on the thread at turn end); the gate lets `propose_plan` and `todo` run in every mode (`CliScope::connor_state_tool`).
- Model picker (`providers/ModelPicker.tsx`): an API provider without a key is listed too, off, and selecting it says how to add the key (its variable, or the Providers key field / `/login`).
- `connor_check` tool: the model can run the same check as the turn-end gate on demand with the `connor_check {component?}` tool
  (findings of one component, in-process in the thread's checkout; no file changes, so it does not start the gate's baseline; refused in plan mode).
- MCP servers: a `.connor.jsonc` may list `mcp` (`{ "docs": { "command": ["docs-mcp"], "env": {…}, "tools": ["search"] } }`), collected root → thread scope;
  a deeper folder replaces a server of the same name.
  Each server runs as a stdio child process (argv, no shell, no OS sandbox) from the thread's root and stays up for the thread while Connor runs;
  deleting or archiving the thread stops it, and a thread with no run for 30 minutes loses its servers until its next run.
  Its tools reach the model as `mcp__<server>__<tool>` (`tools` = allowlist; absent = all).
  Every call needs approval; "allow always" allows that server's tool for the thread.
  `pre_tool`/`post_tool` hooks apply.
  A server that does not start (20 s, `startTimeoutSecs`) is a notice; calls time out after 60 s (`callTimeoutSecs`).
- Hooks: a component's `.connor.jsonc` may list `hooks` (`user_prompt_submit`, `pre_tool`, `post_tool`, `turn_end`), collected from the root down to the thread's scope.
  Each hook is an argv command run from the repo root with the event JSON on stdin.
  Exit 0 continues (stdout may be `{"decision":"block","reason":…}`, `{"context":…}`, or plain text context);
  exit 2 blocks with stderr as the reason;
  any other failure is reported and does not block.
  `scripts/hooks/connor-check.sh` is an opt-in `turn_end` hook that blocks on `connor check` findings;
  it is not enabled by default because running the check on every turn end is too slow.
- Change requests: for a change in another component (a folder with `.connor.jsonc` outside the thread's scope),
  the agent calls `request_change { component, title, details }` instead of editing across the boundary.
  It needs no approval and writes only `.connor-state/requests/<id>.json` in the main tree.
  List with `GET /api/requests?status=open` or `/requests` in `connor tui` and the web UI;
  `POST /api/requests/{id}/accept` or `/requests accept <id>` opens a new thread scoped to the component
  (goal = title, details as a `[context]` note) and marks the request accepted;
  `POST /api/requests/{id}/dismiss` or `/requests dismiss <id>` closes it.
  Web and TUI share `RequestStore::acceptable` / `accept` / `dismiss`.
  A denied write outside the scope tells the model to use `request_change`.

## Sub-agents and lead threads

- Sub-agents: `delegate { component, task }` hands a task to a child thread scoped to a component folder strictly inside the caller's scope
  (for other components the error points to `request_change`).
  The child is a saved thread (`parent` = caller, `delegated_by_call` = the call id) on the caller's provider, model and worktree
  (same checkout, no new worktree), with its own 20-step limit.
  It runs to the end inside the call;
  the caller gets the child's last message plus one summary line (outcome, model calls, files written), never its transcript.
  Limits: depth 2 (a child may delegate once more) and 3 `delegate` calls per user turn
  (fixed, not a setting: a repo file could otherwise widen concurrent writers).
- Sub-agent approvals: a child approval pauses the caller (`PermissionRequest.child_thread`, view `pendingChild`);
  the caller's decision resumes the child only while the child still asks that request
  (else the caller pauses on the child's new request; a child held by another writer keeps the caller waiting).
  The caller's pending state names the child, so a paused delegation survives a restart;
  a child that cannot be loaded gives the result "delegation interrupted; open thread <id>".
- Parallel delegates: consecutive `delegate` calls to components that do not overlap (neither equal nor inside the other)
  run at the same time (`agent/runner_delegates.rs`, `futures_util::join_all`), overlapping ones in order;
  results keep call order.
  When several of them ask, the others run on;
  the caller pauses on the first request in call order and keeps the later results and waiting children in its pending step
  (`ToolStep::ahead`, saved as `ahead` in the pending record),
  asking each waiting child's current request in turn.
- CLI delegate (#670, `routes/cli_delegate/`): under `connor serve` each CLI turn gets an MCP server that offers only `delegate`
  (`rmcp` streamable HTTP, stateless; 127.0.0.1, free port, per-turn `Authorization: Bearer` secret, browser `Origin` refused), passed as `CliThreadTurn::mcp` in `session/new|load` when the adapter has `mcpCapabilities.http`.
  Same rules as API threads (`agent::DelegateRules`: target, depth 2, 3 per turn, overlapping calls wait); the child is a CLI thread under the caller on the same instance and worktree, run through `ServeThreads` (a `Delegated` spawn keeps the caller's worktree).
  The call blocks while the child asks (Fleet shows it) until the child's run ends; a 2 h timeout, a stopped turn or a cancelled call returns "delegation interrupted; open thread <id>", never an allow.
  Waiting children are kept in `<id>.delegating.json`; after a restart the caller's next turn starts with the interrupted result. `connor chat`/`tui` CLI turns pass no server.
- Delegate events: the caller's stream gets `delegated` events (started, paused, done, failed)
  and, while the child runs, compact `delegate_progress` events
  (the child's model calls, run phase, active tool and todo count: a live status line in the web Agent panel and `connor tui`,
  for display only, never saved and never sent to the caller's model);
  the child's messages, tool calls and tool output stay in the child thread.
- Lead threads (#657, docs/agent.md "Lead threads"): a thread made with `orchestrate`
  (web New thread "Lead thread" switch or `/orchestrate`, `POST /api/agent/threads {"orchestrate": true}`, `connor thread new --orchestrate`;
  only the user sets it, only a root thread)
  gets `spawn_thread { component, goal, prompt, provider?, model? }`
  (another model for the child, checked by `LayeredSettings::model_conflict`; a `cli:` instance under the CLI run cap, #783),
  `list_threads`, `read_thread { id, last? }`, `wait_threads { ids?, until, timeout_secs }`
  and `prompt_thread { id, prompt }` (a follow-up to a done, idle or error child; queued for a working or blocked one, #781),
  in `connor serve` and `connor tui` (`ThreadHost` in `agent/thread_host.rs`, implemented in `routes/thread_host.rs`; `AgentRunner::threads`).
- Lead children: a child is a saved thread (`parent` = lead, `spawned_by_call`) on a component inside or equal to the lead's scope,
  with its own worktree from the lead's branch tip and the lead's model;
  its run starts in the background.
  Limits (constants, `agent/runner_threads.rs`): 5 children working or blocked at once, 10 `spawn_thread` + `prompt_thread` calls per user turn,
  depth 1, no overlap with an active child.
  Plan mode refuses `spawn_thread` (unless `plan: true`) and `prompt_thread`.
- Lead spawn options (#782): `spawn_thread { from: <child id> }` branches the new worktree from that child's tip (refused while it works or is blocked, or if not this lead's child);
  `spawn_thread { plan: true }` makes a read-only child (`AgentThread::plan_locked`: plan mode for every run, `/plan off` refused; exempt from no-overlap), the only kind a plan-mode lead may start;
  `thread_options {}` lists the providers and models `spawn_thread` accepts (key from `ThreadHost::pool`, managed locks via `model_conflict_in`), the refused ones and why, the working budget and the cost-cap state.
- Lead wait: `wait_threads` waits in the call on the attention signal and a 5 s tick, at most 900 s, with no model call
  (the web Agent panel and `connor tui` show "waiting on N threads" from the display-only `threads_waiting` event);
  a cancel ends it.
- Lead approvals: the lead has no approve, deny or grant tool:
  a child's requests go to the user (blocked state, notifications, Fleet, where the child sits under its lead) and do not mark the lead blocked.
- Lead stop: Fleet's "Stop children" (after a confirm) cancels a lead's working spawned children, also for a lead with no card of its own;
  Stop on the lead stops only the lead.
- Lead cost cap: the user-level `threads.costCap` (USD, default 10, `off`; `CONNOR_THREADS_COST_CAP`; no repo file)
  on the children's estimated spend refuses `spawn_thread` and `prompt_thread` once reached.
- Lead CLI runs (#783): children on CLI instances report no tokens, so each run of one the lead starts (spawn or prompt; a queued prompt counts when queued) counts toward the user-level `threads.cliRuns` (default 10, `0` = none; `CONNOR_THREADS_CLI_RUNS`; no repo file),
  kept in `<lead>.cli_runs.json` (`CliStates::take_cli_run`), on top of the 5-at-once and depth-1 limits; only a host with `ThreadHost::runs_cli` (`connor serve`) runs CLI children.
  A CLI lead under `connor serve` gets the six lead tools from its turn's MCP server (`routes/cli_delegate/lead.rs`, one implementation with API leads: `LeadCall`);
  no approval tool, `wait_threads` waits in the MCP call, and after a restart nothing runs by itself: the next turn hears the wait was interrupted (`<id>.lead_wait.json`).
- Lead restart: the wait is saved (`AgentThread::parked_wait`); after a restart nothing runs by itself:
  a lead stopped inside `wait_threads` shows "interrupted wait"
  (row `interrupted_wait`, thread view `interruptedWait`, Fleet card and web Agent panel banner with Resume),
  and only the user's Resume (`POST …/start {"resume_wait": {}}`, `AgentRunner::resume_wait`)
  waits again on the same threads until the saved deadline and goes on;
  the other calls of that step are answered "interrupted" (never re-run),
  a new message instead drops the wait,
  and a replayed `prompt_thread` is caught by the child's `prompted_by_call`.
- Lead threads in `connor tui` (#657): `tui/host.rs` (`TuiThreads`) is the TUI's `ThreadHost`; `/orchestrate [goal]` makes a lead;
  children run in the terminal's process holding their writer lock, with the same limits, cost cap and plan-mode refusal (all in the runner);
  `/fleet` `a`/`d` answers a child's request in the background, `s` twice stops a lead's children here, `r` resumes an interrupted wait;
  quitting stops the children and waits until they saved.
- Wake on child done (#780, docs/agent.md "Lead threads"): a per-lead switch, off by default, saved on the thread (`ThreadHeader::wake_on_child_done`); only the user sets it (`/wake on|off` in the web and `connor tui`, the Fleet card, `POST /api/agent/threads/{id}/wake {"on"}`), never a tool.
  A spawned child that ends (done, step limit, error or stopped) adds a note line to the lead's one wake queue item (`QueuedFrom::Wake`, `agent/threads/wake.rs`, `LeadWake`); after 2 s (`LeadWake::SETTLE`) it starts as one lead run when `LeadWake::ready` (no run, no pending request, no interrupted wait, wake item first, cost cap not reached), else a running lead takes it when its run ends done or it waits for the user.
  After a restart the switch stays and nothing fires by itself; a CLI-instance lead under `connor serve` wakes the same way; in `connor tui` the wake run starts only for the open lead.
- Lead stop_thread (#779): `stop_thread { id, reason? }` cancels a working child the lead started through `ThreadHost::cancel` (the user's cancel path),
  waits until it saved, and adds a `[context]` note `stopped by lead[: reason]` that `list_threads`/`read_thread` show;
  refused for another lead's or the user's thread and for a blocked child (its request stays the user's); allowed in plan mode, not a start;
  it lives in `LeadCall`, so CLI leads get it over their MCP server too.
  "Stop lead and children" (Fleet card of a working lead and web Agent panel "Stop all", after a confirm; `S` twice in `connor tui` `/fleet`;
  `POST …/cancel-tree`) stops the lead's run, then its working children; plain Stop still stops only the lead.

## Turn-end gate and checks

- Turn-end gate: when a turn that may have changed files ends, Connor runs `connor check` in the thread's root (all stages, a fresh index).
  New error findings in the touched components
  (write tools plus `git status`; "new" means not in the same check before the turn's first call that can change files)
  block the turn:
  the model is sent back once with a `[gate]` note, then the run pauses (`Approval::TurnGate`):
  allow overrides and ends the turn, deny sends the model back.
  A check that could not verify the current sources (an index error, or sources that changed during the check) never passes; it pauses the same way.
  Spec writes in the approval say what `Tightens:` and `Weakens:`.
- Gate off: `CONNOR_TURN_GATE=off` turns the turn-end gate off; untrusted repos and repos with no components skip it.
  `TurnGateHelpers::state` gives the reason (`GateState`);
  `GET /api/health` and the thread status show `turnGate: { on, reason }`,
  the web header shows `Gate off: <reason>` and the `connor tui` status line `gate off: <reason>`.
- Gate evidence: the check also runs the `holds` evidence tests of the touched components
  (sandboxed, as `connor check --evidence`; cached passes are not run again):
  a failing test is C0032 and blocks the same way.
  A write that changes a `by` test (body or attributes) asks for approval with `Weakens: changes the test that proves "…"`.
  Only tests whose cache key changed run;
  measured on this repo (28 `holds`, one `cargo test -p connor-backend`): about 1 s more when every pass is cached,
  16 s for a cold evidence cache with a built test binary, about 30 s after a Rust edit (the test binary rebuilds).
- Gate timing: measured on this repo (65 components, debug build, built `target`, 2026-11-10):
  8 s with a warm index; 26 s after a Rust edit (rust-analyzer re-indexes the whole workspace); 27 s cold.
- Gate in worktrees: the web thread view's `/check` also checks the thread's worktree
  (`GET /api/check?thread=<id>`; a fresh index from that checkout's cache, not saved in the findings trend).
- Component checks: a `.connor.jsonc` may list `checks` (`[{ "command": ["cargo", "test", "-p", "x"], "timeoutSecs": 300 }]`).
  When an agent turn ends, Connor runs the checks of each component (deepest `.connor.jsonc`) the turn wrote into.
  A failure is shown to the user and sent to the model as a `[check]` note in its next request; it never blocks the turn.
- Git hook: `connor hooks install [--pre-commit | --pre-push]` (default pre-push; a warm check takes about 8 s)
  writes a hook with the marker `# connor-hook v1` into `git rev-parse --git-path hooks` (shared by worktrees; `core.hooksPath` when set)
  that runs `connor check` and refuses on exit 1 or 2;
  `CONNOR_SKIP_HOOK=1` skips it.
  A hook file without the marker is never replaced; `connor hooks uninstall` removes only marked files.
  Needs a trusted repo.
  See `docs/check.md`.
- Mutation testing (#691, docs/check.md): `connor check --mutants [component]` (`--mutants-minutes`, default 30)
  runs `cargo-mutants` (looked up on `PATH` and `~/.cargo/bin`, never fetched; missing or an untrusted repo: `not checked` with the install hint, exit 2)
  through the evidence sandbox runner, in its own temp copy (the checkout is never mutated).
  It mutates only the non-test functions of the component that the Rust `by` tests of its `holds` reach (SCIP calls) and runs only those tests;
  a surviving mutant is the warning C0038 (weak evidence) at the `holds` line, naming the mutation and the tests that still pass.
  Progress on stderr; a run cut by the limit reports what it tested (`partial`, exit 2).
  Code: `check/evidence/mutants.rs`.
- Mutation testing of Vitest evidence (#691, docs/check.md): `--mutants` also runs StrykerJS (`@stryker-mutator/core` + `@stryker-mutator/vitest-runner`) once per `package.json` folder, same trust/sandbox/limit rules;
  `stryker` is looked up in `node_modules/.bin` (that folder, then up to the root; needs the vitest runner next to it), then `PATH`, never installed (missing: `not checked` / `partial: not checked` with `npm install --save-dev @stryker-mutator/core @stryker-mutator/vitest-runner`; `apps/frontend` does not list them).
  It mutates only the component files the `by` test files reference in the SCIP index, runs only those test files, and keeps its sandbox, report and vite/vitest caches in a temp dir (a wrapper vitest config moves the caches out of `node_modules`);
  a mutant the statement's `by` tests reach but none kills is C0038. A Stryker run cut by the limit has no result (`partial`).
  Code: `check/evidence/stryker.rs`.

## Indexes

- Rust index per package (#645, `scip/rust_crates.rs`): the Rust index is built per package:
  a package's key covers its own `.rs` files, those of the local packages it depends on,
  and shared Rust inputs (every `Cargo.toml`, `Cargo.lock`, toolchain/Cargo config, loose `.rs`);
  one rust-analyzer run over a generated `rust-project.json`
  (temp folder, symlinks to the repo, `cargo metadata --filter-platform <host>` with `NoBuild` env)
  indexes only the packages whose key changed,
  each is cached in `.connor-cache/scip/rust-crates/<package>/` (a worktree also reads the main checkout's, read only),
  and the merge is the `rust` index.
  Same symbols and references as `rust-analyzer scip .` (only the hover text of bin/test crate roots differs);
  untrusted, non-Unix or a failed `cargo metadata` falls back to the whole-workspace run.
  Measured 2026-11-10 under heavy machine load (load average ~35): `connor check` 5.6 s warm, 15.5 s after an `apps/cli` edit,
  29 s after an `apps/backend` edit (it and its dependent `apps/cli` re-index), 43 s cold.
- Rust public surface (#645, `scip/rust_surface.rs`): a package's cached index is named `<own inputs>-<surfaces of its local deps>.scip`,
  with its own surface in the `.surface` file beside it (then the deps' surfaces it was made with).
  The surface hashes the package's source with plain function bodies left out plus its non-local SCIP symbol info (signature, docs, kind);
  a body is kept for a `const fn`, a body with `impl`/`macro_rules`, or any doubtful range, so consts, macros, `use`s and impls count.
  A body-only edit re-indexes the edited package alone and reuses its dependents (this repo: `apps/backend` edits no longer re-index `apps/cli`);
  when the surface changed, the dependents run in one more rust-analyzer run. NoBuild unchanged.
- Index cache protection: sandboxed commands and the write tools cannot write `.connor-cache`
  (the index and the evidence passes the gate trusts; a sandboxed `connor check` builds a missing index into a temp file).
- Worktree index: a thread worktree keeps its own index in its `.connor-cache`;
  when it has no index for a key, it reads the main checkout's cached index for the same key
  (resolved with `git rev-parse --git-common-dir` and checked against `RepoTrust::main_root`;
  read only, never written or touched, never another key: `scip/worktree.rs`).
  So the first check in a fresh worktree (sources equal to the main checkout's) is a warm one:
  measured on this repo (2026-11-10, debug build, fresh linked worktree without `target` or `node_modules`, main cache warm)
  4.8 s instead of 22.5 s that ended in an index error.
  An index whose key changed is built in the worktree, so a TypeScript edit needs the project's `node_modules` there;
  without it the gate pauses as unverified and the reason names the missing `<project>/node_modules`
  and the fix (`npm ci`, or `scripts.setup` / `copy` in the main checkout's settings).
- Missing indexer (#633): an indexer that is not installed never fails `connor init`/`connor check`.
  The index is skipped (`ScipGraph.not_indexed`),
  the components that own its code are reported not indexed
  (`CheckReport.not_indexed`, a `warning: … not found; its components are not indexed` block on stderr, `notIndexed` in JSON),
  their absence findings (C0005, flow/expose/drift/review codes, unused allows of code stages) are left out
  and their unbacked claims are `unchecked`.
  The warning lists one fix per line, only for what is missing
  (install commands, `--fetch-tools`, `--skip-index <typescript|rust|python|go>` with the command that ran).
  `--skip-index` (repeatable, global) or the user-level `index.skip` turns an indexer off on purpose:
  no prompt, no download, one `note:` line, still unverified.
  `connor check` exits 2 when there are no error findings; the turn gate pauses as unverified; `connor approve`/`connor api` still fail.
- scip-typescript lookup (#633): the repo's `node_modules/.bin`, `PATH`,
  then the pinned copy (`SCIP_TYPESCRIPT_VERSION`, 0.4.0) in `~/.connor/tools/scip-typescript/<version>/` (used only when the project has a `node_modules`).
  Fetching it (the pinned Bun `BUN`, then `bun install --frozen-lockfile --ignore-scripts` from `scip/bun_locks/scip-typescript.lock` and a launcher `node_modules/.bin/scip-typescript` that runs it with that Bun: no Node or npm, never the repo's `package.json`; #795, `scip/bun.rs`) needs a yes:
  the one-time terminal prompt of `connor check`/`connor init` (a no is remembered in `declined-<version>`),
  `--fetch-tools`,
  or `tools.fetch: on`, a user-level key that neither repo file can set (`scip/tools.rs`). `rust-analyzer` lookup (#794, `scip/rust_analyzer.rs`): the `PATH` copy when its `--version` runs in the repo (a rustup proxy without the component does not), else the pinned standalone release (`RUST_ANALYZER`) in `~/.connor/tools/rust-analyzer/<version>/`, fetched with the same yes (`ScipTools::pinned`, `offer_pinned`) through `tools::ToolStore` (sha256-checked upstream archive, #793). `scip-python` (#796): `PATH`, then the pinned `SCIP_PYTHON_BUN` (0.6.8, `scip/bun_locks/scip-python.lock`) installed and run by the same Bun as `scip-typescript`; no Node or Python. Archive tools and Bun packages share `PinnedFetch` (`scip/tools.rs`); lookups for `connor doctor` (`LangIndexers::lookup`, `ScipTools::needs`) never fetch. `scip-go` (#797): `PATH`, `~/go/bin`, then the pinned upstream `SCIP_GO` (0.2.9; macOS arm64, Linux x86_64/arm64, none for Intel macOS); fetched only when `go` is on `PATH`, since scip-go runs it. `connor tools list` shows each pinned indexer (version, fetched path); `connor tools install [lang…]` fetches now, whatever `tools.fetch` says (no language: what `ScipTools::needs` finds missing and fetchable; #798). `connor doctor` marks fetched copies. The GitHub Action can run `connor tools install` and cache `~/.connor/tools` (`fetch-tools`, default off since releases bundle the indexers, #814). To bump a pin or check them all: `scripts/tool-pins.sh verify | rust-analyzer <tag> | bun <v> | scip-go <v> | lock <scip-typescript|scip-python|claude-agent-acp|codex-acp> <v>` (by hand, not CI; prints `ToolAsset` entries, rewrites `scip/bun_locks/*.lock` with the pinned Bun; #799). `connor tools bundle --target <triple> --out <dir>` writes every pinned indexer for a release target (`ToolStore::install_for`, `PinnedFetch::fetch_for` with a `ToolPlace`: JS packages installed by this machine's Bun, launched by the target's); the Bun launcher finds Bun relative to its own place, so a store can move (#810). Bundled indexers (#811, `scip::Bundled`): `<folder of the real connor executable>/tools` (symlinks resolved), laid out like `~/.connor/tools`, read only; looked up first for every language (TypeScript only with the project's `node_modules`), then repo/`PATH`, then `~/.connor/tools`, then a fetch. `connor doctor` says `(bundled with connor)`, `connor tools list` `(bundled)`. Release archives (#812): `release.yml` builds the binaries, a Linux `package` job runs `connor tools bundle` per target into `connor-<v>-<target>/tools/` (~88 MB tar.gz), and `smoke` runs `scripts/checks/release-smoke.sh` on native runners (install.sh into an empty HOME, Rust+TS+Python fixture indexed by the bundled tools, nothing downloaded). `scripts/install.sh` unpacks into `~/.local/share/connor/<version>/` (`CONNOR_HOME_DIR`), links `~/.local/bin/connor`, and removes older version folders it made; the Action links `connor` too.
- Python and Go indexes (#651): a Python project (outermost folder with `pyproject.toml`, `setup.py`, `setup.cfg` or `requirements.txt`) is indexed by `scip-python`,
  each `go.mod` folder by `scip-go` (labels `python <project>`, `go <module>`; loose `.py`/`.go` files outside them are not indexed).
  Lookup is `PATH` only (`scip-go` also `~/go/bin`; it needs `go`), never fetched; missing ones follow #633 (`--skip-index python|go`).
  No project code runs: `scip-python` gets an `--environment` file Connor writes
  from the `*.dist-info` `METADATA`/`RECORD` files of the project folder's virtual environments
  (a folder with `pyvenv.cfg`; no `pip`/`python`; their names are part of the index key),
  `scip-go` runs with `GOTOOLCHAIN=local` and `CGO_ENABLED=0` (`scip/langs.rs`).
  `pyproject.toml` and `go.mod` are manifests for C0001/`connor init`.
  Package rules `uses`/`never pypi:<name>` and `go:<module or std path>` (C0021/C0022/effect sets)
  read SCIP `python`/`gomod` external symbols (Go standard library as its package path, `net/http`; a `go:` rule covers paths below it)
  and the manifests `pyproject.toml`, `requirements.txt`, `go.mod` as text.
  References in Python `def`s and Go functions and methods get their caller from tree-sitter (`tree-sitter-python`, `tree-sitter-go`).
- Index watcher: `connor serve` watches the workspace (`.gitignore` respected; hidden folders, `target`, `node_modules` skipped).
  After 1.5 s without changes it rebuilds only the SCIP indexes whose key changed, in the background, one rebuild at a time.
  During a rebuild, requests use the last good index, and `index` entries show `stale` / `rebuilding` / `lastError`.
  A failed rebuild keeps the last good index of that indexer and does not hold back the others.
  An indexer run that passes 30 minutes is killed with its child processes and counts as failed.
  `GET /api/index` gives the state per indexer.
  `CONNOR_WATCH=off` turns the watcher off.
  A watcher error only gives a warning.
  `connor check` always builds synchronously.
- Web file tree (#718): icons, colours and indent like Terminator's explorer.
  File icons: Material Icon Theme SVGs (MIT, `apps/frontend/src/files/langs`, separate files loaded per row) by name, then extension; else Lucide (`lucide-react`, ISC).
  Folder icons: Lucide by role (`fileIcons.ts`): ignored or build output → FolderX, `src`/`lib` → FolderCode, tests → FolderCheck, `.git`/`.github` → FolderGit.
  Colours are the `--tree-*` and `--git-*` tokens in `styles.css` (dark in `:root`, light under `[data-theme='light']`); test and excluded folders get a faint row.
  `GET /api/explore/status` (read-only) gives the porcelain status of the workspace root; file names take their status colour and letter, folders with changes inside the modified colour.
  14px indent per level with 1px guide lines.
- Chart card icons (#820, #824): cards and the inspector head draw the tree's icon (`PathIcon` in `files`).
  A spec's `icon <name>` overrides it; the allowed names are `ICONS` in `apps/backend/src/spec/icons.rs` and `COMPONENT_ICONS` in `apps/frontend/src/files/componentIcons.ts` (a vitest keeps them equal).
- Dense chart levels (#717, docs/interfaces.md "Chart", `chart/density.ts`): ELK merges the edges at each card (`elk.layered.mergeEdges`), so edges share trunks.
  Every declared `uses` is drawn, also where code links the pair (`bundleEdges` keeps `uses` over an uncounted import) and to an outside stub (`declaredStubs`, kept while Outside is `auto`).
  A widely used card (`hubFanIn`: edges in from at least 6 cards and 30% of the level) shows `⇢N`; its undeclared edges in are drawn on focus only and not routed.
  The automatic fit may go down to 8 px titles; the footer counts the cards off-screen after each pan or zoom and offers "Fit all", which holds for the level.
- API instance base URL (#609 §1, docs/agent.md "API instances"): an API instance in the user-level providers file may set `baseUrl` (http/https, no credentials; `ProviderInstance::refused_base_url`), which wins over the provider's `*_BASE_URL` for that instance only (`ModelSettings::overridden_var`); shown by `connor config show --origin` and as `baseUrl` in `GET /api/agent/providers`.
- Spec Mermaid check marks (#135, docs/components.md "Render the specs"): `classDef finding` (red) on a component with a `violated` claim, `classDef open` (dashed) on one with only `open` claims; machine transitions read `event [guard] / updates`; `connor spec mermaid --plain` skips the check. A transitive C0010 names the path (`` `a` → `b` → `c` ``) before the hops.
- Thread message queue (#781, docs/agent.md "Message queue"): messages sent during a run wait in `.connor-state/threads/<id>.queue.json` (`agent/threads/queue.rs`, `ThreadQueue`, at most 20; `QueuedMessage` names `user`, `cli` or `lead`); the thread view has `queued`; `GET`/`POST /api/agent/threads/{id}/queued`, `DELETE …/queued/{item}`, `POST …/queued/send` (`routes/agent_runs/queue.rs`).
  A run that ends done or at the step limit hands its run lock to a run of the first queued message (`RouteHelpers::next_queued`, `TuiThreads::next_queued`, the TUI's `after_run`); an approval pause, a cancel, a hook block or an error keep the queue.
  `prompt_thread` on a working or blocked child queues (`ThreadHost::queue`; same turn limit, cost cap and call-id replay check); `connor thread prompt --queue` queues from the CLI (exit 0).
  Nothing drains at start-up: after a restart a kept queue waits until the user acts (Send now / `/queue send`, a new message, or drop), like an interrupted wait's Resume.
