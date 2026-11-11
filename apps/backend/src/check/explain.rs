//! Long explanations for `connor check --explain <CODE>`, one page per code.

use std::sync::LazyLock;

use super::diagnostic::Code;

impl Code {
    /// The explanation page for this code: what it means, why it matters, a failing
    /// example, how to fix it, and if an `allow` entry can suppress it.
    pub fn explain(self) -> &'static str {
        match self {
            Self::C0001 => C0001,
            Self::C0014 => C0014,
            Self::C0002 => C0002,
            Self::C0003 => C0003,
            Self::C0004 => C0004,
            Self::C0005 => C0005,
            Self::C0006 => C0006_PAGE.as_str(),
            Self::C0007 => C0007,
            Self::C0008 => C0008,
            Self::C0009 => C0009,
            Self::C0010 => C0010,
            Self::C0011 => C0011,
            Self::C0012 => C0012,
            Self::C0013 => C0013,
            Self::C0015 => C0015,
            Self::C0016 => C0016,
            Self::C0017 => C0017,
            Self::C0018 => C0018,
            Self::C0019 => C0019,
            Self::C0020 => C0020,
            Self::C0021 => C0021,
            Self::C0022 => C0022,
            Self::C0023 => C0023,
            Self::C0024 => C0024,
            Self::C0025 => C0025,
            Self::C0026 => C0026,
            Self::C0027 => C0027,
            Self::C0028 => C0028,
            Self::C0033 => super::coverage::explain::C0033,
            Self::C0034 => super::coverage::explain::C0034,
            Self::C0035 => super::forbid::C0035,
            Self::C0036 => super::callgraph::C0036_PAGE,
            Self::C0037 => super::consistency::C0037,
            Self::C0038 => super::evidence::C0038,
            Self::C0039 => super::consistency::C0039,
            code => super::evidence::explain::page(code),
        }
    }
}

const C0021: &str = r#"C0021: a component uses a third-party package that its spec does not permit.

`never crate:<name>` and `never npm:<name>` forbid a package; `never crate:std::process`
forbids one module of it. Connor reads the component's own `Cargo.toml` and
`package.json` (not dev or test sections, not workspace packages) and the non-test
references from its code to symbols outside the workspace.

Once a component lists one package in `uses` (`uses crate:serde`), its list of that kind
is closed: every crate (or npm package) it depends on must be listed. With its own
manifest, the manifest is compared; without one, the packages its code references are.
`std`, `core`, `alloc`, `proc_macro`, `test`, `typescript` and `@types/*` need no entry.

Why it matters: a package choice is a design decision. A forbidden or unlisted package
that an agent adds without review shows up here.

Example:

    a/.connor.md:
      ```connor
      component a
      uses crate:serde
      never crate:reqwest
      ```

    a/Cargo.toml:
      [dependencies]
      serde = "1"
      reqwest = "0.12"

    error[C0021]: `a` uses `crate:reqwest`, which its spec forbids (a/Cargo.toml)
      --> a/.connor.md:4

Fix: remove the dependency, or change the spec: add the package to `uses`, or remove the
`never` entry when the boundary is wrong.

Suppress: you can suppress this finding. The target is the package as written:

    allow C0021 crate:reqwest reason "removed with the v2 client"

Stage: 3 of 4 (dependencies). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;

const C0022: &str = r#"C0022: a declared third-party package is not used.

`uses crate:<name>` or `uses npm:<name>` declares a package. Connor reports it when the
component's own manifest does not list it and its non-test code does not reference it.

Why it matters: a stale entry keeps a closed `uses` list from saying what the component
really depends on.

Example:

    a/.connor.md:
      ```connor
      component a
      uses crate:serde, crate:regex
      ```

    error[C0022]: `a` declares `crate:regex` but does not use it
      --> a/.connor.md:3

Fix: remove the entry from `uses`, or add the dependency the spec plans.

Suppress: you can suppress this finding. The target is the package as written:

    allow C0022 crate:regex reason "used from the next change"

Stage: 3 of 4 (dependencies). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;

const C0023: &str = r#"C0023: a component has an effect that its spec forbids.

The root `.connor.md` names effect sets: `effect net = crate:reqwest, crate:std::net`.
A component forbids one with `never effect net`, or permits only some with
`effects fs` (`effects none` permits none). Connor reports an effect when the
component's non-test code references a member of the set, or its own manifest lists a
member that is a whole package. Only the component's own code counts: a call into
another component that has the effect does not, unless the rule is transitive.

`never transitive effect net` and `effects transitive none` (or `effects transitive
fs`) also forbid an effect that the component's code reaches through a chain of non-test
calls into other components. The message then names the shortest chain, one `file:line`
per call and the effect's own reference last:

    error[C0023]: `a` has effect `net` through `crate:std::net` by a chain of calls, but its spec forbids it: a/src/lib.rs:2 calls `outer` -> b/src/lib.rs:2 calls `connect` -> b/src/lib.rs:5 uses `std::net`

A call through a trait or a function pointer reaches the trait method, not an
implementation, so a chain through one is not seen.

Why it matters: "pure, no I/O, no network" was prose. Now it is checked.

Example:

    .connor.md:
      ```connor
      component .
      effect net = crate:reqwest, crate:std::net
      ```

    a/.connor.md:
      ```connor
      component a
      effects none
      ```

    a/src/lib.rs:
      pub fn fetch() { let _ = std::net::TcpStream::connect("x:1"); }

    error[C0023]: `a` has effect `net` through `crate:std::net`, but its `effects` list does not name it (a/src/lib.rs:1)
      --> a/.connor.md:3

Fix: move the effect into a component that permits it, or change `effects`.

Suppress: you can suppress this finding. The target is `effect:<name>`:

    allow C0023 effect:net reason "health check, moved out in the next change"

Stage: 3 of 4 (dependencies). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;

const C0014: &str = r#"C0014: a component owns too much code directly (warning).

Connor counts the source files of a component that are not in a child component,
without tests. More than 40 files or 10,000 lines gives this warning.

Connor also gives this warning for each one of these source files that has more than
1,500 lines. Source files have the extensions rs, ts, tsx, mts, cts, js, jsx, mjs, cjs,
py and go (not CSS). Test files (`.test.`, `.spec.`, `_test.`) do not count. In a Rust
file, only the lines before the first `#[cfg(test)]` line count.

Why it matters: a component is the unit that the chart, the rules and scoped agents
work with. One that holds this much code tells them little about its structure. One
very large file is hard to read and to change in parallel.

Example:

    warning[C0014]: component `web` owns 90 source files and 13453 lines
      --> web/.connor.jsonc

    warning[C0014]: file `web/src/App.tsx` has 2703 lines (limit: 1500 lines)
      --> web/src/App.tsx

Fix: move the code into sub-folders. Each folder with source files needs its own
`.connor.jsonc`; `connor init` drafts them. Split a large file into smaller modules.

Suppress: you can suppress this finding. Add the `allow` to the `.connor.md` of the
component. The target is the component folder, or the repo-relative path of one file:

    allow C0014 web reason "generated client"
    allow C0014 web/src/schema.ts reason "generated types"

Stage: 1 of 4 (metadata). This warning does not fail the check or stop later stages.
"#;

const C0015: &str = r#"C0015: components depend on each other in a cycle.

Connor builds a graph of the real dependencies between components (the same edges as
C0004) and finds its strongly connected components. A group of two or more components
that can all reach each other is one cycle and one finding. The finding lists each edge
of the cycle with its evidence.

A parent that uses code in its own child folders is not an edge, so a component and
its children do not form a cycle by containment alone.

Why it matters: components in a cycle cannot be understood, tested, or changed one at a
time. In effect they are one component with no declared boundary, and the layered view
on the chart has no true order for them.

Example:

    error[C0015]: dependency cycle `cycle-1f0c9a2e` between 2 components: `a` -> `b` (calls `run()`, a/src/lib.rs:2); `b` -> `a` (uses type `A`, b/src/lib.rs:7)
      --> a/src/lib.rs:2
       = help: remove one of these dependencies, or add `allow C0015 cycle-1f0c9a2e reason "<why>"` to `a/.connor.md`

Fix: remove one of the dependencies. Common ways are to move the shared code to a
third component that both use, or to pass a value or a callback instead of calling back.

The id comes from the list of members. A new member gives a new id, so the old `allow`
becomes unused (C0007) and the larger cycle is reported again.

Opt out: the check is on by default. A repo can turn it off for all components with
one line in the root `.connor.md`:

    component .
    acyclic off

Suppress: you can suppress this finding. Add the `allow` to the `.connor.md` of the first
member of the cycle, in sorted order. The target is the cycle id:

    allow C0015 cycle-1f0c9a2e reason "api and routes split tracked in an issue"

Stage: 3 of 4 (dependencies). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;

const C0016: &str = r#"C0016: a `machine` block does not match its code.

A `machine` block names an enum (`enum <folder>.<Symbol>`) and a table of
`(From, Event, To)` entries (`table <folder>.<Symbol>`). Every state must be a variant of
the enum (snake_case) and every variant a state; every transition must be a table entry and
every entry a transition. A symbol that is unknown gives this code too.

A guarded transition (`a -> b on fail [retries < 3] / retries += 1`) is compared by its
`(From, Event, To)` shape only: the code table cannot carry guards or updates, so two
transitions that differ only in their guards are one table entry.

Example:

    machine run
      enum a.Phase
      table a.TABLE
      initial idle
      terminal done
      idle -> done on finish

    error[C0016]: machine `run`: code table entry `idle -> done on other` is not in the spec

Fix: change the `machine` block or the code so they say the same.

Suppress: only for an intentional, temporary difference.

    allow C0016 run reason "state lands in the next change"

Stage: 4 of 4 (flows). By default, `connor check` stops after the first stage with
findings; `connor check --all` runs every stage.
"#;

const C0017: &str = r#"C0017: the search of a `machine` found a problem.

`connor check` searches every `machine` exhaustively from its `initial` state. It finds:

  * a dead end: a state with no path to a `terminal` state, including a cycle without an exit;
  * a state that the search cannot reach from `initial`;
  * a `terminal` state that has a transition out;
  * a broken `invariant`, with a shortest counterexample path.

This search does not read `var`s: it takes every guard as possibly true. To check the
guards, compose the machine (`compose run`); the composed search is exact.

A `machine` block with `compose <m1>, <m2>` runs the named machines side by side (a machine
of another component is `<folder>.<name>`). An event that more than one of them knows
happens in all of them at once, so it can happen only when each of them can take it.
stateright searches the composed states breadth first and finds, each with a shortest trace:

  * a deadlock (two or more machines, or one with guards): no event can happen and not
    every machine is terminal;
  * a variable out of its range: an update that takes a `var` past its `<min>..<max>`;
  * a broken `always <expr>`: a reachable state where the expression is false;
  * a broken `eventually <expr>`: a run that stops (no event can happen) and never passed a
    state where the expression is true. A run that loops forever is not a break.

A machine may declare bounded variables (`var retries 0..3 = 0`) and give transitions a
guard and updates (`running -> retrying on fail [retries < 3] / retries += 1`). The values
are part of the composed state; a guard reads the values before the step.

An expression is atoms `<machine>.<state>` or `<machine>.<var> <op> <n>` (op `==`, `!=`,
`<`, `<=`, `>`, `>=`), each with an optional `not`, joined by `and` (binds first) and `or`. The search stops at `bound <n>` states (default 100000, at most
1000000); when it stops before it saw every state, the finding says "bounded at <n> states".

Example:

    machine run
      enum a.Phase
      table a.TABLE
      initial idle
      terminal done
      idle -> stuck on wait
      idle -> done on finish

    error[C0017]: machine `run`: dead end: state `stuck` cannot reach a terminal state

    machine session
      compose run, apps/cli.cli_run
      always not run.done or cli_run.idle

    error[C0017]: machine `session`: `always not run.done or cli_run.idle` is broken: (run.idle, cli_run.idle) -start-> (run.busy, cli_run.busy) -finish-> (run.done, cli_run.busy)

Fix: add the missing transition, remove the state, or correct the invariant or property.

Suppress: only for an intentional, temporary state.

    allow C0017 run reason "exit added in the next change"

Stage: 4 of 4 (flows). By default, `connor check` stops after the first stage with
findings; `connor check --all` runs every stage.
"#;

const C0001: &str = r#"C0001: a folder has a package manifest or source files but no `.connor.jsonc` file.

A folder with a `Cargo.toml` or a `package.json` is a package, and a folder with source
files holds code. Connor expects each of them to be a component, and a component is a
folder with a `.connor.jsonc` file. A package's own `src` folder belongs to the package.
Folders named `tests`, `test`, `__tests__`, `fixture`, `fixtures`, `testdata`, `examples`
or `benches` are exempt, with everything in them.

Why it matters: without a `.connor.jsonc` file, the folder has no title, no scope, and no
declared intent. Connor counts its code as part of the nearest parent component, so
the dependency rules do not see the package as a unit.

Example:

    web/package.json      exists
    web/.connor.jsonc     missing

    error[C0001]: folder `web` has `package.json` but no `.connor.jsonc` file
      --> web/package.json

Fix: add `web/.connor.jsonc` with a `title`, and a `web/.connor.md` whose ```connor
block has `component web` and `purpose "The browser app."`:

    { "title": "Web" }

`connor check --fix` can fix this: it creates a draft `.connor.jsonc` and `.connor.md`
for the folder, as `connor init` does. Replace the placeholder `purpose` when it
reports one, and review the draft `uses`.

Suppress: you can suppress this finding. Add the `allow` to the `.connor.md` of the
nearest parent component (the root component when there is no other). The target is
the folder without `.connor.jsonc`:

    allow C0001 web reason "generated package, not a component"

Stage: 1 of 4 (metadata). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;

const C0002: &str = r#"C0002: a `.connor.jsonc` file is invalid or misses a required field.

A `.connor.jsonc` file must be a JSONC object (JSON with comments). It must have a
non-empty `title`, and a summary line: `purpose` in the ```connor block of `.connor.md`
(the source), else a non-empty `oneLiner`. Each entry in `hooks` and `checks`,
and each MCP server in `mcp`, must have a non-empty `command`.

Why it matters: Connor reads the title, the one-liner, and the hooks from this file.
When the file does not parse, Connor cannot use the component's metadata.

Examples:

    a/.connor.jsonc:  { "title": "A" }

    error[C0002]: missing required field `oneLiner`
      --> a/.connor.jsonc

    a/.connor.jsonc:  { "title": "A"

    error[C0002]: invalid JSONC: ...
      --> a/.connor.jsonc:1

Fix: make the file a valid JSONC object, set `title`, and write the summary as
`purpose "Does one thing."` in `.connor.md` (or as `"oneLiner"` when there is no spec):

    { "title": "A" }

For an empty hook or check, set `command` to a program and its arguments, for example
["scripts/hooks/check.sh"]. For an MCP server, set `command` to the argv that starts
the stdio server, for example:

    "mcp": { "docs": { "command": ["npx", "-y", "some-mcp-server"] } }

Suppress: you cannot suppress C0002. A broken `.connor.jsonc` file must always be fixed.
An `allow` for C0002 gives C0006.

Stage: 1 of 4 (metadata). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;

const C0003: &str = r#"C0003: a declared dependency is not a valid target.

Each entry in `uses` (in `.connor.md`) or `declaredDeps` (in `.connor.jsonc`) must name
another component folder. An entry is not valid when:

  - the folder has no `.connor.jsonc` file, so it is not a component;
  - the folder is inside the declaring component (the parent scope already
    includes it);
  - the entry is the component itself (`declaredDeps` only; in `.connor.md` this
    is C0008).

Why it matters: an invalid entry declares nothing real. It hides typos and makes the
spec say something that the check cannot verify.

Example:

    a/.connor.md:
      ```connor
      component a
      uses nope
      ```

    error[C0003]: `uses` entry `nope` is not a component (no `.connor.jsonc` file)
      --> a/.connor.md:3

Fix: remove the entry, correct the folder name, or add a `.connor.jsonc` file to the
target folder to make it a component.

Suppress: you can suppress this finding. Add the `allow` to the declaring component's
`.connor.md`. The target is the entry as written:

    allow C0003 nope reason "component lands in the next change"

Stage: 2 of 4 (intent). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;

const C0004: &str = r#"C0004: a real dependency is not declared.

Connor finds the real dependencies between components from the code (references in
the SCIP index to functions, types, constants, statics, and enum variants) and from
`cargo metadata` (path dependencies between workspace packages). Each real dependency from one component to another must be in
the first component's `uses` list (or `declaredDeps` when there is no
`.connor.md`).

Every component with a spec needs this, also one without a `uses` line. Three kinds of
dependency need no entry:
- code inside the component's own child folders: the parent scope includes its children;
- a dependency on a component whose spec says `shared` (e.g. `error`, `config`): any
  component may use it;
- a dependency only test code has (tests, dev-dependencies). It still makes an entry
  used (no C0005).

Why it matters: the spec is the contract for which components may depend on which.
An undeclared dependency is a coupling that nobody agreed to. Scoped agents and
reviewers trust the spec, so it must match the code.

Example:

    a/.connor.md:
      ```connor
      component a
      ```

    a/src/lib.rs:
      pub fn run() -> u8 {
          b::hello()
      }

    error[C0004]: undeclared dependency: `a` uses `b` (calls `hello()`)
      --> a/src/lib.rs:2
       = help: add `b` to `uses` in `a/.connor.md`

Fix: when the dependency is intended, declare it:

    component a
    uses b

When it is not intended, remove the call, type use, constant use, or Cargo dependency.

`connor check --fix --fix-uses` can fix this: it adds the folder to `uses` in
`.connor.md` and prints the diff. This changes intent, so plain `--fix` does not do it.
It never adds a folder that the spec lists under `never` (that is C0010).

Suppress: you can suppress this finding. Add the `allow` to the depending component's
`.connor.md`. The target is the folder it depends on. Use this only for an
intentional, temporary exception:

    allow C0004 b reason "migration until v2"

Stage: 3 of 4 (dependencies). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;

const C0005: &str = r#"C0005: a declared dependency is not used.

A valid `uses` entry (or `declaredDeps` entry) names a component, but Connor finds no
real dependency from this component to it: no call, no reference to a type, constant,
static, or enum variant, and no Cargo dependency.

Why it matters: a stale entry makes the spec wider than the code. It permits a
coupling that does not exist, so a later real dependency on that component is not
reported.

Example:

    a/.connor.md:
      ```connor
      component a
      uses b
      ```

    (no code in `a` refers to `b`)

    error[C0005]: declared dependency `b` is not used by `a`
      --> a/.connor.md:3
       = help: remove `b` from `uses`

Fix: remove the entry from `uses`. Add it again when the code uses the component.

`connor check --fix` can fix this: it removes the entry from `uses` in `.connor.md`
(and the whole line when it was the last entry).

Suppress: you can suppress this finding. Add the `allow` to the declaring component's
`.connor.md`. The target is the declared folder:

    allow C0005 b reason "first call lands in the next change"

Stage: 3 of 4 (dependencies). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;

/// The C0006 page: [`C0006`] with the known and the suppressible codes filled in from
/// [`Code::ALL`] and [`Code::allowable`], so the lists cannot drift from the code.
static C0006_PAGE: LazyLock<String> = LazyLock::new(|| {
    let codes: Vec<String> = Code::ALL.iter().map(ToString::to_string).collect();
    let allowable: Vec<String> = Code::ALL
        .iter()
        .filter(|code| code.allowable())
        .map(ToString::to_string)
        .collect();
    let allowable = match allowable.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{}, and {last}", rest.join(", ")),
        None => "none".to_string(),
    };
    let first = codes.first().map_or("", String::as_str);
    let last = codes.last().map_or("", String::as_str);
    C0006
        .replace("{known}", &format!("{first} to {last}"))
        .replace("{allowable}", &allowable)
});

const C0006: &str = r#"C0006: an `allow` entry is invalid.

An `allow` entry is not valid when:

  - its code is not a known code ({known});
  - its code cannot be suppressed; only these codes can be suppressed:
    {allowable};
  - it has no `target` or no `reason` (in `.connor.jsonc`; the `.connor.md` parser
    rejects these as C0008);
  - its `until` is not a date `YYYY-MM-DD` (in `.connor.jsonc`; in `.connor.md` it is
    C0008);
  - it has no `until` and the root `.connor.md` says `require allow until`.

Why it matters: an invalid `allow` suppresses nothing. Connor does not ignore it,
because then a typo would hide that the exception has no effect.

Example:

    a/.connor.md:
      ```connor
      component a
      allow C0002 b reason "broken file is fine"
      ```

    error[C0006]: `allow` for `C0002` `b` cannot suppress `C0002`; fix the finding instead
      --> a/.connor.md:3

Fix: correct the code, add the missing `target` or `reason`, or delete the entry and
fix the finding it tried to hide. The valid form is (`until` and `issue` are optional,
in any order):

    allow C0004 <folder> reason "<why>" until 2027-01-31 issue #123

Suppress: you cannot suppress C0006. A broken `allow` must always be fixed. An `allow`
for C0006 gives another C0006.

Stage: 2 of 4 (intent). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;

const C0007: &str = r#"C0007: an `allow` entry matches no finding.

A valid `allow` entry suppresses findings with the same code, the same component, and
the same target. When no finding matches, the entry is unused.

Why it matters: an `allow` is a temporary exception. When the cause is fixed, the
`allow` must go too. An unused `allow` would silently suppress the same problem when
it comes back.

Example:

    a/.connor.md:
      ```connor
      component a
      allow C0004 b reason "migration"
      ```

    (`a` no longer uses `b`)

    error[C0007]: `allow` for `C0004` `b` matches no finding
      --> a/.connor.md:3
       = help: delete this `allow`

Fix: delete the `allow` entry. When it should match a finding, make sure the code,
the target folder, and the component that holds the entry are correct.

`connor check --fix` can fix this: it removes the `allow` line from `.connor.md`.

Suppress: you cannot suppress C0007. An `allow` for C0007 gives C0006.

Stage: 2 of 4 (intent), or the stage of the code that the `allow` names when that
stage is later. For example, an `allow` for C0004 is unused only when stage 3
(dependencies) has run. By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;

const C0008: &str = r#"C0008: a `.connor.md` file is invalid or has no `.connor.jsonc` beside it.

A `.connor.md` file is Markdown: free prose for humans and agents, plus exactly one
fenced block with the info string `connor`. The block holds the component's intent:
`component`, `purpose`, `uses`, `never`, `allow`, and `flow`. Connor reads only the
block. Line numbers in findings are lines of the whole `.connor.md` file. Connor
reports C0008 when:

  - the file has no ```connor block (the fence must start at column 1), more than one,
    or a block without a closing fence;
  - a line in the block does not follow the grammar (unknown keyword, bad folder list, bad
    `allow` or flow step);
  - `component <folder>` is missing or does not match the file's folder;
  - a `uses` or `never` entry is the component itself;
  - a folder is in both `uses` and `never`;
  - a flow name is defined twice;
  - the folder has a `.connor.md` but no `.connor.jsonc` file.

Why it matters: when the spec does not parse, Connor cannot check the component's
intent. It ignores the whole file.

Examples:

    a/.connor.md:
      ```connor
      component a
      uses b,
      ```

    error[C0008]: expected a comma-separated list of folders
      --> a/.connor.md:3

    orphan/.connor.md   exists
    orphan/.connor.jsonc  missing

    error[C0008]: folder `orphan` has `.connor.md` but no `.connor.jsonc`
      --> orphan/.connor.md

Fix: correct the line that the finding names. A valid `.connor.md` looks like this:

    # CLI

    The `connor` binary: check and chat.

    ```connor
    component apps/cli
    purpose "connor check and connor chat"
    uses apps/backend
    never apps/frontend
    allow C0004 apps/backend/src/llm reason "migration until v2"
    flow check
      apps/cli.execute -> apps/backend/src/check.run
    ```

For an orphan spec, add a `.connor.jsonc` file with a `title`.

Suppress: you cannot suppress C0008. A broken spec must always be fixed. An `allow`
for C0008 gives C0006.

Stage: 1 of 4 (metadata). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;

const C0009: &str = r#"C0009: dependencies or allows are declared in both `.connor.jsonc` and `.connor.md`.

When a component has a `.connor.md`, the spec is the only source of its intent.
Connor reads `uses` and `allow` from the spec and does not read `declaredDeps` or
`allow` from `.connor.jsonc`.

Why it matters: entries left in `.connor.jsonc` look active, but Connor ignores them. Two
lists that can disagree confuse readers and agents.

Example:

    a/.connor.jsonc:
      { "title": "A", "oneLiner": "a", "declaredDeps": ["b"] }

    a/.connor.md:
      ```connor
      component a
      uses b
      ```

    error[C0009]: dependencies are declared in both `.connor.jsonc` and `.connor.md`
      --> a/.connor.jsonc

Fix: keep `uses` and `allow` in `.connor.md`. Remove `declaredDeps` and `allow`
from `.connor.jsonc`. For a component without a spec, `connor spec migrate` writes the
spec and removes the keys from `.connor.jsonc` for you.

Suppress: you cannot suppress C0009. An `allow` for C0009 gives C0006.

Stage: 1 of 4 (metadata). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;

const C0010: &str = r#"C0010: a real dependency goes to a folder the spec forbids.

A `never <folder>` line in `.connor.md` forbids dependencies on that folder and on
every folder inside it. Connor reports each real dependency (call, type reference,
or Cargo dependency) from the component to a forbidden folder, and also a chain of
real dependencies through other components that ends in the folder. The finding for a
chain prints the shortest one, with file and line for each hop. `never direct <folder>`
forbids only a direct dependency and ignores chains.

Why it matters: `never` marks a boundary that must hold, for example "the CLI never
uses the frontend". A C0010 means the code crosses that boundary.

Example:

    a/.connor.md:
      ```connor
      component a
      never b
      ```

    a/src/lib.rs:
      pub fn run() -> u8 {
          b::hello()
      }

    error[C0010]: forbidden dependency: `a` uses `b` (calls `hello()`); the spec says `never b`
      --> a/src/lib.rs:2

A chain:

    error[C0010]: forbidden dependency: `a` reaches `c` through other components (`a` → `b` → `c`); the spec says `never c`: `a` -> `b` (calls `f()`, a/lib.rs:2); `b` -> `c` (calls `g()`, b/lib.rs:3)
      --> a/lib.rs:2

Fix: remove the dependency from the code, or a link in the chain. When the boundary is
wrong, change or remove the `never` line and add the folder to `uses`. To keep the rule
for direct dependencies only, write `never direct c`.

Suppress: you can suppress this finding. Add the `allow` to the depending component's
`.connor.md`. The target is the folder it depends on:

    allow C0010 b reason "legacy call, removal tracked in an issue"

Stage: 3 of 4 (dependencies). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;

const C0011: &str = r#"C0011: a flow step has no code behind it (open circuit).

A `flow` in `.connor.md` lists steps `<from> -> <to>`. Each endpoint is a component
folder, or `<folder>.<symbol>` for a symbol in that folder. A `->` step is closed when
non-test code in `from` calls `to`; a `=>` step when non-test code uses the type or
value `to`. A step between two folders needs such a reference too; a `Cargo.toml`
dependency alone does not close it. An `emits` symbol needs a reference from a function
of the flow. A call through a trait is a reference to the trait method, not to an
implementation: name the trait method, `Trait::method`, in the step. A step with an end
that the component declares `generated` (made by a build script or a macro) is not
C0011: the index cannot see that call, so the step is `unchecked`.

Why it matters: a flow is a schematic of how the components work together. A step
with no code behind it is a wire that is not connected. The diagram says something
that the code does not do.

Example:

    a/.connor.md:
      ```connor
      component a
      uses b
      flow f
        a.run -> b.hello
      ```

    (`run` in `a` does not call `hello` in `b`)

    error[C0011]: flow `f` step `a.run -> b.hello` has no code behind it
      --> a/.connor.md:5

Fix: implement the call, or change or remove the step so the flow matches the code.

Suppress: you can suppress this finding, for example while a flow is planned but not
built yet. Add the `allow` to the `.connor.md` that holds the flow. The target is
the flow name:

    allow C0011 f reason "planned flow, built in the next change"

Stage: 4 of 4 (flows). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;

const C0012: &str = r"C0012: a flow step, `emits` or `entry` does not name exactly one symbol.

Each flow endpoint must name a component folder (a folder with `.connor.jsonc`), and an
optional symbol defined in that folder. A method must be written with its type,
`Type::method`. Connor matches the symbol in the SCIP index, and only code outside tests
counts. A name that matches several symbols is ambiguous; a name that matches none, or
only test code, is unknown. `emits` and `entry` must name a `<folder>.<symbol>`. A step
may not name a folder that the flow's own component lists under `never` (or a folder
inside one): such a flow describes a path the component forbids, and it does not cover
an entry point (C0033). A name that the index does not have resolves to a `generated`
name of its component's spec (not for `entry`: an entry point needs an indexed function).
A `generated` name that the index has is also C0012: the line is stale, and the index
wins.

Why it matters: a step with an unknown or ambiguous endpoint cannot be checked. It is
usually a typo or a rename that the spec did not follow, and a bare name can pass by
matching the wrong function.

Example:

    a/.connor.md:
      ```connor
      component a
      flow f
        a.run -> b.missing
      ```

    error[C0012]: flow `f` step `a.run -> b.missing`: unknown symbol `missing` in `b`
      --> a/.connor.md:4

Fix: use a component folder and one symbol defined in it, qualified when it is a
method. After a rename, update the step to the new name.

Suppress: you cannot suppress C0012. A step that names nothing must be fixed. An
`allow` for C0012 gives C0006.

Stage: 4 of 4 (flows). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
";

const C0018: &str = r"C0018: a flow is not a connected path, or an arrow does not fit its symbols.

A flow is one connected path through the code. Each step must start where the previous
step ended; write `branch` to leave a point the flow already reached. `->` means a call,
so both ends must be functions (or component folders). `=>` means the use of a type or
value, so its target must not be a function. A flow with no steps is also reported.

Why it matters: unconnected steps and a type mention read as a call make a diagram
look true when the code does not do that sequence.

Example:

    a/.connor.md:
      ```connor
      component a
      uses b
      flow f
        a.run -> b.hello
        a.stop -> b.Config
      ```

    error[C0018]: flow `f` step `a.stop -> b.Config` does not continue from `b.hello`; start the line with `branch` to leave an earlier point
      --> a/.connor.md:5
    error[C0018]: flow `f` step `a.stop -> b.Config`: `b.Config` is not a function; `->` is a call, use `=>` for a type or value
      --> a/.connor.md:5

Fix: make each step continue from the last one, use `branch` to go back to an earlier
point, and pick the arrow that matches what the code does.

Suppress: you cannot suppress C0018. A flow with a wrong shape must be fixed. An
`allow` for C0018 gives C0006.

Stage: 4 of 4 (flows). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
";

const C0013: &str = r#"C0013: a breaking change to the public API of a stable component.

`connor-api.json` at the repo root is the approved baseline: the public Rust items and exported TypeScript items of
each component (path, kind, name, signature), written by `connor api snapshot`. Each
check compares the current public items, from the SCIP index, against it. An item is
public when its declaration starts with `pub ` (`pub(crate)`, `pub(super)` and private
items are not) and code outside the crate can reach it: each module on its path is a
`pub mod`, or a `pub use` in a reachable module re-exports it. A `pub fn` in a private
`mod` is not public. Enum variants and trait items follow their enum or trait.
A TypeScript item is public when an entry file of its component exports it: the `index.*`
file of the component's folder, or every source file (not tests) when there is none.
Its signature is the declaration text without the body.

Each component's change has a semver class: an item removed or with a changed signature
is major (breaking), only added items is minor. C0013 is one finding per component with
a major change, when the component is stable: its `.connor.md` says `stability stable`
or says nothing. A minor change, or any change in a component with `stability unstable`,
is C0020, a warning. The finding names the other components that use a removed or
changed item today. A repo without `connor-api.json` has no C0013 findings.

Why it matters: the public API is the contract that other components use. A breaking
change to it must be a decision that someone reviews, like a snapshot test, not a side
effect.

Example:

    src/a/mod.rs:  pub fn run(n: u8) -> u8   becomes   pub fn run(n: u16) -> u8

    error[C0013]: breaking change (major) to the public API of `src/a` since the approved baseline: 0 added, 0 removed, 1 changed; used by `src/b`
      --> connor-api.json

    $ connor api diff
    src/a: major: 0 added, 0 removed, 1 changed
      ~ x::a Function run
          - pub fn run(n: u8) -> u8
          + pub fn run(n: u16) -> u8
          used by: src/b
    1 component(s) changed; approve with `connor api snapshot`

Fix: review the change with `connor api diff`. When the change is intended, approve it
with `connor api snapshot` and commit `connor-api.json` with the change. Otherwise
restore the old API. `connor check --fix` does not fix this: approving an API change is a
human decision.

Suppress: you can suppress this finding while a change is in progress. Add the `allow` to
the component's own `.connor.md`. The target is the component folder:

    allow C0013 src/a reason "API rework in progress, snapshot when done"

Stage: 3 of 4 (dependencies). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;

const C0020: &str = r#"C0020: the public API changed since the approved baseline, without a C0013 (warning).

The change is minor (items were only added), or the component's `.connor.md` says
`stability unstable`, so even a removed or changed item is not an error. See C0013 for
the baseline and the semver classes.

Why it matters: the baseline must still follow the code, or the next breaking change is
hidden among old changes.

Example:

    src/a/mod.rs:  adds  pub fn extra()

    warning[C0020]: public API of `src/a` changed since the approved baseline (minor): 1 added, 0 removed, 0 changed
      --> connor-api.json

Fix: run `connor api snapshot` and commit `connor-api.json` with the change.

Suppress: you can suppress this finding. Add the `allow` to the component's own
`.connor.md`. The target is the component folder:

    allow C0020 src/a reason "generated API, snapshot on release"

Stage: 3 of 4 (dependencies). This warning does not fail the check or stop later stages.
"#;

const C0019: &str = r#"C0019: a component uses a symbol that its owner does not expose.

`uses` says which components a component may depend on; `expose` in the `.connor.md` of
the used component says through what. `expose run, Config, Store::open` lists the only
symbols other components may use. A type also exposes its methods, fields and variants,
and a module name exposes the items in it. A component without `expose` limits nothing.

Connor checks the same references as the dependency rules (calls, types, constants,
statics, enum variants), from the SCIP index. A reference from a component's own
sub-components does not count; they are inside it. A use of a test-only symbol (a
helper under `#[cfg(test)]`) does not count either: it is not API. The check reports
one finding per using component, owner and symbol, at the first reference. An `expose`
name that names no symbol of the component outside tests is also C0019, unless the
component declares it `generated` (made by a build script or a macro): then the line is
`unchecked`.

Why it matters: without a public surface, agents and people reach into the internals of
a component, and every internal change then breaks other components.

Example:

    b/.connor.md:
      ```connor
      component b
      expose hello
      ```

    error[C0019]: `a` uses `other` of `b` (calls `other()`), which `b` does not expose
      --> a/src/lib.rs:2

Fix: use an exposed symbol, or add the symbol (or its type) to `expose` when it is part
of the component's public surface. `connor api expose` prints, per component, the item
names other components use today: a first `expose` list.

Suppress: you can suppress this finding. Add the `allow` to the using component's
`.connor.md`. The target is the folder it reaches into:

    allow C0019 b reason "moves behind `hello` in the next change"

An `expose` name that names nothing cannot be suppressed this way; fix or remove it.

Stage: 3 of 4 (dependencies). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;

const C0024: &str = r#"C0024: a dependency breaks the root layers or a tag rule.

The root `.connor.md` can state the architecture once: `layers app > service > domain >
infra` orders the layers from top to bottom, and `tag ui never tag infra` forbids a
dependency from a component tagged `ui` to one tagged `infra`. A component joins a layer
with `layer service` and gets tags with `tag ui, web`. Child components inherit the
layer and the tags of the nearest component above them that has them, so a new
component gets the rules when it gets a layer or a tag.

A component may depend on its own layer and on the layers below it. A real dependency
(the same references as C0004) from a lower layer to a higher one is C0024, and so is a
dependency that a tag rule forbids. The finding names both ends with their layer or
tags and points to the reference (the proof). A `layer` that names no layer of the root
`layers` is also C0024, at the `layer` line.

Why it matters: without layers, each component needs its own `never` lines. Layers and
tags state the intent once and keep it for new components.

Example:

    .connor.md:  layers app > domain
    a/.connor.md:  layer domain
    b/.connor.md:  layer app

    error[C0024]: upward dependency: `a` (layer `domain`) uses `b` (layer `app`) (calls `hello()`); the root `layers` puts `app` above `domain`
      --> a/src/lib.rs:2

Fix: remove the dependency, move the code to the right layer, or change the `layer` of a
component.

Suppress: you can suppress this finding. Add the `allow` to the using component's
`.connor.md`. The target is the folder it depends on (for an unknown layer: the layer
name):

    allow C0024 b reason "moves to the domain layer in the next change"

Stage: 3 of 4 (dependencies). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;

const C0025: &str = r#"C0025: an `allow` entry passed its `until` date (a warning).

An `allow` can end: `allow C0004 b reason "migration" until 2027-01-31 issue #123`.
It covers its finding up to and including the `until` day (UTC). From the next day it
covers nothing: the finding it covered is reported again, and C0025 at the `allow` line
says why. `issue` (`#<number>` or a link) names the work that ends the exception; the
message repeats it.

C0025 is a warning: it does not fail the check by itself. The finding that comes back
fails it when that finding is an error. The root `.connor.md` line `require allow until`
makes `until` required on every `allow` (else C0006).

`connor check -v` lists the allows that end within 30 days. `connor check --today
YYYY-MM-DD` checks as of another day. Because the date is an input, the output is the
same for the same commit and the same date.

Why it matters: an `allow` is a temporary exception. Without an end date, nothing shows
that the migration it waits for is over or forgotten.

Example:

    a/.connor.md:
      ```connor
      component a
      allow C0004 b reason "migration" until 2027-01-31 issue #123
      ```

    (on 2027-02-01, `a` still uses `b`)

    warning[C0025]: `allow` for `C0004` `b` expired on 2027-01-31 (issue #123); its finding is reported again
      --> a/.connor.md:3
    error[C0004]: undeclared dependency: `a` uses `b`
      --> a/src/lib.rs:2

Fix: fix the finding and delete the `allow`, or, when the work needs more time, set a
later `until`. An agent's spec edit that moves `until` later or removes it is shown as a
weakening in the approval. `connor check --fix` does not change expired allows.

Suppress: you cannot suppress C0025. An `allow` for C0025 gives C0006.

Stage: 2 of 4 (intent). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;

const C0026: &str = r#"C0026: `oneLiner` and the spec `purpose` say different things (a warning).

A component's summary line has one source: `purpose "<text>"` in the ```connor block
of its `.connor.md`. The `oneLiner` in `.connor.jsonc` is optional; Connor reads it
only when the spec has no `purpose`. When both exist and differ, the chart, the thread
scope and `connor check` show the `purpose`, and C0026 says that the two drifted apart.
The Markdown heading and the prose of `.connor.md` are free text and are not compared.

Why it matters: two copies of one sentence drift. A reader of `.connor.jsonc` sees a
summary that nothing else uses.

Example:

    routes/.connor.jsonc:  { "title": "routes", "oneLiner": "HTTP routes and OAuth." }
    routes/.connor.md:
      ```connor
      component routes
      purpose "HTTP routes and usage logs."
      ```

    warning[C0026]: `oneLiner` differs from the `purpose` in `.connor.md`: "HTTP routes and OAuth." against "HTTP routes and usage logs."
      --> routes/.connor.jsonc

Fix: keep the right text in `purpose` and remove `oneLiner` from `.connor.jsonc`.
`connor check --fix` can fix this: it removes `oneLiner` (the `purpose` stays).

Suppress: you cannot suppress C0026.

Stage: 1 of 4 (metadata). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;

const C0027: &str = r#"C0027: an approved component's code facts changed since the approval (a warning).

`status: approved` in `.connor.jsonc` says that a human checked the description (the
`purpose` and the spec) against the code. `connor approve <component>` (or Approve in
the chart) stores what the code was at that moment: the fingerprint `factsHash` and a
short `facts` list (the component's real dependencies, its top-level public Rust items,
and its manifest packages). C0027 reports an approved component whose facts differ from
the stored ones, and names what changed. An approved component with no `factsHash` was
never reviewed against the code, and gets C0027 too.

Only the owner approves: an agent can never write `status`, `factsHash` or `facts`,
not even with approval for the spec write.

C0027 is a warning. The root `.connor.md` line `require reviewed` turns it into the
error C0028.

Why it matters: "approved" must say something about the code that exists now.

Example:

    (approved with `uses` b; now `a` also calls `c`)

    warning[C0027]: approved, but the code facts changed since: 1 new dependency (`c`)
      --> a/.connor.jsonc

Fix: read the description against the code. Change the `purpose` or the spec if they
are no longer true, then run `connor approve a`. It prints what changed since the last
approval.

Suppress: you can suppress this finding. The target is the component itself:

    allow C0027 a reason "review after the migration"

Stage: 3 of 4 (dependencies). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;

const C0028: &str = r#"C0028: under `require reviewed`, an approved component's code facts changed since the approval.

The same finding as C0027, as an error: the root `.connor.md` says `require reviewed`.
An approved component must match the facts it was approved against (`factsHash`).

Why it matters: with `require reviewed`, a change to an approved component's
dependencies, public items or packages cannot land until a human looks at the
description again.

Example:

    .connor.md (root):
      ```connor
      component .
      require reviewed
      ```

    error[C0028]: approved, but the code facts changed since: 1 new public item (`Function run`)
      --> a/.connor.jsonc

Fix: review the description against the code, then run `connor approve a` (or Approve
in the chart).

Suppress: you can suppress this finding. The target is the component itself:

    allow C0028 a reason "approved in the next release review"

Stage: 3 of 4 (dependencies). By default, `connor check` stops after the first stage
with findings; `connor check --all` runs every stage.
"#;

#[cfg(test)]
#[path = "explain_test.rs"]
mod tests;
