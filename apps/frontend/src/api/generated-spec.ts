// Generated from the Rust API types by `CONNOR_UPDATE_CONTRACTS=1 cargo test -p connor-backend contract`.
// Do not edit: `cargo test` fails when this file is stale.

/**
 * A parsed spec. Every item keeps its 1-based line for diagnostics.
 */
export type SpecView = { component: string, purpose: string | null, uses: Array<SpecFolderRef>, never: Array<SpecFolderRef>, 
/**
 * `expose <name>, …`: the only symbols other components may use. Empty: no limit.
 */
expose: Array<SpecExposed>, 
/**
 * `generated <name>, … by "<what makes them>"`: symbols a build script or a macro
 * makes, so the index (built without them, #619) does not have them. `flow` and
 * `expose` accept them as claims that are not checked against code.
 */
generated?: Array<SpecGenerated>, 
/**
 * `forbid unsafe, panic, index, blocking_in_async`: constructs the component's
 * non-test Rust code must not have (C0035).
 */
forbids?: Array<SpecForbid>, allows: Array<SpecAllow>, flows: Array<SpecFlow>, machines: Array<SpecMachine>, 
/**
 * `machine` blocks with `compose`: machines checked together (C0017).
 */
compositions?: Array<SpecComposition>, 
/**
 * False when the root spec says `acyclic off` (no C0015 findings).
 */
acyclic: boolean, 
/**
 * `stability stable|unstable`; stable when not written.
 */
stability: SpecStability, 
/**
 * Third-party packages and effects.
 */
packages?: PackageRules, 
/**
 * `layer <name>`: the component's layer. Child components inherit it.
 */
layer?: SpecNamed, 
/**
 * `tag <name>, …`: the component's tags. Child components inherit them.
 */
tags?: Array<SpecNamed>, 
/**
 * Root only, `layers app > service > domain`: the layers from top to bottom. A
 * component may depend on its own layer and the layers below it.
 */
layers?: Array<SpecNamed>, 
/**
 * Root only, `tag ui never tag infra`.
 */
tag_rules?: Array<SpecTagRule>, 
/**
 * Root only, `require <rule>`: opt-in rules for every component.
 */
requires?: Array<SpecRequired>, 
/**
 * `require holds property|proof` (any component): each of its `holds` claims must
 * reach at least this evidence tier (else C0040).
 */
holds_tier?: SpecRequiredTier, 
/**
 * `entry <folder>.<symbol>`: entry points that are not HTTP routes (a CLI command, a
 * job). With the root `require flows for entries`, a flow must start at each one.
 */
entries?: Array<SpecEntry>, 
/**
 * `guard <from> -> <sink> via <gate>`: must-pass-through invariants (#686).
 */
guards?: Array<SpecGuard>, 
/**
 * `shared`: its line. Every component may use this one without a `uses` entry
 * (no C0004); `never` and the layer rules still apply.
 */
shared?: number, 
/**
 * `icon <name>`: the component's picture on the chart (a Lucide name from `icons::ICONS`).
 */
icon?: SpecNamed, 
/**
 * `holds "<text>"` statements with the tests that prove them.
 */
holds?: Array<SpecHolds>, 
/**
 * `unverified "<text>" reason "<why>"` statements: true, but nothing proves them yet.
 */
unverified?: Array<SpecUnverified>, };

/**
 * `holds "<text>"` and its indented `by` lines: a behaviour of the component and the
 * tests that prove it.
 */
export type SpecHolds = { text: string, by: Array<SpecEvidence>, line: number, };

/**
 * One `by` line of a `holds`.
 */
export type SpecEvidence = { test: SpecEvidenceTest, line: number, };

/**
 * The test a `by` line names.
 */
export type SpecEvidenceTest = { "kind": "symbol", endpoint: SpecEndpoint, } | { "kind": "titled", file: string, title: string, } | { "kind": "kani", endpoint: SpecEndpoint, };

/**
 * `unverified "<text>" reason "<why>"`.
 */
export type SpecUnverified = { text: string, reason: string, line: number, };

/**
 * `entry <folder>.<symbol>`: an entry point that is not an HTTP route.
 */
export type SpecEntry = { endpoint: SpecEndpoint, line: number, };

/**
 * `guard <from> -> <sink> via <gate>` (#686): every non-test call path from `from` to
 * `sink` passes through `gate`. Each end is a folder (every function in it) or a
 * `folder.symbol` (a function, or every method of a type).
 */
export type SpecGuard = { from: SpecEndpoint, sink: SpecEndpoint, gate: SpecEndpoint, line: number, };

/**
 * One opt-in rule of the root spec.
 */
export type SpecRequirement = "allow_until" | "reviewed" | "flows_for_entries" | "boundary" | "layer" | "expose" | "effects" | "holds";

/**
 * `require <rule>` and its line.
 */
export type SpecRequired = { rule: SpecRequirement, line: number, };

/**
 * `require holds <tier>` and its line.
 */
export type SpecRequiredTier = { tier: SpecHoldsTier, line: number, };

/**
 * The least evidence tier that `require holds <tier>` asks of a component's `holds`
 * claims. A higher tier is stricter.
 */
export type SpecHoldsTier = "property" | "proof";

/**
 * How a public API change of the component is reported (C0013 or C0020).
 */
export type SpecStability = "stable" | "unstable";

/**
 * A name with its line: a layer or a tag.
 */
export type SpecNamed = { name: string, line: number, };

/**
 * `tag <from> never tag <to>`: a component tagged `from` must not depend on one tagged `to`.
 */
export type SpecTagRule = { from: string, to: string, line: number, };

export type SpecFolderRef = { folder: string, line: number, 
/**
 * `never direct <folder>`: forbids only a direct dependency, not a chain.
 */
direct?: boolean, };

/**
 * One `expose` name: a symbol of the component (`run`, `Type`, `Type::method`, `module`).
 * It also exposes the members of a type and the items of a module it names.
 */
export type SpecExposed = { name: string, line: number, };

/**
 * One `generated` name: a symbol of the component that a build script or a macro makes
 * (`function`, `Type`, `Type::method`). A type covers its members.
 */
export type SpecGenerated = { name: string, 
/**
 * What makes the symbol, as written after `by`.
 */
by: string, line: number, };

/**
 * One rule of a `forbid` line, with its line.
 */
export type SpecForbid = { rule: SpecForbidRule, line: number, };

/**
 * One rule of a `forbid` line.
 */
export type SpecForbidRule = "unsafe" | "panic" | "index" | "blocking_in_async";

/**
 * `allow <code> <target> reason "<text>" [until YYYY-MM-DD] [issue #<n>]`.
 */
export type SpecAllow = { code: string, target: string, reason: string, 
/**
 * Last day the allow covers its finding (UTC); after it, the allow is expired.
 */
until?: string, 
/**
 * The issue that tracks the end of the exception: `#123` or a link.
 */
issue?: string, line: number, };

export type SpecFlow = { name: string, line: number, steps: Array<SpecFlowStep>, emits: Array<SpecFlowEmit>, };

/**
 * One step of a flow: `[branch] <from> -> <to>` (a call), `=>` (a type or value use) or
 * `~> <to> [within <n>]` (a chain of calls).
 */
export type SpecFlowStep = { from: SpecEndpoint, to: SpecEndpoint, kind: SpecStepKind, 
/**
 * `branch`: the step leaves an earlier point of the flow, not the previous step.
 */
branch?: boolean, 
/**
 * `within <n>` of a `~>` step; `None` means [`FlowStep::DEFAULT_HOPS`].
 */
within?: number, line: number, };

/**
 * What a step claims.
 */
export type SpecStepKind = "call" | "type_use" | "reach";

/**
 * `emits <folder>.<symbol>`: the flow produces this symbol.
 */
export type SpecFlowEmit = { event: SpecEndpoint, line: number, };

/**
 * A `machine` block: one state machine, compared with its enum and transition table in
 * the code and searched exhaustively (dead ends, unreachable states, invariant breaks).
 */
export type SpecMachine = { name: string, line: number, 
/**
 * The code enum; states are its variants in snake_case.
 */
states_enum: SpecEndpoint, 
/**
 * The code table of `(From, Event, To)` entries.
 */
table: SpecEndpoint, initial: string, terminal: Array<string>, transitions: Array<SpecTransition>, invariants: Array<SpecInvariant>, 
/**
 * `var <name> <min>..<max> [= <initial>]`: bounded integers that guards read and
 * updates write.
 */
vars?: Array<SpecMachineVar>, };

/**
 * `<from> -> <to> on <event> [<guard>] / <updates>`; the guard and the updates are
 * optional.
 */
export type SpecTransition = { from: string, to: string, event: string, line: number, 
/**
 * `[<var> <op> <n> and …]`: the transition can happen only when every test is true
 * (on the values before it).
 */
guard?: Array<SpecVarTest>, 
/**
 * `/ <var> = | += | -= <n>, …`: applied together when the transition happens.
 */
updates?: Array<SpecVarUpdate>, };

/**
 * `var <name> <min>..<max> [= <initial>]`: an integer from `min` to `max`.
 */
export type SpecMachineVar = { name: string, min: number, max: number, initial: number, line: number, };

/**
 * `<var> <op> <n>`: a test of a machine variable.
 */
export type SpecVarTest = { var: string, op: SpecCompareOp, value: number, };

/**
 * `==`, `!=`, `<`, `<=`, `>`, `>=`.
 */
export type SpecCompareOp = "eq" | "ne" | "lt" | "le" | "gt" | "ge";

/**
 * `<var> = <n>`, `<var> += <n>` or `<var> -= <n>`.
 */
export type SpecVarUpdate = { var: string, op: SpecUpdateOp, value: number, };

/**
 * `=`, `+=`, `-=`.
 */
export type SpecUpdateOp = "set" | "add" | "sub";

/**
 * `invariant <from> -> <to> via <state>`: every path passes through `state`.
 * `invariant never <from> -> <to>`: no path exists (`via` is `None`).
 */
export type SpecInvariant = { from: string, to: string, via: string | null, line: number, };

/**
 * A `machine` block with `compose`: machines that run side by side and take a shared
 * event together (each machine that knows the event must take it at once). `connor check`
 * model-checks its `always` and `eventually` properties with stateright (C0017).
 */
export type SpecComposition = { name: string, line: number, machines: Array<SpecMachineRef>, properties: Array<SpecStateProperty>, 
/**
 * `bound <n>`: the most states the check visits; [`Composition::DEFAULT_BOUND`] when
 * not written.
 */
bound?: number, };

/**
 * `compose` names: `<machine>` in the same component or `<folder>.<machine>`.
 */
export type SpecMachineRef = { folder?: string, name: string, };

/**
 * `always <expr>` or `eventually <expr>`. The expression is `or` of `and` of atoms
 * `[not] <machine>.<state>`.
 */
export type SpecStateProperty = { kind: SpecPropertyKind, 
/**
 * The expression as written.
 */
text: string, 
/**
 * True when one of the groups has every atom true.
 */
any: Array<Array<SpecStateAtom>>, line: number, };

/**
 * `always`: every reachable state. `eventually`: every run that stops passes a state.
 */
export type SpecPropertyKind = "always" | "eventually";

/**
 * `[not] <machine>.<state>`: the machine is (not) in the state. With `test`,
 * `[not] <machine>.<var> <op> <n>`: `state` is the variable and the test is on its value.
 */
export type SpecStateAtom = { machine: string, state: string, negated: boolean, test?: SpecVarTest, };

/**
 * `folder` or `folder.symbol` (root: `.` or `.symbol`).
 */
export type SpecEndpoint = { folder: string, symbol: string | null, };

/**
 * Where a third-party package comes from.
 */
export type PackageManager = "crate" | "npm" | "pypi" | "go";

/**
 * `crate:<name>[::<module>…]`, `npm:<name>`, `pypi:<name>` or `go:<path>`.
 */
export type PackageRef = { manager: PackageManager, name: string, 
/**
 * Module path inside the package (`crate:std::fs` -> `["fs"]`); empty for all of it.
 */
path?: Array<string>, line: number, };

/**
 * `effect <name> = <package>, …`: a named set of packages (root spec only).
 */
export type EffectSet = { name: string, members: Array<PackageRef>, line: number, };

/**
 * `effects none` (empty `allowed`) or `effects net, fs`: the only effects the component's
 * own code may have.
 */
export type EffectsDecl = { allowed: Array<string>, line: number, 
/**
 * `effects transitive …`: the functions the component's code calls, in any component,
 * count too (#687).
 */
transitive?: boolean, };

/**
 * One name in `never effect <name>, …` or `never transitive effect <name>, …`.
 */
export type EffectRef = { name: string, line: number, 
/**
 * `never transitive effect`: a chain of non-test calls into another component that has
 * the effect counts too (#687).
 */
transitive?: boolean, };

/**
 * All third-party rules of one spec.
 */
export type PackageRules = { 
/**
 * `uses crate:…` / `uses npm:…`: once a component lists one package of a kind, every
 * package of that kind it depends on must be listed.
 */
uses: Array<PackageRef>, 
/**
 * `never crate:…` / `never npm:…`.
 */
never: Array<PackageRef>, 
/**
 * `effect <name> = …` (root spec only).
 */
effect_sets: Array<EffectSet>, effects: EffectsDecl | null, never_effects: Array<EffectRef>, };

/**
 * Statements waiting for the user: the exact lines a write would add to a spec, with the
 * approval text an agent's spec write shows. Nothing is written until accepted.
 */
export type StatementProposal = { 
/**
 * The component folder.
 */
folder: string, 
/**
 * The repo-relative `.connor.md` the lines go into.
 */
path: string, 
/**
 * The statements to send back to accept them.
 */
statements: Array<string>, 
/**
 * The exact lines added to the block.
 */
lines: Array<string>, 
/**
 * Why it needs approval and what it tightens or weakens.
 */
reason: string, 
/**
 * A new `purpose` (the summary line) the model proposed; send `new` back to accept it.
 */
purpose: PurposeChange | null, };

/**
 * The summary a model proposed, with the one there now.
 */
export type PurposeChange = { 
/**
 * The summary now; `None` when there is none.
 */
old: string | null, new: string, 
/**
 * The repo-relative file it goes into: the `purpose` of `.connor.md`, or `oneLiner`
 * of `.connor.jsonc` when the folder has no spec.
 */
file: string, };

/**
 * One rule edit of a component's spec.
 */
export type SpecEdit = { "kind": "add_uses", target: string, } | { "kind": "remove_uses", target: string, } | { "kind": "add_never", target: string, } | { "kind": "remove_never", target: string, } | { "kind": "set_layer", layer: string | null, } | { "kind": "add_tag", tag: string, } | { "kind": "remove_tag", tag: string, } | { "kind": "add_expose", name: string, } | { "kind": "remove_expose", name: string, } | { "kind": "set_effects", effects: Array<string>, } | { "kind": "add_allow", code: string, target: string, reason: string, until?: string, } | { "kind": "remove_allow", code: string, target: string, } | { "kind": "to_unverified", text: string, reason: string, } | { "kind": "to_holds", text: string, by: Array<string>, };
