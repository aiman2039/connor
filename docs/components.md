# Components

A component is a folder with a `.connor.jsonc` file. It owns every file below it, except
files inside a deeper component.

Each component has up to three files:

| File | Holds | Checked by `connor check` |
| --- | --- | --- |
| `.connor.jsonc` | Metadata (title, one-liner), agent settings (rules, hooks, checks, MCP) | Yes: C0002 |
| `.connor.md` | Notes for people and agents, plus one ```` ```connor ```` block with the intent | Only the block: C0008 and later |
| `AGENTS.md` (optional) | Rules for agents working in this folder | No |

Every folder with a `Cargo.toml` or a `package.json` must be a component (C0001).
`connor init` creates the first two files for you.

## `.connor.jsonc`

JSON with comments. Only `title` is required.

| Field | Type | Meaning |
| --- | --- | --- |
| `title` | string | Short name. Required. |
| `oneLiner` | string | One sentence. Optional: the `purpose` in `.connor.md` is the source of the summary line, and `oneLiner` is read only when the spec has no `purpose`. When both exist and differ, `connor check` gives the warning C0026 and `--fix` removes `oneLiner`. `connor init` does not write it. |
| `paragraph` | string | Longer description, shown in the UI. |
| `spec` | string[] | Old: short statements about the component, shown in the UI. Not checked, and a warning (C0031): write them as `holds` or `unverified` in `.connor.md` (`connor spec migrate` moves them). Read for one more release. |
| `status` | string | `draft` (written by `connor init` or by the model) or `approved` (only by the owner: `connor approve` or Approve in the chart). Any other value is an error. The web UI shows it. An agent can never change it, not even with approval. |
| `rules` | string[] | Rules sent to the agent every turn, for threads scoped here or below. |
| `prompt` | object | `systemPrefix`, `systemSuffix`, `userPrefix`, `userSuffix`: text put around the system prompt and around each of your messages. Root first, joined by a blank line. |
| `hooks` | object[] | Commands run on agent events. See [agent.md](agent.md#hooks). |
| `checks` | object[] | Commands run after an agent turn that wrote here. See [agent.md](agent.md#component-checks). |
| `mcp` | object | MCP servers for the agent. See [agent.md](agent.md#mcp-servers). |
| `factsHash` | string | Fingerprint of the code facts the description was approved against: the component's real dependencies, its top-level public Rust items and its manifest packages (the facts `connor check` computes). When they change, the chart marks the card stale and `connor check` gives C0027 for an approved component. Written by `connor approve` / the chart; an agent can never change it. |
| `facts` | object | `{ uses, items, packages }`: the facts behind `factsHash`, so C0027 and the chart name what changed ("2 new dependencies (`a`, `b`)"). Written with `factsHash`. |
| `inferredEdges` | object[] | Model-proposed edges that you approved or rejected in the UI. Written by Connor. |
| `declaredDeps`, `allow` | | Old format. Use `.connor.md` instead (C0009). `connor spec migrate` moves them. |

`rules`, `prompt`, `hooks` and `mcp` apply to threads scoped to this folder or below.
Connor collects them from the repo root down to the thread's scope.

An example (the `crates/core` component of a small workspace):

```jsonc
// core: shared library (JSONC: comments allowed)
{
  "title": "core",
  "paragraph": "Pure functions. No I/O, no network.",
  "status": "approved",
  "rules": ["Keep functions pure."],
  "prompt": {
    "systemPrefix": "You work on the core library.",
    "userSuffix": "Run the tests before you finish."
  },
  "hooks": [
    { "event": "pre_tool", "command": ["scripts/guard.sh"], "tools": ["write_file", "edit_file"], "timeoutSecs": 5 }
  ],
  "checks": [
    { "command": ["cargo", "test", "-q", "-p", "core-lib"], "timeoutSecs": 300 }
  ],
  "mcp": {
    "docs": { "command": ["npx", "-y", "some-mcp-server"], "env": { "LOG": "warn" }, "tools": ["search"] }
  }
}
```

A real one from this repo, `apps/cli/.connor.jsonc`:

```jsonc
// connor CLI metadata (JSONC)
{
  "title": "connor-cli",
  "oneLiner": "The `connor` binary: `connor check` (rustc-style text or JSON), `connor chat` (scoped agent in the terminal) and `connor acp` (agent for editors).",
  "paragraph": "Thin command-line front end over the backend check module. ...",
  "status": "approved",
  "checks": [{"command": ["cargo", "test", "-q", "-p", "connor-cli"]}]
}
```

## `.connor.md`

Markdown. Write anything you want people and agents to know. Connor checks only the one
fenced block with the info string `connor`. The fence must start at column 1. Line
numbers in findings are lines of the whole file.

From this repo, `apps/backend/src/agent/.connor.md`:

````markdown
# agent

Connor's native agent loop and its scoped tools (read anywhere; gated writes and commands).

```connor
component apps/backend/src/agent
purpose "Connor's native agent loop and its scoped tools (read anywhere; gated writes and commands)."
uses apps/backend/src/config, apps/backend/src/llm, apps/backend/src/scope, apps/backend/src/spec
# The agent reaches models only through llm; it never sees stored credentials.
never apps/backend/src/routes
```
````

## The `connor` block

One statement per line. `#` starts a comment (outside quotes). Folders are repo-relative.

| Statement | Meaning |
| --- | --- |
| `component <folder>` | First line. Must be the folder that holds the file. |
| `purpose "<text>"` | One-line purpose: the component's summary line (chart card, thread scope, `connor check` lists). Chart revisions write it here. |
| `uses <folder>, <folder>` | Components this one may depend on. Each real dependency in non-test code must be listed (C0004), in every component, also one without a `uses` line; each entry must be used, tests included (C0005). `connor check --fix --fix-uses` (and `connor init` for new components) writes the missing entries from the code and prints the diff. |
| `shared` | A module every component may use without a `uses` entry (e.g. `error`, `config`). A dependency on it is never C0004; `never`, the layers, `expose` (`require expose` asks a shared component for one) and the chart still apply: the chart shows a `shared` badge on the card instead of its incoming edges, which show on focus. Adding `shared` weakens the spec, removing it tightens. |
| `never <folder>, <folder>` | Components this one must not depend on, directly or through other components, including folders inside them (C0010). |
| `never direct <folder>, <folder>` | Same, but only for direct dependencies. Chains through other components are not reported. |
| `expose <name>, <name>` | The only symbols of this component that other components may use (C0019). A name is a symbol (`run`), a type (`Store`, which also exposes its methods, fields and variants), a member (`Store::open`) or a module. Without `expose` there is no limit. Uses from the component's own sub-components, and uses of its test-only symbols (under a test attribute, in a test file, or in a module file declared as `#[cfg(test)] mod x;`), do not count. `connor api expose <folder>` proposes a first list. |
| `generated <name>, <name> by "<what makes them>"` | Symbols of this component that a build script or a macro makes (for example `generated Greeter, HelloRequest by "tonic-build (build.rs)"`). Connor never runs them, so the index does not have these symbols. Names are written as for `expose`; a type covers its members. `expose` and flow steps accept them: no C0019 for the name, no C0012 for `<folder>.<name>`, and no C0011 for a step with such an end (the index cannot see that call). The claim that rests on one is `unchecked`, never `proven`. `entry` does not accept them. A name that the index has (outside tests) is C0012: remove it from `generated`. `by "…"` is required. |
| `stability stable` / `stability unstable` | How public API changes of this component are reported (default `stable`). Stable: a breaking change (an item removed or its signature changed) is C0013, an error. Unstable: every change is C0020, a warning. Added items are always C0020. |
| `uses crate:<name>, npm:<name>, pypi:<name>, go:<module path>` | Third-party packages this one may use. Each entry must be used (C0022). Once one is listed, the list of that kind is closed: every other crate (npm package, Python distribution, Go module) is C0021. Can share a line with folders. |
| `never crate:<name>, crate:<name>::<module>, npm:<name>, pypi:<name>, go:<path>` | Third-party packages (or modules of one, such as `crate:std::process`, `go:os/exec`) this one must not use (C0021). |
| `effect <name> = <package>, <package>` | Root component only: a named effect set, for example `effect net = crate:reqwest, crate:std::net, npm:axios`. |
| `effects none` / `effects <name>, <name>` | The only effects this component's own code may have (C0023). |
| `effects transitive none` / `effects transitive <name>, <name>` | Same, and the functions its code calls in other components count too (C0023 with the shortest call chain). |
| `never effect <name>, <name>` | Effects this component's own code must not have (C0023). |
| `never transitive effect <name>, <name>` | Same, and a chain of non-test calls into another component that has the effect counts too (C0023 with the shortest call chain). |
| `layer <name>` | The component's layer. Child components without their own `layer` inherit it. The name must be in the root `layers` (C0024). |
| `tag <name>, <name>` | The component's tags. Child components inherit them. |
| `icon <name>` | The component's picture on the chart card and in the inspector, instead of the folder icon. One of: bell, book, bot, box, brain, chart-bar, clock, cloud, code, cpu, database, eye, file-text, git-branch, globe, hard-drive, key, layers, list-checks, lock, map, message-square, monitor, network, package, plug, scale, search, server, settings, shield, sparkles, terminal, users, workflow, wrench, zap (Lucide icons). Not inherited; any other name is a spec error. |
| `layers <top> > <next> > …` | Root component only: the layers from top to bottom. A dependency from a lower layer to a higher one is C0024. |
| `tag <a> never tag <b>` | Root component only: a component tagged `a` must not depend on one tagged `b` (C0024). |
| `acyclic off` | Root component only: turn off the cycle rule (C0015), which is on by default. |
| `forbid <rule>, <rule>` | Constructs the component's own non-test Rust and TypeScript code (not its sub-components, not test files or items under `#[cfg(test)]` / `#[test]`) must not have (C0035, at the `file:line` of each hit): `unsafe` (an `unsafe` block, fn, impl or trait), `panic` (`.unwrap()`, `.expect(…)`, `panic!`, `todo!`, `unimplemented!`, `unreachable!`, also inside macro arguments), `index` (direct indexing and slicing; its own rule, as it is common), `blocking_in_async` (in an `async fn`, `async` block or `async` closure: a `std::sync` lock guard that a later statement of its block holds across `.await` before `drop`, or a blocking `std::fs::*` / `std::thread::sleep` call; a plain closure such as `spawn_blocking(\|\| …)` does not count). In TypeScript (not `.d.ts`, `*.test.ts`, `__tests__/` or `if (import.meta.vitest)` blocks): `unsafe` is the `any` type, `@ts-ignore` / `@ts-nocheck` / `@ts-expect-error` and `eval` / `new Function`; `panic` is a `throw` outside a `try` block of its function and a non-null assertion `x!` (an `as` cast is not a hit: it throws nothing and narrowing casts are common); `index` does not apply (`a[i]` is `undefined`, not a throw); `blocking_in_async` is a `fs` / `child_process` `*Sync` call in an `async` function, arrow or method. tree-sitter finds them and no repo code runs; when the SCIP index has the file, it must reference the `std` item (TypeScript: a `*Sync` function of `@types/node`). Each rule is one claim. An exception is `allow C0035 <rule>:<file> reason "…" until YYYY-MM-DD` (the `until` is required); it covers the hits of that rule in that file. |
| `allow <code> <target> reason "<why>" [until YYYY-MM-DD] [issue #<n>]` | Suppress one finding. Use it only for an intentional, temporary exception. After the `until` day it expires: the finding comes back with the warning C0025. |
| `require allow until` | Root component only: every `allow` needs an `until` (else C0006). |
| `require reviewed` | Root component only: an approved component whose code facts changed since the approval fails the check (C0028 instead of the warning C0027). |
| `require flows for entries` | Root component only: a flow step must name each HTTP route handler and each `entry` (else C0033). See "Spec coverage" in [check.md](check.md). |
| `require boundary` / `layer` / `expose` / `effects` / `holds` | Root component only: every component but the root needs a `never`, a `layer` (its own or a parent's), an `expose` (only when a component other than its descendants and ancestors uses it: the uses `expose` limits), an `effects`, or a `holds`/`unverified` line (else C0034). Gaps listed in `connor-coverage.json` (`connor check --update-coverage`) do not fail. |
| `require holds property` / `proof` | Any component, once: each of its own `holds` claims needs at least that evidence tier (`property`: a test that uses a property-testing package, or a Kani proof; `proof`: a Kani proof), else C0040. Not its children's claims, not `unverified` lines. Raising the tier tightens the spec, lowering it weakens. See [check.md](check.md). |
| `entry <folder>.<symbol>` | An entry point that is not an HTTP route (a CLI command, a job). `connor check -v` counts it with the routes; under `require flows for entries` a flow must name it (C0033). |
| `guard <from> -> <sink> via <gate>` | Every non-test call path from `from` to `sink` passes through `gate` (#686); else C0036 with the shortest bypass. Each end is `<folder>` (every function in it, sub-components included) or `<folder>.<symbol>` (a function, or every method of a type). See "Guards" below. |
| `flow <name>` | Start a flow. The indented lines below it are its steps. |
| `  <from> -> <to>` | A call step. Each end is `<folder>` or `<folder>.<symbol>`; a method is `Type::method`. Non-test code in `from` must call `to` (C0011). |
| `  <from> => <to>` | A use step: `from` uses the type or value `to` (C0011). |
| `  <from> ~> <to> [within <n>]` | A reach step: a chain of at most `n` non-test calls (default 4, at most 8) leads from `from` to the function `to` (C0011). |
| `  branch <from> -> <to>` | A step that leaves a point the flow already reached. Without `branch`, a step must start where the previous step ended (C0018). `=>` is allowed too. |
| `  emits <folder>.<symbol>` | The flow produces this symbol. It must exist (C0012) and a function of the flow must refer to it (C0011). |
| `holds "<statement>"` | A behaviour of the component. The indented `by` lines below it name the tests that prove it (C0029, C0030). |
| `  by <folder>.<test>` | A Rust test function of the component or a child: `apps/backend/src/init.tests::keeps_existing_file`. It must have `#[test]` (or `#[tokio::test]`) and not be `#[ignore]`d. |
| `  by <file> "<test title>"` | A vitest test: `apps/frontend/src/chart/claims.test.ts "draws no edge"`. |
| `  by kani <folder>.<harness>` | A Kani bounded model-checking harness of the component or a child: a function with `#[kani::proof]` (usually behind `#[cfg(kani)]`), named by its name or `module::name`. `connor check --evidence` runs `cargo kani --harness <harness>` in the crate folder; without `cargo-kani` the claim stays `unchecked`. |
| `unverified "<statement>" reason "<why>"` | A statement that no test proves yet. The reason is required and says what is missing. |
| `machine <name>` | Start a state machine. The indented lines below it declare it. |
| `  enum <folder>.<symbol>` | The code enum of the states (its variants in snake_case). |
| `  table <folder>.<symbol>` | The code table of `(From, Event, To)` entries. |
| `  initial <state>` | The start state. |
| `  terminal <state>, <state>` | States where a run ends. |
| `  <from> -> <to> on <event>` | One transition. A state may have one transition per event, or more when each has a guard and no two guards can both be true. |
| `  <from> -> <to> on <event> [<guard>] / <updates>` | A transition with a guard (`[retries < 3 and n == 0]`; op `==`, `!=`, `<`, `<=`, `>`, `>=`) and updates (`/ retries += 1, n = 0`; `=`, `+=`, `-=`). Both are optional. |
| `  var <name> <min>..<max> [= <initial>]` | A bounded integer of the machine (initial value: `min` unless given). A machine's ranges give at most 1000000 combinations. |
| `  invariant <from> -> <to> via <state>` | Every path from `from` to `to` passes through `state`. |
| `  invariant never <from> -> <to>` | No path from `from` reaches `to`. |
| `  compose <machine>, <folder>.<machine>` | Instead of the lines above: check these machines together. A shared event happens in each machine that knows it at once (C0017). |
| `  always <expr>` | In a `compose` block: the expression is true in every reachable composed state. Atoms are `<machine>.<state>` or `<machine>.<var> <op> <n>`. |
| `  eventually <expr>` | In a `compose` block: every run that stops passes a state where the expression is true. |
| `  bound <n>` | In a `compose` block: the most states the search visits (default 100000, at most 1000000). |

A component never needs to list its own child folders in `uses`.

HTTP edges in the chart are textual matches between frontend literals and route paths.
They are not dependencies: `connor check` and `never` read only code references and Cargo
dependencies, so an HTTP edge into a folder under `never` is not a finding.

### Dependencies

Connor finds real dependencies from the code index (calls, type, constant, static and
enum-variant references) and from Cargo path dependencies.

```connor
component apps/cli
purpose "The `connor` binary."
uses apps/backend, apps/backend/src/routes
never apps/frontend
```

### Third-party packages and effects

`crate:`, `npm:`, `pypi:` and `go:` entries in `uses` and `never` are about packages from
outside the workspace. Connor reads the component's own `Cargo.toml`, `package.json`,
`pyproject.toml` (`[project] dependencies`, `[tool.poetry.dependencies]`),
`requirements.txt` and `go.mod` (direct `require`s) as text, never `setup.py` (not
`dev-dependencies`, `devDependencies`, extras, `// indirect` requires, path, `workspace:`
or locally replaced packages), and the non-test references from the component's code to
symbols the index does not define. A component without its own manifest is checked
against those references only. `std`, `core`, `alloc`, `proc_macro`, `test`, `typescript`,
`@types/*`, the Python standard library (`python-stdlib`) and Go standard library
packages (a path without a dot in its first element) never need a `uses` entry, and
neither does the project's own package (the `name` in its `package.json`, the Python
project's folder name, the `module` of its `go.mod`).

`pypi:` names compare as PyPI does (case, `-`, `_` and `.` alike). A `go:` entry names a
module path or a standard library package and covers the paths below it: `never go:net`
forbids `net/http` too. Python references are named by the installed distribution that
holds the imported file, so they need the project's virtual environment (a folder with
`pyvenv.cfg`, such as `.venv`) in the project folder; Connor reads its `*.dist-info`
files and runs no `python` or `pip`.

```connor
component crates/core
purpose "Domain types. Pure: no I/O."
uses crate:serde, crate:thiserror
never crate:tokio
effects none
```

Effect sets live in the root spec, so every component uses the same names:

```connor
component .
effect net = crate:reqwest, crate:hyper, crate:std::net, npm:axios, pypi:requests, go:net
effect fs = crate:std::fs, crate:tokio::fs
effect process = crate:std::process
```

`effects none` says the component's own code has no effect from any set; `effects fs`
permits only `fs`; `never effect net` forbids one. Only the component's own code counts:
a call into another component that has the effect is not a finding there. Use `never`
on that component to forbid the dependency, or a transitive rule to forbid the effect.

`transitive` (#687) follows the calls, as `never <folder>` does and `never direct
<folder>` does not: `never transitive effect net` and `effects transitive none` also
forbid an effect that any function the component's code calls has, through any number of
non-test calls into other components (its own sub-components included). Without
`transitive` a rule stays direct-only. The finding is C0023 (same target,
`effect:<name>`) with the shortest chain, one `file:line` per call and the effect's own
reference last:

```text
`a` has effect `net` through `crate:std::net` by a chain of calls, but its spec forbids it:
a/src/lib.rs:2 calls `outer` -> b/src/lib.rs:2 calls `connect` -> b/src/lib.rs:5 uses `std::net`
```

Connor computes it on the SCIP call graph: the strongly connected components (Tarjan),
then one bottom-up pass per effect set says which functions reach the effect. A call
through a trait or a function pointer is a call to the trait method, not to an
implementation, so a chain through one is not seen. `transitive` is a keyword, not an
effect name.

### Guards

`guard <from> -> <sink> via <gate>` states a must-pass-through rule: every non-test call
path from `from` to `sink` goes through `gate`. `flow` proves that one path exists;
`guard` proves that no path skips the gate.

```connor
component apps/backend/src/agent
# Hook commands are read from `.connor.jsonc` only after the repo-trust check.
guard apps/backend/src/agent.HookHelpers -> apps/backend/src/scope.ScopeHelpers::read_connor_meta via apps/backend/src/agent.HookHelpers::collect_sourced
```

Connor removes the gate functions from the non-test SCIP call graph (built once per
check, in `petgraph`) and searches breadth first from `from`. If it still reaches `sink`,
the guard is violated (C0036) and the message has the shortest such chain, one
`file:line` per call. If not, the guard is `proven`, and its witness is the shortest
path through the gate. With no path at all it is also `proven`, and its `detail` says
so. Nothing runs: the search reads the cached index and takes milliseconds. Each guard
is a claim (kind `guard`) on the chart, drawn from `from`'s folder to `sink`'s folder.

A gate is a function on the path: `sink` must be called by the gate or by a function it
calls. A check that returns before its caller makes the call (`if !trusted { return };
spawn()`) is not on the path to `spawn`; name as gate the function that does both. A
call through a trait or a function pointer reaches the trait method, not an
implementation. Adding a guard is `Tightens:` in the approval.

### `allow`

The target depends on the code. See [check.md](check.md) for which codes you can
suppress.

```connor
component crates/app
purpose "demo binary"
uses crates/core
allow C0011 open reason "planned flow, built in the next change"
```

### Flows

A flow is a short, connected schematic of how components work together: one path through
the code. Each step starts where the previous step ended; `branch` goes back to a point
the flow already reached. From `apps/cli/.connor.md`:

```connor
component apps/cli
# (purpose, uses and never lines left out here)
# `connor check`: the CLI runs the checker stage by stage; the dependency stage loads the SCIP index.
flow check
  apps/cli.CheckCommand::execute -> apps/backend/src/check.CheckHelpers::run
  apps/backend/src/check.CheckHelpers::run -> apps/backend/src/check.CheckHelpers::stage_findings
  apps/backend/src/check.CheckHelpers::stage_findings -> apps/backend/src/check.CheckHelpers::code_facts
  apps/backend/src/check.CheckHelpers::code_facts -> apps/backend/src/check.DependencyHelpers::load_scip_partial
  emits apps/backend/src/check.CheckReport
```

`->` is a call, `=>` is the use of a type or value (for example a `struct`). `~>` is a
chain of calls: write it when the middle layers do not matter to the flow, instead of a
step that is not true or a list of every helper. `a.f ~> b.g within 2` passes when `f`
calls `g`, or calls a function that calls `g`. The check finds the shortest chain and keeps
it as the step's witness path (see [check.md](check.md#claims-and-verdicts)). A method is
written `Type::method` (for a Rust trait method, the type is the trait); a free function
may be written bare or with its module (`deps::owner`). A name that matches two
functions is a finding, and so is a name that only exists in test code.

Only non-test code counts. A call through a trait is a reference to the trait method, not
to an implementation, so a step for it names the trait method. A `Cargo.toml` line is
not a call.

A step to a symbol that does not exist or is ambiguous is C0012. A step with no call
behind it (for `~>`, no chain short enough) is C0011. A step that does not continue the path, or whose arrow does not fit
its symbols, is C0018.

### Statements: `holds` and `unverified`

The rules that say what a component does are claims too. Each statement is either backed by
tests or marked as not verified, with the reason in the spec where a reviewer sees it:

```connor
holds "Commands are argv arrays, never shell strings"
  by apps/backend/src/agent/toolbox.tests::rejects_shell_string
holds "Never overwrites an existing file"
  by apps/backend/src/init.tests::keeps_existing_file
unverified "Keeps prompt prefix stable for provider caching" reason "needs a provider recording"
```

A statement that a structural rule can express is that rule, not a `holds`: "No dependency
on the check module" is `never apps/backend/src/check`; "Pure: no I/O" is `effects none`.

`connor check` checks that each `by` test exists and runs (C0029, C0030). `connor check
--evidence` also runs the tests in the agent's sandbox (`cargo test -p <package> --
--exact <path>`, one run per package; `npx vitest run --configLoader runner --no-cache <file> -t <title>`, so nothing is written to the read-only `node_modules`): every test
passes → `proven`, one fails → `violated` with C0032 and the end of its output. A pass is
cached in `.connor-cache/evidence/` while the test, the toolchain files and the sources of
the component and of the components it depends on are unchanged, so a plain `connor check`
shows `proven` without running anything, and a statement goes back to `unchecked` (`why:
"evidence not run"`) after a change until the tests run again. The turn gate runs the
evidence of the components a turn touched, and a failing test blocks the turn. A write that
changes the body or attributes of a `by` test asks for approval and names the statement
(`Weakens: changes the test that proves "…"`); adding tests needs none. The agent's
system prompt lists the statements of the components from the repo root to its scope. In
an approval for a spec write, removing a `holds` or a `by` line, or turning a `holds` into
`unverified`, is under `Weakens:`. The chart shows `holds 3/5` on a card and lists each
statement with its verdict and tests in the inspector.

Statements a model proposes (the answers of a submitted review queue, a chart revise or a
description refresh) become `unverified "<text>" reason "proposed by model"` lines of the
component's block only after the user accepts them. The web shows the exact lines the write
adds, with the approval text an agent's spec write shows (`Tightens: adds …`), and Accept or
Reject; nothing is written before Accept. A queue submit waits for the decision
(`confirm` in its reply; Reject submits the answers without the lines; `/bisect submit
accept` or `/bisect submit reject` in the TUI). A revise or refresh saves the title and
paragraph and returns the lines as `statements`, with `purpose: {old, new}` when the model's
summary differs from the spec's `purpose` (the card shows both; the spec keeps the old one
until Accept). Accept sends them to `POST /api/graph/statements` (`folder`, `statements`,
`purpose`). For a component without a spec the summary is `oneLiner` in `.connor.jsonc`:
it waits the same way (`purpose.file` names the file) and is written only on Accept. A
statement already in the block is not added twice. A reviewer turns one into a `holds` by
naming the tests that prove it. No prose goes into `.connor.jsonc`.

### Machines

A `machine` declares a state machine that the code implements as one enum and one table of
`(From, Event, To)` entries. `connor check` compares them both ways (C0016) and searches
the declared machine exhaustively for dead ends, unreachable states and broken invariants
(C0017). From `apps/backend/src/agent/.connor.md`:

```connor
machine agent_run
  enum apps/backend/src/agent.RunPhase
  table apps/backend/src/agent.RUN_TRANSITIONS
  initial idle
  terminal ended
  paused -> running_tools on decision
  invariant paused -> calling_model via running_tools
```

A `machine` block with `compose` checks machines together (#692). It has no states of its
own. The composed machines run side by side; an event that more than one of them knows
happens in all of them at once, so it can happen only when each of them can take it. A
machine of another component is `<folder>.<machine>`. The stateright model checker (a Rust
library, no JVM) searches the composed states breadth first and reports as C0017, with a
shortest trace:

- a deadlock (two or more machines, or one with guards): no event can happen and not every
  machine is terminal;
- a variable out of its range: an update that takes a `var` past its `<min>..<max>`;
- a broken `always <expr>`: a reachable state where the expression is false;
- a broken `eventually <expr>`: a run that stops and never passed a state where the
  expression is true. A run that loops forever is not a break (no fairness rules).

An expression is atoms `<machine>.<state>`, each with an optional `not`, joined by `and`
(binds first) and `or`. A search that stops at `bound <n>` states before it saw every
state is a C0017 finding too: "bounded at <n> states". A trace longer than 12 states shows
its first and last 4 states. Adding a composed machine, a property or a higher `bound`
tightens the spec.

```connor
machine agent_run_ends
  compose agent_run
  eventually agent_run.ended
```

A machine may declare bounded variables, and its transitions may have guards and updates.
The values are part of the composed state, so a `compose` block checks the guards exactly;
a guard reads the values before the step, and the updates of one step apply in order. Each
`var` has a finite range, so the search stays finite. An expression atom may test a value:
`<machine>.<var> <op> <n>`. Traces show the values after each machine's state
(`(retry.running, retry.retries=1)`).

```connor
machine retry
  enum apps/x.Phase
  table apps/x.TRANSITIONS
  var retries 0..3 = 0
  initial running
  terminal done, failed
  running -> retrying on fail [retries < 3] / retries += 1
  running -> failed on fail [retries >= 3]
  retrying -> running on retry
  running -> done on finish
machine retry_bounded
  compose retry
  always retry.retries <= 3
```

Two transitions on the same event from the same state need guards that cannot both be
true; the parser checks this over the ranges. The code table cannot carry guards, so C0016
compares only the `(From, Event, To)` shape. The flat search of a machine does not read
the values: it takes every guard as possibly true. In the spec diff, a smaller range or a
guard that lets fewer values through tightens; a wider range, a looser guard, a new initial
value or changed updates weaken.

`connor spec mermaid` draws each machine as a state diagram. The agent refuses a
transition that the table does not allow, and writes each transition to the thread log.
`connor spec replay [<thread>]` checks the logged transitions against the table.
`connor trace verify <log.jsonl>` does the same for any machine or `compose` block, from a
`tracing` JSON-lines log (see [check.md](check.md#trace-verify)). In the web UI, the
diagram of a composed machine lists the C0017 findings of its `compose` blocks; the shown
one highlights the trace's states (numbered by their place in the trace) and the steps the
machine takes.

## `/init`

`/init [component]` in `connor tui` or the web agent composer works on the component that
holds the thread's scope, or the named component folder, in the main tree:

- **No `.connor.md`:** Connor writes one as `connor init` does: the `title` as the
  heading, the `oneLiner` as prose and `purpose`, and `uses` from the real dependencies
  (the code index, as `connor check` sees them). No model is asked. The TUI shows the
  new file; the web says where it is (`/spec` opens it).
- **A `.connor.md` exists:** Connor asks the thread's model for better prose around the
  ```` ```connor ```` block: a purpose paragraph and notes for agents, from the component's
  file list, its real dependencies and the current text. The block is not sent back by the
  model: Connor keeps it as it is and only adds real dependencies that `uses` does not list
  (never one under `never`). The proposal shows as a diff (TUI: an overlay, `y` writes,
  `n` / `q` drops; web: a center view with Apply and Discard). Nothing is written before
  you confirm, and Apply refuses when the file changed since the proposal or the block
  changed other than in `uses`.

The first run can take a while (it builds the code index). API: `POST /api/init
{thread?, component?}` → `{kind: "created", file, content}` or `{kind: "proposal", file,
base, content, diff, addedUses}`; `POST /api/init/apply {component, base, content}`.

## `connor init --auto`

`connor init --auto` fills every component's `.connor.md` with a model and lets
`connor check` decide what stays. The model is your choice: `--provider`, `--model`,
`--effort` and the `CONNOR_*` settings as in `connor chat`, or `--instance <id>` for a CLI
provider instance. The run:

1. Runs `connor init` and `connor check --fix --fix-uses`.
2. **Populate.** For each component that is not filled yet, leaves first, the model
   writes Overview, Side effects and Notes for agents, and proposes invariants. Small
   sibling components share one ask (at most 6 components, 16 KB of prompt). The
   invariants become `unverified "…" reason "proposed by model"` lines; the generated
   sections (Interface, Invariants, Verification) come from the block. A placeholder
   `purpose` is replaced; a written one stays. A component that has every section and a
   real `purpose` is not asked again.
3. **Rules.** For each component it filled, the model may propose `never <folder>`,
   `never effect <set>`, `effects …` / `effects none` and `layer <name>` lines; `expose`
   comes from today's real uses (as `connor api expose`), never from the model. A line
   is screened first: only these kinds, it must parse, add a rule and loosen nothing, and
   a `never` must name another component. Then it is kept only when `connor check` (all
   stages) gives no finding that it did not give without the line.
4. **Repair.** `connor check` runs again. An error in a spec line the run wrote, or a
   coverage gap (C0034) of a component it filled, goes back to the model with the
   finding. The model may add the same kinds of line (same screening and check) and
   remove lines the run wrote; a removal is kept only when the check then has fewer
   findings and no new one. Rounds stop when nothing is left to repair, a round repairs
   nothing, or after `--max-rounds` (default 3; 0 = no repair).

Strict, no silencing: the run never writes `allow`, `unverified` or `holds` to pass the
check, never turns a rule off (`acyclic off`, `require`), never writes a baseline
(`connor-coverage.json`, `connor-api.json`), never changes `status`, `factsHash` or
`facts`, and never removes or loosens a line that was there before the run. A finding
where the code breaks a rule (C0015, C0010, C0024, C0014, …) is never repaired: the end
report lists it with its `connor check --explain <code>` hint. The output names each rule
`kept` or `dropped` (with the reason) and ends with the findings in three groups: the
code breaks a rule, spec findings the repair rounds could not fix, and warnings.

`--dry-run` prints the diff and writes nothing (the check reads the changed specs from
memory). Everything stays `draft` and nothing is committed. CLI only; the web UI has no
"Auto init" action yet.

## Render the specs

    connor spec mermaid

prints Markdown with one Mermaid component diagram and one sequence diagram per flow. Each
claim that is not proven shows its verdict: `(open)`, `(violated)`, `(excepted)` or
`(unchecked)` (see [check.md](check.md#claims-and-verdicts)). Findings are also marked:

- A `violated` arrow in the components diagram (C0003, C0010) is red; an `open` `uses`
  arrow (C0005) is dashed.
- A component with a `violated` claim (for example C0010, C0012, C0016) has a red border
  (`classDef finding`); one with an `open` claim and no `violated` one (C0005, C0011) has a
  dashed border (`classDef open`).
- In a flow, an `open` step (C0011) ends in a cross (`-x`); a `violated` step (C0012,
  C0018) sits in a red box.

Arrow budget: above 20 arrows (`--max-arrows N`; `0` draws every arrow), the components
diagram collapses child folders into their parent component, deepest first, until the
arrows fit. A collapsed parent reads `apps/backend (+26 inside)`, merged arrows read `×N`,
and a `%%` comment counts the folders and arrows not drawn. An arrow with a finding, and a
component with a `violated` claim, never collapse. The root (`.`) is never a parent.

A machine transition reads `event [guard] / updates`, as written in the spec.

The command runs the same check as `connor check` for the verdicts; `--plain` skips the
check and draws the specs only. Without repo trust or a usable index it draws the specs
without verdicts and warns on stderr:

````text
## Flow `greet` (crates/app)

```mermaid
sequenceDiagram
  participant p0 as crates/app
  participant p1 as crates/core
  p0->>p1: main → hello
  Note over p1: emits greeted
```
````

## Old format

Older repos kept `declaredDeps` and `allow` in `.connor.jsonc`. When a component has a
`.connor.md`, Connor ignores those keys and reports C0009. `connor spec migrate` writes a
`.connor.md` for each component that has none and moves the keys out of `.connor.jsonc`.
It also moves each prose `spec` statement into the block (of a new or an existing
`.connor.md`, in order, other lines kept) as
`unverified "<statement>" reason "migrated, no evidence yet"`, and removes `spec` from
`.connor.jsonc` (C0031 until then).
