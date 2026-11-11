# `connor check`

`connor check` compares the components' declared intent with the real code. It needs no
API key and never calls a model.

    connor check

Exit codes: 0 = no findings, 1 = findings, 2 = could not run (for example, no code index).

Output looks like rustc:

    error[C0004]: undeclared dependency: `crates/app` uses `crates/core` (calls `hello()`)
      --> crates/app/src/main.rs:1
       = help: add `crates/core` to `uses` in `crates/app/.connor.md`

    error: 1 finding in 3 components
    stage 3 of 4 (dependencies): 1 finding; fix these first, later stages were not reported (`--all` runs every stage)
    For more information about a code, run `connor check --explain C0004`

## Stages

The check runs four stages in order and stops after the first stage with findings.

| Stage | Name | Codes |
| --- | --- | --- |
| 1 | metadata | C0001, C0002, C0008, C0009, C0014, C0026, C0031 |
| 2 | intent | C0003, C0006, C0007, C0025, C0030, C0034, C0037, C0039 |
| 3 | dependencies | C0004, C0005, C0010, C0013, C0015, C0019, C0020, C0021, C0022, C0023, C0024, C0027, C0028, C0035 |
| 4 | flows | C0011, C0012, C0016, C0017, C0018, C0029, C0032, C0033, C0036, C0038 (only `--mutants`), C0040 |

`connor check --all` runs every stage and reports every finding.

`connor check --evidence` also runs the tests behind the `holds` statements (see
`docs/components.md`), in the agent's sandbox and only in a trusted repo; a failing test is
C0032. CI runs it with `--evidence`. Without the flag the check runs no tests: a statement is
`proven` only from a pass cached at the current code. `GET /api/check` adds `evidence:
{ passed, failed, notRun }` (statements, not tests); `POST /api/check/evidence
{"component"?}` runs the evidence of one component (all when absent) and gives the same
reply; the chart's `Run evidence` button on a card uses it.

Each `holds` claim whose `by` lines all name usable tests has a `tier`, the strength of its
strongest test: `example` (a plain `#[test]` or vitest test), `property` (the test's code
references `proptest`, `quickcheck`, `bolero` or `fast-check`, read from the SCIP external
references of the index, not from the text) or `proof` (a Kani harness, `by kani
<folder>.<harness>`). `--evidence` runs a harness with `cargo kani --harness <harness>` in
the crate folder, in the sandbox and only in a trusted repo. When `cargo-kani` is not
installed, the harness does not run and the claim is `unchecked` (`why` says how to install
it), never `violated`. The Web UI shows the tier as a chip next to the verdict in the
claims panel and the inspector's Rules section.

A component may ask for a least tier with `require holds property` or `require holds
proof` (any component, the root too; once per spec). Each of its own `holds` claims (not
its children's, not `unverified` lines) must then reach that tier, else C0040 at the
`holds` line; `proof` meets `property`. A claim without a tier (C0029 or C0030) gets no
C0040. In the approval of a spec write, a higher tier (or a new line) is `Tightens`, a
lower one (or a removed line) is `Weakens`.

`connor check --mutants [component]` (#691) is mutation testing of the evidence, opt-in
and only in a trusted repo. It runs `cargo-mutants` through the same sandbox as
`--evidence`: it mutates only the non-test functions of the component (all components
when none is named) that the Rust `by` tests of its `holds` statements reach through
calls in the SCIP index, and runs only those tests (`-p <package> -f <file> -F <names> --
--exact <test>…`, one run per test package). `cargo-mutants` mutates its own temp copy of
the tree, never the checkout. Each mutant that survives in a function a statement's tests
reach is the warning C0038 (weak evidence) at the `holds` line: it names the statement,
the mutation and the tests that still pass. Connor looks
`cargo-mutants` up on `PATH` and in `~/.cargo/bin` and never fetches it: without it (or in
an untrusted repo) the run prints `not checked: …` with the install command (`cargo install
--locked cargo-mutants`) and exits 2.

Vitest `by` tests (`by <file> "<title>"`) are mutated with StrykerJS (`@stryker-mutator/core`
with `@stryker-mutator/vitest-runner`), one run per folder with a `package.json`, through
the same sandbox. Stryker mutates only the component's source files that the `by` test files
reference in the SCIP index (so it needs the TypeScript index), runs only those test files
(`testFiles`, per-test coverage, no bail), and works in its own sandbox under a temp dir:
its report, its sandbox copy and the vite and vitest caches go there (Connor wraps the
project's `vitest.config.*` / `vite.config.*` to move the caches out of `node_modules`; the
config is imported by Node, so a TypeScript config needs Node 22.18 or later). The checkout
is never changed. A mutant that the `by` tests of a statement reach (Stryker's coverage)
and none of them kills is C0038, even when another test of the same file kills it; it
names the statement, the mutant (`file:line:column: Mutator -> replacement`) and the `by`
tests. Connor looks `stryker` up in `node_modules/.bin` of that folder and of each folder
above it, then on `PATH`, and never installs it; a `node_modules/.bin/stryker` counts only
with the vitest runner installed next to it. Without it that folder is `not checked: …`
with the install command (`npm install --save-dev @stryker-mutator/core
@stryker-mutator/vitest-runner`, in that folder); Connor's own `apps/frontend` does not list
them, so install them there to mutate its tests. When some runs have their tool and others
do not, the missing ones are `partial: not checked: …` lines (exit 2). Stryker writes its
report only at the end, so a Stryker run cut by the time limit is `partial: vitest `<dir>`:
no result: …` and reports no mutants; its progress line is printed when it ends. `--mutants-minutes <n>` (default 30) limits the whole
run; stderr shows `mutants: <package>: 12 of 40 tested, 1 survived` while it runs, and a run
stopped by the limit reports the mutants tested so far, a `partial: …` line and exit 2. A
full run exits 0 (C0038 does not fail the check). It runs nothing else: no other stage
findings are printed, and only text output is supported.

### Spec consistency

Stage 2 reads all specs as one propositional formula and gives it to the SAT solver
`varisat` (pure Rust). `dep(a, b)` means "`a` depends on `b`" and `reach(a, b)` "a chain of
dependencies leads from `a` to `b`". Each spec line adds clauses guarded by its own
selector literal:

| Line | Clause |
| --- | --- |
| `uses b` in `a` | `dep(a, b)` (C0005); `a` depends on no component its `uses` does not list (C0004), except a `shared` one |
| root `layers` + the two `layer` lines | no `dep` from a lower layer to a higher one |
| root `tag x never tag y` + the two `tag` lines | no `dep` from an `x` to a `y` |
| `never b` / `never direct b` | no `reach(a, b)` / no `dep(a, b)` (also for components inside `b`) |
| flow step `->` / `=>` | `dep` between the components of its ends; none for a `generated` end |
| flow step `~> within n` | a chain of at most `n` dependencies (a call into an own child component is free) |
| `uses crate:x` + `never [transitive] effect e` or `effects` without `e` | false when the root `effect e` names `x` |
| `guard f -> s via g` + a `->` step from `f` to `s` | false, unless the gate may be an end of the step |

`reach` follows `dep` transitively, except past a dependency from a child component on
its parent (as C0010 does for a manifest edge). A dependency on a component with an effect
does not prove a call to it, so `never transitive effect` adds only its own-code part.
An `allow` for C0004, C0005, C0010, C0011 (a flow), C0022, C0023 or C0024 takes the line it covers out of
the formula.

Without a model, the solver's failed assumptions are shrunk one line at a time until each
is needed (a minimal unsatisfiable core): that is one C0037, at the first rule line of the
core (not a `layer`, `tag` or root line). That line leaves the formula and the solver runs
again, so each further C0037 is another contradiction (at most 20 per run).

Redundancy (C0039) uses a second formula: one literal per component, and
`in(a) -> in(b)` for each dependency the root `layers` and `tag` rules allow. `never b` in
`a` is redundant when the solver finds a model with `in(a)` and no component at or inside
`b`: a set closed under the allowed dependencies that holds `a` and not `b`.

On this repo (75 components) both formulas take about 45 ms in a debug build.

C0007 (unused `allow`) is reported with the stage of the code it names. For example, an
unused `allow C0004` shows up only once stage 3 runs.

## Codes

`connor check --explain <code>` prints the full page for a code, with an example. `GET /api/check/explain/{code}` returns the same page as `{code, text}` (404 for an unknown code); the chart opens it from an edge's `Why?`.

| Code | Meaning | Typical fix | Suppress with `allow` | `--fix` |
| --- | --- | --- | --- | --- |
| C0001 | A folder with `Cargo.toml`, `package.json` or source files has no `.connor.jsonc` (a package's `src` and test or fixture folders are exempt). | Add `.connor.jsonc` with `title` and a `.connor.md` with `purpose`, or run `connor init`. | Yes (in the parent component) | Yes: creates draft `.connor.jsonc` and `.connor.md` |
| C0002 | `.connor.jsonc` does not parse, misses `title`, has no summary line (no spec `purpose` and no `oneLiner`), or a hook, check or MCP server has an empty `command`. | Fix the file. | No | No |
| C0003 | A `uses` entry is not a component, or is inside the declaring component; or `effects` / `never effect` names an effect the root spec does not define. | Fix the folder name or remove the entry. | Yes | No |
| C0004 | A real dependency in non-test code (or a non-dev Cargo dependency) is not in `uses`. Every component needs it, also one without a `uses` line; a dependency on a `shared` component needs no entry. Test-only dependencies need none, but they make an entry used (no C0005). | Add the folder to `uses`, or remove the call. | Yes | Only with `--fix-uses` (it prints the diff) |
| C0005 | A `uses` entry has no real dependency behind it. | Remove the entry. | Yes | Yes: removes it |
| C0006 | An `allow` names an unknown code, a code that cannot be suppressed, or has no target or reason; or it has no `until` while the root spec says `require allow until`. | Fix or delete the `allow`. | No | No |
| C0007 | An `allow` matches no finding. | Delete the `allow`. | No | Yes: removes it |
| C0008 | `.connor.md` is invalid (no block, two blocks, bad line, wrong `component`, …) or has no `.connor.jsonc` beside it. | Fix the line named in the finding. | No | No |
| C0009 | `uses`/`allow` are in both `.connor.jsonc` and `.connor.md`. | Remove `declaredDeps`/`allow` from `.connor.jsonc`. | No | No (`connor spec migrate` helps when there is no `.connor.md` yet) |
| C0010 | A real dependency, or a chain of real dependencies through other components, goes to a folder under `never` (`never direct` ignores chains). | Remove the dependency or a link in the chain, or change the `never` line. | Yes (target = the reached folder) | No |
| C0011 | A flow step or `emits` has no non-test reference behind it (a `~>` step: no chain of at most `within` calls). A `Cargo.toml` line does not count. | Implement the call, or change the step. | Yes (target = flow name) | No |
| C0012 | A flow step or `emits` names an unknown folder or symbol, an ambiguous name, a test-only symbol, or a method without its type. | Fix the name; write `Type::method`. | No | No |
| C0013 | A breaking (major) change to the public API (public Rust items, exported TypeScript items) of a stable component since `connor-api.json`: an item removed or its signature changed. Names the components that use the changed items. | Review with `connor api diff`, then `connor api snapshot`. | Yes (target = the component itself) | No |
| C0014 | Warning: a component owns more than 40 source files or 10,000 lines directly, without tests. Also one warning (`file <path> has <n> lines`) for each owned source file (rs, ts, tsx, mts, cts, js, jsx, mjs, cjs, py, go; not CSS; not test files) over 1,500 lines; a Rust file counts only the lines before its first `#[cfg(test)]`. It does not fail the check. | Move the code into sub-folders with their own `.connor.jsonc`. `connor init` proposes a split from the imports and moves nothing. Split a large file into smaller modules. `allow C0014 <file>` (repo-relative path) silences one file. | Yes | No |
| C0015 | Components depend on each other in a cycle (one finding per cycle, listing its edges). | Remove one dependency: move the shared code to a third component. | Yes (target = the cycle id, in the first member's `.connor.md`) | No |
| C0016 | A `machine` block and its enum or transition table differ (a guarded transition is compared by its `(From, Event, To)` shape only). | Change the block or the code so they match. | Yes (target = machine name) | No |
| C0017 | The search of a `machine` found a dead end, an unreachable state, a terminal state with a way out, or a broken invariant (guards count as possibly true); or the stateright search of a `compose` block found a deadlock, a `var` update out of its range, a broken `always` / `eventually` property, or stopped at its `bound` (with a shortest trace). | Fix the transitions or the invariant. | Yes (target = machine name) | No |
| C0018 | A flow is not a connected path, has no steps, or an arrow does not fit its symbols (`->` and `~>` need functions, `=>` a type or value). | Chain the steps, use `branch`, or pick the right arrow. | No | No |
| C0019 | Another component uses a symbol that the owner's `expose` list leaves out (one finding per user, owner and symbol), or an `expose` name names no symbol outside tests. The edge inspector of the chart shows these uses in red. | Use an exposed symbol, or add the symbol or its type to `expose`. `connor api expose` proposes a list. | Yes (target = the owner folder, in the user's `.connor.md`) | No |
| C0020 | Warning: the public API changed since `connor-api.json`, but not as C0013: only added items (minor), or a component with `stability unstable`. It does not fail the check. | Run `connor api snapshot`. | Yes (target = the component itself) | No |
| C0021 | A third-party package the spec forbids (`never crate:…`, `never npm:…`, `never pypi:…`, `never go:…`), or one outside a closed `uses crate:` / `uses npm:` / `uses pypi:` / `uses go:` list. Read from the component's own manifest (`Cargo.toml`, `package.json`, `pyproject.toml`, `requirements.txt`, `go.mod`; not dev sections, extras, `// indirect` or local packages, not the project's own package) and the non-test external references of its code. | Remove the dependency, or change `uses` / `never`. | Yes (target = `crate:<name>`) | No |
| C0022 | A `uses crate:…` / `npm:…` / `pypi:…` / `go:…` entry that neither the manifest nor the code uses. | Remove the entry. | Yes (target = `crate:<name>`) | No |
| C0023 | The component's own non-test code (or manifest) uses a member of an effect set that `never effect` forbids or `effects` does not list; with `transitive` (`never transitive effect`, `effects transitive …`), also a function it reaches through a chain of non-test calls (the message has the shortest chain, `file:line` per call). | Move the effect, or change `effects`. | Yes (target = `effect:<name>`) | No |
| C0024 | A real dependency goes up the root `layers` order, or breaks a root `tag … never tag …` rule; or a `layer` names no layer of the root `layers`. The finding names both ends with their layer or tags and points to the reference. Children inherit the layer and tags of the nearest component above them. | Remove the dependency, or change a `layer` or `tag`. | Yes (target = the dependency folder; the layer name for an unknown layer) | No |
| C0025 | Warning: an `allow` passed its `until` date. It covers nothing from the next day, so its finding is reported again; C0025 at the `allow` line says why. It does not fail the check by itself. | Fix the finding and delete the `allow`, or set a later `until`. | No | No |
| C0026 | Warning: `.connor.jsonc` `oneLiner` and the spec `purpose` both exist and differ. `purpose` is the one source of the summary line; the chart and the thread scope show it. The Markdown heading and prose of `.connor.md` are not compared. | Remove `oneLiner`. | No | Yes: removes `oneLiner` |
| C0027 | Warning: a component with `status: approved` whose code facts (real dependencies, top-level public Rust items, manifest packages) differ from the ones stored at approval (`factsHash`, `facts`), or that has no `factsHash`. The message names what changed, e.g. `2 new dependencies (…), 1 new public item (…)`. | Review the description against the code, then `connor approve <component>` (or Approve in the chart). | Yes (target = the component itself) | No |
| C0028 | C0027 as an error: the root spec says `require reviewed`. | As C0027. | Yes (target = the component itself) | No |
| C0029 | A `holds` evidence line (`by …`) names no usable test: unknown or ambiguous name, a function without `#[test]`, an `#[ignore]`d test or one behind a `#[cfg(...)]` other than `cfg(test)`, a vitest title that is missing or `it.skip` / `it.todo` / `it.fails`, or a test outside the component and its children. | Name the test as it is in the code, or write `unverified "…" reason "…"`. | No | No |
| C0030 | A `holds` statement has no `by` line. | Add `by` lines, or write `unverified "…" reason "…"`. | No | No |
| C0031 | Warning: `.connor.jsonc` still has prose `spec` statements. Nothing checks them; they belong in the `.connor.md` block. | Run `connor spec migrate`. | No | No |
| C0032 | A `holds` evidence test fails (`connor check --evidence`, `POST /api/check/evidence`, the turn gate), with the end of its output. | Fix the code; changing the test is a spec change. | No | No |
| C0033 | Under the root `require flows for entries`: an entry point (an HTTP route handler, or the symbol of an `entry` line) that no flow step names. | Add a flow that starts at the handler. | Yes (target = the handler symbol, `Type::method`) | No |
| C0034 | Under a root `require boundary`, `layer`, `expose`, `effects` or `holds`: a component (not the root) without the line the rule asks for. | Add the line. | Yes (target = the rule, e.g. `boundary`) | No |
| C0035 | A construct that a `forbid` line names, in the component's own non-test Rust or TypeScript code, at its `file:line`: `unsafe` (block, fn, impl, trait); `panic` (`.unwrap()`, `.expect(…)`, `panic!`, `todo!`, `unimplemented!`, `unreachable!`); `index` (`v[i]`, `&s[1..]`); `blocking_in_async` (a `std::sync` lock guard held across `.await`, or a blocking `std::fs` / `std::thread::sleep` call, in async code). TypeScript: `unsafe` (`any`, `@ts-ignore` / `@ts-nocheck` / `@ts-expect-error`, `eval`, `new Function`); `panic` (`throw` outside `try`, non-null `x!`; not `as` casts); no `index`; `blocking_in_async` (a `fs` / `child_process` `*Sync` call in async code). Found with tree-sitter; the SCIP index, when it has the file, confirms the `std` / `@types/node` item. | Return an error, use `.get`, drop the guard before `.await`, use `tokio::fs` or `spawn_blocking`. | Yes, only with `until` (target = `<rule>:<file>`, e.g. `panic:a/src/lib.rs`) | No |
| C0036 | A `guard <from> -> <sink> via <gate>`: a non-test call path from `from` reaches `sink` without passing `gate` (the message has the shortest bypass, `file:line` per call). A guard end that names no function is C0012. | Call the gate on that path, or change the guard. | Yes (target = the sink's folder) | No |
| C0037 | Spec lines that cannot all hold. Stage 2 encodes `uses`, the root `layers` and `layer` lines, `tag` rules, `never` / `never direct`, flow steps (`->` / `=>` need a dependency, `~> within n` a chain of at most `n`; a `generated` end adds nothing), `uses crate:x` against `never [transitive] effect` / `effects` and `guard` against a direct-call step as clauses, and the SAT solver `varisat` decides them. The message lists a minimal unsatisfiable core: the `.connor.md` lines, each one needed. No index needed. See "Spec consistency". | Remove or change one of the lines. | No | No |
| C0038 | Warning, only from `connor check --mutants`: a `cargo-mutants` mutant of a function that the Rust `by` tests of a `holds` statement reach survives those tests, or a StrykerJS mutant of a file its Vitest `by` tests import is reached by them and killed by none (weak evidence). Names the statement, the mutation and the tests that still pass. | Assert on the result of the function, or add a `by` test. | No | No |
| C0039 | Warning: a `never` / `never direct` line that the root `layers` and `tag` rules already imply (no dependency, or chain of dependencies, those rules allow reaches the folder). | Remove the line. | Yes (target = the `never` folder) | No |
| C0040 | Under a component's `require holds property` or `require holds proof`: one of its `holds` claims has a lower evidence tier (`example`, or `property` under `proof`). | Add a property test or a Kani harness as a `by` line, write `unverified "…" reason "…"`, or lower the `require holds` line. | No | No |

The `allow` target is the dependency folder for C0003, C0004, C0005, C0010, C0019 and C0024, the folder
without `.connor.jsonc` for C0001, the flow name for C0011, the machine name for C0016 and
C0017, the component folder for C0013, C0020, C0027 and C0028, the cycle id from the finding for C0015, the
package as written (`crate:reqwest`) for C0021 and C0022, and `effect:<name>` for C0023:

    allow C0004 crates/legacy reason "migration to v2" until 2027-01-31 issue #123

### Allows that end (`until`, `issue`, C0025)

After the reason, an `allow` can have `until YYYY-MM-DD` and `issue #<number>` (or
`issue https://…`), each optional and in any order. The `allow` covers its finding up to
and including the `until` day (UTC). From the next day it has expired: the finding is
reported again, plus the warning C0025 at the `allow` line. `--fix` does not change
expired allows. In `.connor.jsonc`, an entry takes the same `until` and `issue` fields.

The root line `require allow until` makes `until` required: an `allow` without it is C0006.

`connor check -v` lists the allows that end within 30 days (a note, not a finding). The
date is an input of the check: `connor check --today YYYY-MM-DD` checks as of another day.
Once an `allow` has an `until`, the output is the same for the same commit and date, not
for the same commit alone. In the claims list and `exceptions`, an excepted verdict carries
`until` and `issue`. An agent's spec edit that moves `until` later or removes it shows
under `Weakens:` in the approval; an earlier or new `until` under `Tightens:`.

### Transitive `never` (C0010) in an existing repo

`never <folder>` also fails on a chain of real dependencies through other components. The
finding prints the shortest chain, first as a path (`` `apps/cli` → `apps/backend` →
`apps/frontend` ``) and then with file and line per hop. A repo can get new C0010
findings after an upgrade. To keep the old behaviour for an entry, write
`never direct <folder>`. Connor does not follow a package's `Cargo.toml` dependencies
through a child component that uses its parent package.

### Cycles (C0015) in an existing repo

C0015 is on by default, so a repo with a cycle fails `connor check` after an upgrade. Each
cycle is one finding. Either add the `allow` from the finding's help line, or turn the
rule off for the whole repo with one line in the root `.connor.md`:

    component .
    acyclic off

`acyclic` is valid only in the root component. A cycle's id comes from its members, so a
cycle that gains a member is reported again.

### Layers and tags (C0024)

State the architecture once in the root `.connor.md`, then give each component a layer or
tags:

    component .
    layers app > service > domain > infra
    tag ui never tag infra

    component apps/web
    layer app
    tag ui

A component may depend on its own layer and the layers below it. A child component
without its own `layer` or `tag` gets those of the nearest component above it, so a new
component under `apps/web` is in the `app` layer and tagged `ui`. The chart draws the
components by layer in the default Schematic lens and with "By layer" (Options of the Schematic and Code
lenses, components view); a C0024 finding is red, an allowed one is not. The dependency matrix can order its rows by layer.

`connor check --explain C0006` lists every code that can be suppressed.

## Output as JSON

    connor check --format json

```json
{
  "components": [".", "crates/app", "crates/core"],
  "diagnostics": [],
  "index": [
    { "builtMs": 0, "fromCache": true, "indexer": "rust", "key": "916c7882d1cf1dd3" }
  ],
  "stoppedAtStage": null
}
```

A finding in `diagnostics`:

```json
{
  "code": "C0005",
  "component": "crates/extra",
  "file": "crates/extra/.connor.md",
  "help": "remove `crates/core` from `uses`",
  "line": 8,
  "message": "declared dependency `crates/core` is not used by `crates/extra`",
  "stage": 3,
  "target": "crates/core"
}
```

`stoppedAtStage` is the stage where the check stopped, or `null`. `-v` adds how each
index was obtained and the verdict counts of the claims (see below) to the text output:

    ok: 26 components, no findings
    index: rust (cached), ts apps/frontend (rebuilt 2.7s)
    claims: 40 proven, 0 violated, 0 open, 0 excepted, 0 unchecked

With `holds` or `unverified` statements the line goes on:
`; holds: 12 proven, 0 violated, 3 not run (tiers: 13 example, 1 property, 1 proof); 40 unverified`
(the tiers part only when a claim has a tier). A `holds` claim in the `-v` list shows its
tier in brackets: ``unchecked a: `holds "x"` [property]: evidence not run``.

With coverage (see "Spec coverage" below), `-v` also prints
`coverage: entries 1/104 in flows (required) · boundary 38/53 (required) · …`.

The JSON output also has `claims`, `exceptions`, `snapshot` and `coverage`.

## Claims and verdicts

Every statement in a spec that the code can back is one claim, and it has one verdict
per check:

| Kind | Source | Proven | Open | Violated |
| --- | --- | --- | --- | --- |
| `uses` | `uses <folder>` | code depends on the folder | no code depends on it (C0005) | not a component (C0003) |
| `never` | `never <folder>` | no dependency reaches it | - | a real dependency reaches it (C0010) |
| `expose` | one `expose <name>, …` line | no other component uses a symbol the component does not expose | - | a name on the line names no symbol, or (first line only) another component uses a hidden symbol (C0019) |
| `flow_step` | one flow step | a non-test reference exists (`~>`: a chain of calls) | no reference (C0011) | unknown name, ambiguous name, or wrong shape (C0012, C0018) |
| `transition` | one `machine` transition | it is in the code table | - | it differs from the code (C0016, C0017) |
| `forbid` | one rule of a `forbid` line | no C0035 hit of the rule in the component's non-test Rust and TypeScript code | - | a hit (C0035); every hit no `allow` covers is a witness hop at its `file:line` |
| `guard` | `guard <from> -> <sink> via <gate>` | no non-test call path from `from` reaches `sink` with the gate removed (witness: the shortest path through the gate; with no path at all, `detail` says so) | - | an end names no function (C0012), or a path bypasses the gate (C0036) |
| `holds` | `holds "<statement>"` and its `by` tests | every test passed at the current code (`--evidence`, or a cached pass; else `unchecked` with `why: "evidence not run"`) | - | a `by` line names no usable test (C0029), there is no `by` line (C0030), or a test fails (C0032) |
| `unverified` | `unverified "<statement>" reason "<why>"` | - | - | - (always `unchecked`, with the reason as `why`) |

A flow step or `expose` line that rests on a `generated` name (a symbol that a build
script or a macro makes, so the index does not have it) is never `proven`: when it has no
finding, its verdict is `unchecked` with ``why: "`X` is declared `generated` (by "…"): not
in the index, so this is not verified against code"``. `connor check -v` lists it with
that reason.

An `allow` that covers the finding makes the verdict `excepted` with its reason (and its
`until` and `issue`, when written). `unchecked`
means the stage that decides the claim did not run (the check stopped at an earlier stage)
or the code could not be read, with the reason in `why`. A claim is one of `proven`,
`violated`, `open`, `excepted` or `unchecked`, never two.

A `never direct` claim has `"direct": true` (the field is absent on other claims).

A `holds` or `unverified` claim has the id `<component>|holds|<hash of the text>`, so it
keeps its id when its line moves or it changes between `holds` and `unverified`. A `holds`
claim that is not `violated` has a `witness` hop per test: `toName` is the test, `file` and
`line` its definition (for vitest, the `it` call).

A proven flow step has a `witness`: the references that back it, in call order. A `->` or
`=>` step has one, a `~>` step the shortest chain of calls. A proven `uses` has one: the
smallest code reference (`file`, then `line`) from the component to the folder, or the
Cargo dependency when no code reference exists (`to` and `toName` are then the package
name). Its `from` and `fromName` are absent. It is the same on every run of the same
code. An `expose` line has one hop per name on it that another component uses (the
smallest reference); when another component uses a hidden symbol, the first line's
witness is those uses instead, so a violated `expose` shows where. Each hop has `from` and `to` (node ids, the same as the graph's; `from` is absent
for code outside a function), `fromName` and `toName` (`Type::method`), `fromFolder` and
`toFolder` (the owning components), and `file` and `line` of the reference:

    {"id": "apps/cli|flow|check|0", "kind": "flow_step", "verdict": {"state": "proven"},
     "witness": [{"from": "…", "fromName": "CheckCommand::execute", "fromFolder": "apps/cli",
                  "to": "…", "toName": "CheckHelpers::run",
                  "toFolder": "apps/backend/src/check", "file": "apps/cli/src/check.rs", "line": 42}]}

A missing index does not make a step pass: a check that cannot build the index fails, and
claims of stages that did not run are `unchecked`.

`snapshot` ties a list of claims to the state it was computed from: `head`, `dirty`,
`changes` (hash of uncommitted changes), `specs` (hash of every `.connor.md` and
`.connor.jsonc`), `index` (the index fingerprint) and one `id` over all of them. The chart
compares its snapshot `id` with the check's and warns when they differ.

`exceptions` lists every finding that an `allow` covers (each one with `code`, `component`,
`target`, `reason`, `file` and `line`), including the ones with no claim of their own, such as
an allowed C0004.

`GET /api/check` returns the same `claims`, `exceptions` and `snapshot`; `connor spec mermaid`
and `/check` in the TUI read the same list.

## Findings trend

Each `connor check` run that reaches the last stage, and each `GET /api/check` (not one
with `thread`, which checks a thread's worktree), saves the
finding count per component under HEAD in `.connor-cache/check-history.json` (local,
git-ignored by `connor init`; the newest 200 commits are kept). A run with uncommitted
changes is marked `dirty` and does not replace a clean run of the same commit. A run that
stopped at an earlier stage (default `connor check` with findings, no `--all`) saves
nothing. A failed save is a warning and never fails the check.

`GET /api/check/history?limit=N` (default 20, at most 100) returns the last `N` commits on
HEAD's first-parent line, oldest first: `{commits: [{sha, subject, time, entry}]}`, with
`entry` = `{atMs, dirty, index, total, components}` or `null` when no run was saved for that
commit. Old commits are not checked again: only commits that had a check run have counts.
The chart's History overlay reads it.

## Output as SARIF

    connor check --format sarif > connor.sarif

SARIF 2.1.0 for GitHub code scanning and other tools. The exit code is the same as for
the text output. `--format sarif` runs every stage, because a partial report would mark
findings of later stages as fixed. It does not work with `--fix`. Each result has a
`connorFinding/v1` fingerprint (code, component, target, without the line).

```yaml
- run: ./target/debug/connor check --format sarif > connor.sarif || true
- uses: github/codeql-action/upload-sarif@v3
  with:
    sarif_file: connor.sarif
```

## Baseline: only new findings fail

For a repo with many findings on day one, `allow` lines (one per finding, reason
required) do not scale. A baseline records today's findings, and later runs fail only on
new ones:

    connor check --baseline connor-check-baseline.json

- The file does not exist: the check writes the current failing findings to it and exits 0. Commit the file.
- The file exists: the check fails only on findings that are not in it, and prints `baseline <file>: 1 new, 2 fixed, 5 unchanged`, one `fixed:` line per finding that went away.
- `--update-baseline` rewrites the file with the current findings (use it after fixing some).

A finding's identity is its code, component and target, not its line, so moving code does
not make it new. Findings with the same key are counted. Warnings are not in a baseline.

Against a branch, with no file:

    connor check --new-since origin/master

This runs the check on the merge-base of `HEAD` and the revision in a temporary git
worktree, with the `node_modules` of the main tree linked in for the TypeScript indexer,
and reports the same new, fixed and unchanged counts. It builds the code index for that
commit, so the first run can take minutes.

Both run every stage, so a baselined stage does not hide findings in later stages. Both
use the exit codes 0 = no new findings, 1 = new findings, 2 = could not run. `--format
json` adds `baseline` (`base`, `new`, `fixed`, `unchanged`). They do not work with `--fix`
or `--format sarif`.

## Spec coverage

`connor check` is strict about what a spec says and silent about what it leaves out.
Coverage counts the gaps, rule by rule:

| Rule | Counts | Covered when |
| --- | --- | --- |
| `flows for entries` | Each HTTP route (Axum `.route("/path", get(handler))`, the handler a non-test function of the route file's component or a component inside it) and each `entry <folder>.<symbol>` line | A step of some flow names the handler, at either end. A step through a `never` folder of its flow's component covers nothing (C0012). |
| `boundary` | Each component but the root | It has a `never` line (a folder, a package or an effect). |
| `layer` | Each component but the root | It, or a component above it, has a `layer`. |
| `expose` | Each component that another component `uses` | It has an `expose` line. |
| `effects` | Each component but the root | It has an `effects` line. |
| `holds` | Each component but the root | It has a `holds` or `unverified` line. |

`connor check -v` prints the counts, `--format json` and `/api/check` give `coverage`
(`rules`: `rule`, `required`, `covered`, `total`, `gaps` with `file`, `line`, `component`,
`target`, `label`, `baselined`). Without a `require` line nothing changes: no repo gets a
new finding.

The root `.connor.md` turns a rule on with `require <rule>` (for example
`require flows for entries`, `require boundary`). A gap is then C0033 (entries, stage 4)
or C0034 (components, stage 2). With many gaps on day one, record them first:

    connor check --update-coverage

It runs every stage and writes the gaps of the required rules to `connor-coverage.json`
(key `code|component|target` to a count, the format of `--baseline`). Commit it. A gap in
the file is not a finding, so only new gaps fail; `-v` still counts it and says how many
gaps the file holds. Run it again after you close gaps, so they cannot come back.

## Mechanical fixes

    connor check --fix --dry-run    # print a unified diff; write nothing; exit 1 if there is something to fix
    connor check --fix              # apply the fixes, then check again (every stage)
    connor check --fix --fix-uses   # also add undeclared dependencies (C0004) to `uses`

`--fix` removes unused `uses` entries (C0005) and unused `allow` lines (C0007), and creates
draft metadata for C0001 folders. `--fix-uses` changes intent, so it is opt-in. It never
adds a folder that is under `never`. `--dry-run` and `--fix-uses` need `--fix`.

    --- a/crates/core/.connor.md
    +++ b/crates/core/.connor.md
    @@ -5,6 +5,4 @@
     ```connor
     component crates/core
     purpose "core"
    -uses crates/app
    -allow C0004 crates/app reason "test"
     ```
    would fix[C0005]: crates/core/.connor.md: removed `crates/app` from `uses`
    would fix[C0007]: crates/core/.connor.md: removed `allow C0004 crates/app`
    would fix 2 (C0005: 1, C0007: 1) (dry run, nothing written)

Findings that need a person are listed at the end, for example `needs a human: 1 (C0010: 1)`.

### With a model: `connor init --auto`

`connor init --auto` runs `--fix --fix-uses`, then lets a model fill the specs and repair
the spec findings the run itself caused. `connor check` (all stages) decides each line: a
proposed rule is kept only when the check gives no new finding with it. The run never
adds `allow`, never turns a rule off, never writes `connor-coverage.json` or
`connor-api.json`, and never repairs a finding where the code breaks a rule; it lists
those with their `--explain` hint and exits 1. See
[components.md](components.md#connor-init---auto).

## Trace verify

`connor trace verify <log.jsonl> [--machine <folder>.<name>]` replays a `tracing`
JSON-lines log (`tracing_subscriber::fmt().json()`) against a `machine` block or a
`compose` block. The rules are those of `connor spec replay`: each step goes on from the
state before it, the transition table must allow it, and after a state where every machine
is terminal the next step starts a new run from `initial`. A composition takes an event in
each composed machine that knows it, checks its `always` properties after each step, and
its `eventually` properties when a run ends (a log that stops in the middle of a run is
not a break). It prints the first break of each stream with its line number
(`run.jsonl:12: apps/x.run (t1): \`send\` cannot happen in (run.busy)`) and exits 1 when
there is one; `--format json` prints the report.

A record is one JSON object per line. Its fields are looked up in `fields`, then at the top
level, then in `span`:

| Field | Required | Meaning |
|---|---|---|
| `event` | yes | The event; a record without it is skipped. |
| `machine` | without `--machine` | The machine: its name, `<folder>.<name>`, or its `enum` endpoint (`<folder>.<Enum>` or `<Enum>`). With `--machine`, a record about another machine is skipped; in a composition it names the composed machine `from` / `to` are about. |
| `from` | no | The state before the event: checked (the first record of a stream sets it, since a log may start in the middle of a run). |
| `to` | no | The state after the event: checked. |
| `instance` | no | Runs logged in between each other, such as one per thread: each value is its own stream. |
| `vars` | no | An object with the values of the machine's `var`s before the event, such as `{"retries": 1}`; a key is `<var>` or `<machine>.<var>`. The first record of a stream sets the values; a later one must match the values the replay has. |

Guards are evaluated on the replayed values: they start at each `var`'s initial value and
follow the updates of the transitions taken. A log that starts in the middle of a run
should carry `vars` on its first record. An update that leaves the range is a break.

States and events may be written as the code writes them (`ToolUse`, `RunEvent::ToolUse`);
they are matched in snake_case. When the log names its fields differently, map them with
`--field <key>=<field>` (repeatable; a dotted field is a path), for example
`--field event=kind --field instance=span.thread_id`.

## Public API baseline

`connor-api.json` at the repo root holds the approved public items of each component: its
public Rust items and its exported TypeScript items.
Without the file there are no C0013 or C0020 findings.

An item is public when its declaration starts with `pub ` and code outside its crate can
reach it: each module on its path is a `pub mod`, or a `pub use` (also `pub use m::*`) in
a reachable module re-exports the item or its module. A `pub fn` in a private `mod` is not
in the baseline unless it is re-exported. A re-exported item is listed with the path of its
definition. A binary crate with only private modules has no public items. Connor reads the
`pub use` lines from the source text and the SCIP index; it does not build the project.

A TypeScript item is public when an entry file of its component exports it. The entry file
is the `index.*` file in the component's folder; without one, every source file of the
component is an entry (test files and `*.d.ts` files are not). Connor reads the `export`
statements from the source text: functions, classes (with the members that are not
`private`, `protected` or `#private`), interfaces and enums (with their members), type
aliases, namespaces and `const` / `let` bindings. `export { a as b }` and
`export … from './x'` / `export * from './x'` are followed through relative paths; a
re-export from a package is listed as a `Reexport`. The signature is the declaration text
without the body, so a type that TypeScript infers is not in it (`const x = f()` is
`const x`). The path of an item is its file without the extension, plus `::Type` for a
member.

    connor api snapshot      # approve the current API; writes connor-api.json
    connor api diff          # what changed since the snapshot
    connor api diff --format json

`api diff` exits 0 = no drift, 1 = drift (also wire changes, below), 2 = no baseline or
could not run.

Each component's change has a semver class: an item removed or with a changed signature
is `major`, only added items is `minor`. For each removed or changed item, the diff lists
the other components that use it today (from the SCIP index). In JSON, each component
has `bump` and `users`.

    $ connor api diff
    crates/core: major: 1 added, 0 removed, 1 changed
      + core_lib Struct Extra: pub struct Extra
      ~ core_lib Function hello
          - pub fn hello() -> u8
          + pub fn hello() -> u16
          used by: crates/app
    1 component(s) changed; approve with `connor api snapshot`

`stability stable` (the default) or `stability unstable` in a component's `.connor.md`
sets how its changes are reported. A major change in a stable component is C0013, an
error. A minor change, or any change in an unstable component, is C0020, a warning: the
check passes, but the baseline still needs `connor api snapshot`.

When the change is intended, run `connor api snapshot` and commit `connor-api.json` with
the code change.

`connor api expose [<folder>…]` prints, for each component that other components use, the
item names they use today (the type for a method or field). Copy a line into the
component's `.connor.md` to start an `expose` list (C0019):

    $ connor api expose apps/backend/src/api
    apps/backend/src/api
      expose ApiBaseline, ApiHelpers, BASELINE_FILE, ComponentDrift

### HTTP wire compatibility

`connor-wire.json` at the repo root is a JSON Schema snapshot (draft 2020-12, one entry
in `$defs` per type) of the request and reply types of an HTTP API, read from TypeScript
type declarations such as the `ts-rs` files `cargo test` keeps in sync with the Rust
types. Connor reads the `export type X = …;` text only: no index, no repo code, so
`--wire` needs no trust. `x-connor.sources` (file globs, `*` in the file name only, inside
the repo) and `x-connor.requests` (name patterns of the request bodies, `*` = any text) are
kept in the file. A type a request body reaches is a request type, a type another type
reaches is a reply type, a type reached from both is `both` (`x-direction`).

    connor api snapshot --wire --wire-source 'apps/frontend/src/api/generated-*.ts' --wire-request '*Body'
    connor api snapshot --wire   # later: same sources and patterns
    connor api diff --wire       # changes since the snapshot; exits 0, 1 or 2 as api diff
    connor api diff --wire --format json

A change is breaking (`major`, `!`) when a client built against the snapshot can fail:

| On | Breaking | Additive (`minor`, `+`) |
|----|----------|-------------------------|
| a reply (the server writes, an old client reads) | a field removed, a field now optional or nullable, an enum value or tagged-union variant added | a field added, a field now required or not nullable, a value or variant removed |
| a request (an old client writes, the server reads) | a required field added, a field now required or not nullable, an enum value or variant removed | an optional field added, a field removed (the server ignores it), a field now optional or nullable, a value or variant added |

A changed type (`string` to `number`), a removed type, and a change to a `both` type that
breaks either side are breaking; an added type is additive. A tagged variant is matched
by its string literal field (`kind=write`). Without `--wire`, `connor api diff` adds the
wire changes after the component drift when `connor-wire.json` exists, and
`connor api snapshot` rewrites it too. In this repo the snapshot covers the `ts-rs` types
(`apps/frontend/src/api/generated-*.ts`), including every `*Body` request struct of
`apps/backend/src/routes` (query-string structs such as `*Query` are not in it yet).
Agents cannot write `connor-wire.json`: like `connor-api.json`, a write asks for approval
and a sandboxed command cannot change it.

### Rust semver (`cargo-semver-checks`)

`connor-api.json` compares declaration text, so it misses breaks the text does not show
(a lost auto trait such as `Send`, a field added to an exhaustive struct, a sealed trait)
and calls some compatible edits major. `connor api semver` asks
[`cargo-semver-checks`](https://github.com/obi1kenobi/cargo-semver-checks) instead:

    connor api semver                    # against the approved snapshot's commit
    connor api semver --baseline v0.3.0  # against any git ref
    connor api semver --format json
    connor check --semver                # the check, then the semver result
    connor check --semver --semver-baseline origin/master

- Baseline: by default the last commit that changed `connor-api.json` (the commit that
  approved the public API), so `api semver` and `api diff` compare with the same approval.
  `--baseline <ref>` (`--semver-baseline` in `check`) takes any commit instead. With no such
  commit the result is "not checked". Every library crate of the workspace is checked
  (`--workspace`) as if the next release were minor (`--release-type minor`), so each failed
  lint is a change that needs a major version.
- Trust and sandbox: the tool builds rustdoc for the current code and the baseline commit,
  which runs the repo's build scripts and proc macros. So it runs only in a trusted repo
  (see [Trust](#trust)) and through the agent's OS sandbox, like `--evidence` tests: the repo
  is read-only except `target`. In an untrusted repo the result is "not checked" and
  nothing runs.
- Tool lookup: `PATH`, then `$CARGO_HOME/bin` (`~/.cargo/bin`); never the repo. Connor
  never downloads it: a missing tool is "not checked" with
  `cargo install --locked cargo-semver-checks`.
- Exit codes: `api semver` exits 0 = no break, 1 = a break, 2 = not checked or the tool
  failed. `check --semver` exits 1 on a break or a finding, 2 when the semver result is
  not checked (or the check is unverified) and nothing failed, like a missing indexer.
  JSON adds `"semver": { "status": "checked" | "not_checked", … }`.

## Trust

`connor check` can run code from the repo: the toolchain its `rust-toolchain.toml` names
(for `rust-analyzer` and `cargo`) and the repo's `node_modules/.bin/scip-typescript`. So the
first run in a repo asks in the terminal. The answer is saved per user in
`~/.connor/trusted-repos.json`, once per repo; a git worktree shares the trust of its main
checkout.

Without trust, `connor check` builds no code index and exits 2. With no terminal there is
no prompt. For CI, pass `--trust` or set `CONNOR_TRUST_REPO=1`; do this only for repos you
trust (a pull request runs the code of its author).

The project's own code never runs, trusted or not: `rust-analyzer` indexes with build
scripts and proc macros turned off, and `rust-analyzer` and `cargo metadata` ignore a
`rustc` or `rustc` wrapper named in the repo's `.cargo/config.toml`. `scip-python` gets a
package list (`--environment`) that Connor writes from the `*.dist-info` folders
(`METADATA`, `RECORD`) of the virtual environments in the project folder (a folder with
`pyvenv.cfg`, such as `.venv`), read as files, so it starts no `python` or `pip`;
packages installed elsewhere are not named in the index. `scip-go` runs with `GOTOOLCHAIN=local` (a `toolchain`
line in `go.mod` cannot download and run another Go) and `CGO_ENABLED=0` (no C compiler,
no `#cgo` flags of the repo); `go list` may still download missing modules through your
`GOPROXY`, but runs none of their code. So code that a
`build.rs` or a proc macro generates is not in the index, and neither are references
inside derive attributes (such as clap's `#[arg(default_value_t = …)]`): a dependency
used only there is not seen. Measured on this repo (2026-11-10): the same findings and
the same component edges; 28 of 79,247 references fewer, all in clap attributes in
`apps/cli`. Declare such symbols with `generated <name>, … by "<what makes them>"` in the
owning component's `.connor.md` (see [components.md](components.md)): `flow` and `expose`
then accept them as claims that are not checked against code. Connor still reads nothing
under `target/`.

The Rust index is built per Cargo package: an edit re-indexes the edited package and the
local packages that depend on it, not the whole workspace. Connor gives `rust-analyzer` a
`rust-project.json` it generates from `cargo metadata` (in a temp folder), so in this mode
`rust-analyzer` runs no `cargo` for the project at all. Each package's index is cached in
`.connor-cache/scip/rust-crates/`. The result has the same symbols and references as one
`rust-analyzer scip .` run, which is still used for an untrusted repo, off Unix, or when
`cargo metadata` fails. On this repo an `apps/cli` edit took 15.5 s instead of 29 s for an
`apps/backend` edit and 43 s cold (2026-11-10, a heavily loaded machine).

## In CI

This repo runs `connor check` in `.github/workflows/ci.yml` (job `connor-check`) with
`CONNOR_TRUST_REPO=1`. The job:

1. installs the pinned toolchain and `rust-analyzer`;
2. runs `npm ci` in `apps/frontend` (for `scip-typescript`);
3. builds `connor` and runs it twice: once as JSON to annotate the pull request, once as text for the log.

```yaml
- run: cargo build -q -p connor-cli
- name: connor check
  run: |
    set +e
    ./target/debug/connor check --format json > check.json
    code=$?
    set -e
    # One annotation per finding on the PR diff; exit 2 (could not run) prints stderr.
    jq -r '.diagnostics[]? | "::error file=\(.file),line=\(.line // 1),title=\(.code)::\(.message)"' check.json || true
    ./target/debug/connor check || true
    exit $code
```

In another repo, use the action below, or install `connor` first
(`scripts/install.sh`) and use the same step.

### GitHub Action

The repo root has a composite action (`action.yml`). One step installs a pinned `connor`
release binary, checks its SHA-256, caches `.connor-cache`, and runs
`connor check --trust`:

```yaml
jobs:
  connor:
    runs-on: ubuntu-24.04
    permissions:
      contents: read
      security-events: write   # only for `sarif: true`
    steps:
      - uses: actions/checkout@v4
      # What the indexers need: rust-analyzer for Rust code, node_modules for TypeScript.
      - run: rustup component add rust-analyzer
      - run: npm ci
      - uses: aiman2039/connor@v0.1.0-alpha.1
        with:
          version: v0.1.0-alpha.1
          sarif: true
```

`@<ref>` picks the action (a tag or commit of this repository that has `action.yml`);
`version` picks the release whose binary is installed. They can differ.

| Input | Default | Meaning |
| --- | --- | --- |
| `version` | (required) | The release tag to install, for example `v0.1.0-alpha.1`. Not `latest`: a pinned tag only. |
| `sha256` | empty | The expected SHA-256 of `connor-<version>-<target>.tar.gz` for the runner's target. Empty: the archive is checked against the `.sha256` file of the same release. Set it to pin the binary itself (one value per target, so one runner type). |
| `args` | empty | More arguments for `connor check`: `--all`, `--new-since origin/main`, `--baseline connor-baseline.json`, `--fetch-tools`, `--skip-index typescript`. |
| `working-directory` | `.` | The repo root to check. |
| `cache` | `true` | Cache `<working-directory>/.connor-cache` with `actions/cache`. |
| `fetch-tools` | `true` | Run `connor tools install` before the check: fetch the pinned indexers the repo needs and the runner lacks, and cache `~/.connor/tools` per OS, architecture and Connor version. `false`: use only the runner's own indexers. |
| `sarif` | `false` | `true`: also run `connor check --format sarif` and upload it with `github/codeql-action/upload-sarif` (code scanning). The job needs `security-events: write`. |
| `sarif-category` | `connor` | The code scanning category. |
| `repository` | `aiman2039/connor` | Where the releases are. |
| `token` | the job token | A token that can read the releases of `repository`. |

Outputs: `exit-code` (0 no findings, 1 findings, 2 could not run or some code was not
indexed) and `sarif-file`. The job fails when the exit code is not 0; with `sarif: true`
the upload happens first, so the findings reach code scanning also when the job fails.

- Targets: Linux x86_64 and arm64, macOS arm64 and x86_64 (the release targets).
- The download uses `gh release download`, which GitHub-hosted runners have. A wrong
  digest stops the job before anything is unpacked or run.
- `--trust` is always passed: CI has no terminal for the trust prompt (see
  [Trust](#trust)). Run the action only on code you would run CI on.
- With `fetch-tools: true` (the default) the action fetches the pinned `rust-analyzer`,
  `scip-typescript`, `scip-python` or `scip-go` the repo needs (sha256-checked upstream
  builds; `scip-go` only when the runner has `go`). A TypeScript project still needs its
  `node_modules` (run `npm ci` before the action); without it the check exits 2 and the
  log names the fix (see
  [troubleshooting.md](troubleshooting.md#warning--not-found-its-components-are-not-indexed)).
- The cache key holds the commit, with a restore key per OS, architecture and Connor
  version. An older cache is safe: index files are named by a hash of their sources, so
  Connor reuses what still matches and rebuilds the rest.
- While this repository is private, another repository cannot use the action or read
  the releases with its job token: allow access to the action in this repository's
  Actions settings and pass a `token` that can read its releases.

`scripts/checks/action-steps.sh` tests the action's steps without GitHub (a fake `gh`
with a local release, a fake `connor`); CI runs it in the job `action`.

## Before you finish a change

    connor check            # must exit 0
    connor api diff         # when you changed a public Rust item

### A git hook

    connor hooks install                # pre-push (the default)
    connor hooks install --pre-commit   # before each commit instead
    connor hooks uninstall

`connor hooks install` writes a hook that runs `connor check` and refuses the push (or
commit) when the check finds a problem (exit 1) or cannot run (exit 2). The check prints
its findings. `CONNOR_SKIP_HOOK=1 git push` skips the hook and says so; `CONNOR_BIN` names
the `connor` binary when it is not on `PATH`. When `connor init` creates files, it prints the
install command; it does not install the hook.

- The hook goes where git looks for hooks (`git rev-parse --git-path hooks`): the shared
  `.git/hooks` of the main checkout, so every worktree uses it, or the `core.hooksPath`
  folder when that is set.
- The script has the marker line `# connor-hook v1`. A hook file without it is never
  replaced: `install` stops, leaves the file as it is, and prints the line to add to it by
  hand (`connor check </dev/null || exit 1`). `uninstall` removes only files with the
  marker.
- The repo must be trusted (see [Trust](#trust)): the hook runs `connor check`, which runs
  code from the repo.
- The default is `pre-push` because a full check is too slow for each commit: on this repo
  a warm check takes about 8 s (debug build, 46 components, 2026-11-10).

### Is the turn-end gate on?

The agent's turn-end gate is off when `CONNOR_TURN_GATE=off`, when the repo is not trusted,
or when the repo has no components. Connor shows this: `GET /api/health` and the thread
status (`/status`) have `turnGate: { on, reason }`; the web UI header shows
`Gate off: <reason>` (hover for what to do), and the `connor tui` status line shows
`gate off: <reason>`.
