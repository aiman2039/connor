// Generated from the Rust API types by `CONNOR_UPDATE_CONTRACTS=1 cargo test -p connor-backend contract`.
// Do not edit: `cargo test` fails when this file is stale.

/**
 * Whether a human accepted a component's description. Stored in `.connor.jsonc`.
 */
export type ComponentStatus = "draft" | "approved";

/**
 * How a component's description relates to the current code facts.
 */
export type Freshness = { "state": "unreviewed" } | { "state": "fresh" } | { "state": "stale", reason: string, };

export type FlowNode = { id: string, slug: string, folder: string, parent: string | null, title: string, oneLiner: string, paragraph: string, spec: Array<string>, hasAgentsMd: boolean, hasConnorFile: boolean, 
/**
 * `status` from `.connor.jsonc`; `draft` when absent.
 */
status: ComponentStatus, 
/**
 * The description against the current code facts (components mode).
 */
freshness: Freshness, x: number, y: number, 
/**
 * `folder`, `file`, or a symbol kind such as `fn`, `struct`, `class`.
 */
kind: string, 
/**
 * 1-based line number for symbol nodes.
 */
line: number | null, 
/**
 * Detected language label for file nodes.
 */
language: string | null, 
/**
 * Direct entry count for folder nodes.
 */
childCount: number, 
/**
 * Line count for file nodes; summed line count for folder nodes.
 */
loc: number, 
/**
 * Signature text for symbol nodes (from SCIP or tree-sitter).
 */
signature: string | null, 
/**
 * True for entry points (HTTP routes, `main`, public APIs).
 */
entry: boolean, 
/**
 * Component role for filtering (`rust-crate`, `rust-module`, `ts-package`, `root`,
 * `folder`); set on component nodes only.
 */
role?: string, };

export type FlowEdge = { from: string, to: string, kind: string, label: string | null, evidence: string | null, inferred: boolean, 
/**
 * Type or signature that crosses this edge, when known.
 */
dataType: string | null, };

export type TraceResult = { from: string, 
/**
 * Node ids in deterministic breadth-first visit order.
 */
order: Array<string>, nodes: Array<FlowNode>, edges: Array<FlowEdge>, };

export type HeatReport = { 
/**
 * Human-readable range, e.g. `HEAD~10..working tree`.
 */
range: string, 
/**
 * Changed-file count per component folder (only components with changes).
 */
components: Record<string, number>, };

export type GraphDiff = { base: string, baseCommit: string, 
/**
 * Component folders.
 */
addedNodes: Array<string>, removedNodes: Array<string>, 
/**
 * `[from, to]` declared dependencies (`uses` / `declaredDeps`).
 */
addedEdges: Array<[string, string]>, removedEdges: Array<[string, string]>, };

/**
 * One index of the current graph plus its background state.
 */
export type LiveIndexStatus = { 
/**
 * The sources changed after this index was built; the graph uses the old index.
 */
stale: boolean, 
/**
 * The watcher runs this indexer now.
 */
rebuilding: boolean, 
/**
 * Why the last background rebuild of this indexer failed; cleared by a success.
 */
lastError: string | null, 
/**
 * `rust` or `ts <project>`.
 */
indexer: string, 
/**
 * Cache key: changes only when this indexer's inputs change.
 */
key: string, 
/**
 * Wall time to get the index (run the indexer or read the cache, then decode).
 */
builtMs: number, 
/**
 * True when the index came from the cache without running the indexer.
 */
fromCache: boolean, };

/**
 * How one index of a [`super::ScipGraph`] was obtained.
 */
export type IndexStatus = { 
/**
 * `rust` or `ts <project>`.
 */
indexer: string, 
/**
 * Cache key: changes only when this indexer's inputs change.
 */
key: string, 
/**
 * Wall time to get the index (run the indexer or read the cache, then decode).
 */
builtMs: number, 
/**
 * True when the index came from the cache without running the indexer.
 */
fromCache: boolean, };

export type GraphApiResponse = { version: number, mode: string, commit: string, workspaceRoot: string, nodes: Array<FlowNode>, edges: Array<FlowEdge>, source: string, warning?: string, 
/**
 * Components mode: declared `uses` edges (see `VersionedGraph::declared`).
 */
declared?: Array<FlowEdge>, 
/**
 * How each SCIP index behind the graph was obtained; empty when the mode uses none.
 */
index: Array<LiveIndexStatus>, 
/**
 * Components mode: what the graph was built from; `/api/check` has the same fields.
 */
snapshot?: CheckSnapshot, };

/**
 * What one list of claims was computed from.
 */
export type CheckSnapshot = { 
/**
 * HEAD; empty outside a git repo.
 */
head: string, 
/**
 * Uncommitted changes exist.
 */
dirty: boolean, 
/**
 * Hash of the uncommitted changes (`git status` and `git diff HEAD`).
 */
changes: string, 
/**
 * Hash over every `.connor.jsonc` and `.connor.md`.
 */
specs: string, 
/**
 * Fingerprint of the indexed sources; empty when no index was loaded.
 */
index: string, 
/**
 * One id over the fields above: two lists with one id read the same state.
 */
id: string, };

/**
 * What a claim states.
 */
export type ClaimKind = "uses" | "never" | "expose" | "flow_step" | "transition" | "holds" | "unverified";

/**
 * One reference of a witness path: `from` calls or uses `to` at `file:line`.
 */
export type WitnessHop = { 
/**
 * Node id of the enclosing function; `None` for code outside a function.
 */
from: string | null, 
/**
 * `Type::method` of `from`.
 */
fromName: string | null, 
/**
 * The component that owns the reference.
 */
fromFolder: string | null, 
/**
 * Node id of the called or used symbol.
 */
to: string, toName: string, toFolder: string | null, 
/**
 * Workspace-relative file of the reference.
 */
file: string, 
/**
 * 1-based line of the reference.
 */
line: number, };

/**
 * How the `holds` evidence of one check run stands (`GET /api/check` `evidence`).
 */
export type EvidenceSummary = { 
/**
 * Statements whose every test passed at the current code (run now or cached).
 */
passed: number, 
/**
 * Statements with a test that failed in this run (C0032).
 */
failed: number, 
/**
 * Statements with no result at the current code: evidence not run, or stale.
 */
notRun: number, };

/**
 * The findings of one check run on one commit.
 */
export type HistoryEntry = { 
/**
 * When the run was saved (Unix ms).
 */
atMs: number, 
/**
 * The run saw uncommitted changes, so it may not match the commit.
 */
dirty: boolean, 
/**
 * The index fingerprint of the run.
 */
index: string, 
/**
 * Findings with a component (errors and warnings, after `allow`).
 */
total: number, 
/**
 * Component folder -> findings; components with none are left out.
 */
components: Record<string, number>, };

/**
 * One commit of the trend, oldest first in [`FindingsTrend::commits`].
 */
export type TrendCommit = { sha: string, subject: string, 
/**
 * Commit time (Unix seconds).
 */
time: number, 
/**
 * The saved run, when a full check ran on this commit.
 */
entry: HistoryEntry | null, };

export type FindingsTrend = { commits: Array<TrendCommit>, };

/**
 * Stable rule codes. A diagnostic fails the check unless allowed; [`Code::is_warning`]
 * codes are reported and do not fail it.
 */
export type CheckCode = "C0001" | "C0002" | "C0003" | "C0004" | "C0005" | "C0006" | "C0007" | "C0008" | "C0009" | "C0010" | "C0011" | "C0012" | "C0013" | "C0014" | "C0015" | "C0016" | "C0017" | "C0018" | "C0019" | "C0020" | "C0021" | "C0022" | "C0023" | "C0024" | "C0025" | "C0026" | "C0027" | "C0028" | "C0029" | "C0030" | "C0031" | "C0032" | "C0033" | "C0034";

/**
 * One finding. Field order defines the sort order: file, line, code, message.
 */
export type CheckDiagnostic = { 
/**
 * Repo-relative path, `/`-separated.
 */
file: string, 
/**
 * 1-based line, when known.
 */
line: number | null, code: CheckCode, message: string, help: string | null, 
/**
 * Component whose `.connor.jsonc` may hold an `allow` for this finding.
 */
component: string | null, 
/**
 * What the finding is about, matched against `allow.target`.
 */
target: string | null, 
/**
 * The stage that reports the finding (1 to 4).
 */
stage: number, };

/**
 * The single verdict of a claim.
 */
export type ClaimVerdict = { "state": "proven" } | { "state": "violated" } | { "state": "open" } | { "state": "excepted", reason: string, until?: string, issue?: string, } | { "state": "unchecked", why: string, };

/**
 * One claim of a component's spec, with its verdict.
 */
export type CheckClaim = { 
/**
 * Stable across runs: component, kind and a key that does not depend on lines.
 */
id: string, component: string, kind: ClaimKind, file: string, line: number | null, 
/**
 * The source folder of the claim (`uses`/`never`: the component; a step: its `from`).
 */
from: string, 
/**
 * The target folder.
 */
to: string, 
/**
 * Short text for one line: `uses apps/backend`, `check: a.f -> b.g`.
 */
label: string, 
/**
 * The flow or machine name.
 */
group?: string, verdict: ClaimVerdict, 
/**
 * Evidence (a code reference) or the finding's message.
 */
detail?: string, 
/**
 * A proven claim's backing references, in order: for a flow step one for `->` and
 * `=>`, the shortest chain of calls for `~>`; for a `uses` the smallest reference; for
 * an `expose` line one use per name from another component. For an `expose` line with
 * hidden uses (C0019), those uses.
 */
witness?: Array<WitnessHop>, 
/**
 * A `never direct` claim: only direct dependencies count, not chains.
 */
direct?: boolean, };

/**
 * A finding that an `allow` covers, for what it does not show as a claim
 * (an allowed undeclared dependency has no `uses` claim).
 */
export type CheckException = { code: CheckCode, component: string, target: string, reason: string, 
/**
 * The last day the `allow` covers the finding.
 */
until?: string, 
/**
 * The issue that tracks the end of the exception.
 */
issue?: string, file: string, line: number | null, };

/**
 * One real dependency inside a cycle, with its first evidence.
 */
export type CycleEdge = { from: string, to: string, file: string, line: number | null, via: string, };

/**
 * A set of components that depend on each other. `members` and `edges` are sorted.
 */
export type CheckCycle = { 
/**
 * `cycle-<8 hex>`, stable while the members stay the same. The `allow` target.
 */
id: string, members: Array<string>, edges: Array<CycleEdge>, };

/**
 * One entry point or component a coverage rule does not cover.
 */
export type CoverageGap = { 
/**
 * Where to look: the route's file, the `entry` line's spec, or the component's spec.
 */
file: string, line: number | null, 
/**
 * The component an `allow` for the gap goes into.
 */
component: string, 
/**
 * The `allow` target: the handler symbol (`Type::method`) or the rule.
 */
target: string, 
/**
 * In words: `GET /api/check -> run_check`, `entry apps/cli.Run::run`, or the component.
 */
label: string, 
/**
 * The coverage baseline records this gap, so it is not a finding.
 */
baselined: boolean, };

/**
 * One coverage rule: how many entry points or components the specs cover.
 */
export type CoverageRule = { 
/**
 * As written after `require`: `flows for entries`, `boundary`, ….
 */
rule: string, 
/**
 * The root spec has the `require` line, so a gap not in the baseline is a finding.
 */
required: boolean, covered: number, total: number, 
/**
 * The entry points or components the rule does not cover, sorted.
 */
gaps: Array<CoverageGap>, };

/**
 * The coverage of one check run, rule by rule (`flows for entries` only when the flow
 * stage ran).
 */
export type CheckCoverage = { rules: Array<CoverageRule>, };

/**
 * The declared dependencies of one component, from its spec or `.connor.jsonc`.
 */
export type ComponentIntent = { component: string, 
/**
 * The file the intent comes from: `.connor.md`, else `.connor.jsonc`.
 */
file: string, uses: Array<string>, never: Array<string>, };

/**
 * `connor check` for the chart overlays: findings, each component's declared intent,
 * the parsed specs, and the claims with their verdicts.
 */
export type CheckResponse = { diagnostics: Array<CheckDiagnostic>, intents: Array<ComponentIntent>, specs: Array<SpecView>, cycles: Array<CheckCycle>, evidence: EvidenceSummary, claims: Array<CheckClaim>, exceptions: Array<CheckException>, snapshot: CheckSnapshot, coverage: CheckCoverage, index: Array<LiveIndexStatus>, 
/**
 * Set by `?component=` or `?scope=`: the component whose findings the reply keeps.
 */
component?: string, };

/**
 * A parsed spec. Every item keeps its 1-based line for diagnostics.
 */
export type SpecView = { component: string, purpose: string | null, uses: Array<SpecFolderRef>, never: Array<SpecFolderRef>, 
/**
 * `expose <name>, …`: the only symbols other components may use. Empty: no limit.
 */
expose: Array<SpecExposed>, allows: Array<SpecAllow>, flows: Array<SpecFlow>, machines: Array<SpecMachine>, 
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
 * `entry <folder>.<symbol>`: entry points that are not HTTP routes (a CLI command, a
 * job). With the root `require flows for entries`, a flow must start at each one.
 */
entries?: Array<SpecEntry>, 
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
export type SpecEvidenceTest = { "kind": "symbol", endpoint: SpecEndpoint, } | { "kind": "titled", file: string, title: string, };

/**
 * `unverified "<text>" reason "<why>"`.
 */
export type SpecUnverified = { text: string, reason: string, line: number, };

/**
 * `entry <folder>.<symbol>`: an entry point that is not an HTTP route.
 */
export type SpecEntry = { endpoint: SpecEndpoint, line: number, };

/**
 * One opt-in rule of the root spec.
 */
export type SpecRequirement = "allow_until" | "reviewed" | "flows_for_entries" | "boundary" | "layer" | "expose" | "effects" | "holds";

/**
 * `require <rule>` and its line.
 */
export type SpecRequired = { rule: SpecRequirement, line: number, };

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
table: SpecEndpoint, initial: string, terminal: Array<string>, transitions: Array<SpecTransition>, invariants: Array<SpecInvariant>, };

/**
 * `<from> -> <to> on <event>`.
 */
export type SpecTransition = { from: string, to: string, event: string, line: number, };

/**
 * `invariant <from> -> <to> via <state>`: every path passes through `state`.
 * `invariant never <from> -> <to>`: no path exists (`via` is `None`).
 */
export type SpecInvariant = { from: string, to: string, via: string | null, line: number, };

/**
 * `folder` or `folder.symbol` (root: `.` or `.symbol`).
 */
export type SpecEndpoint = { folder: string, symbol: string | null, };

/**
 * Where a third-party package comes from.
 */
export type PackageManager = "crate" | "npm";

/**
 * `crate:<name>[::<module>…]` or `npm:<name>`.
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
export type EffectsDecl = { allowed: Array<string>, line: number, };

/**
 * One name in `never effect <name>, …`.
 */
export type EffectRef = { name: string, line: number, };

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
 * `GET /api/check/explain/{code}`: the page of `connor check --explain <code>`.
 */
export type CodeExplanation = { 
/**
 * The code in upper case, e.g. `C0004`.
 */
code: string, 
/**
 * The full explanation page.
 */
text: string, };

/**
 * Calls observed from one component into another.
 */
export type RuntimeEdge = { from: string, to: string, 
/**
 * Observed calls (span starts and events across the boundary).
 */
count: number, 
/**
 * Up to five span names that crossed the boundary, first seen first.
 */
examples: Array<string>, };

/**
 * Result of one trace import.
 */
export type RuntimeReport = { 
/**
 * Sorted by `from`, then `to`.
 */
edges: Array<RuntimeEdge>, 
/**
 * Records whose location maps to no component.
 */
unmapped: number, 
/**
 * JSON records read.
 */
records: number, 
/**
 * Lines that are not a JSON object (skipped).
 */
skipped: number, };

/**
 * Where a review item is.
 */
export type ItemState = { "kind": "open" } | { "kind": "drafted", answer: string, revised: boolean, } | { "kind": "locked", answer: string, };

/**
 * One decision for the user.
 */
export type ReviewItem = { id: string, title: string, prompt: string, options: Array<string>, state: ItemState, comments: Array<string>, expandedDetail: string | null, targetFiles: Array<string>, };

/**
 * A staged answer targets a file outside the thread's scope; nothing was saved.
 */
export type BlockedTarget = { targetPath: string, activeScope: string, reason: string, };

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

export type UsageLogEntry = { id: string, timestampMs: number, model: string, source: string, scopeFolder: string, inputTokens: number, outputTokens: number, cachedTokens: number, 
/**
 * True when the token counts are estimates: no model answered this request.
 */
estimated: boolean, injectedAgentsFiles: Array<string>, compiledSystemPrompt: string, };

/**
 * Something only the user can allow.
 */
export type Approval = { "kind": "write", path: string, reason: string, } | { "kind": "command", argv: Array<string>, } | { "kind": "unsandboxed", argv: Array<string>, output: string, } | { "kind": "mcp", server: string, tool: string, input: unknown, } | { "kind": "turn_gate", 
/**
 * New findings in the touched components, or why the gate could not verify.
 */
reason: string, };

export type TodoStatus = "pending" | "in_progress" | "done";

export type TodoItem = { text: string, status: TodoStatus, };

export type Provider = "openai" | "anthropic" | "openrouter";

export type Usage = { input_tokens: number, output_tokens: number, cache_read_tokens: number, cache_write_tokens: number, };

/**
 * A provider and a model id of that provider.
 */
export type ModelChoice = { provider: Provider, model: string, };

/**
 * One entry of `GET /api/agent/models`.
 */
export type AgentModelOption = { provider: Provider, model: string, label: string, };

/**
 * `GET /api/agent/models`: what a thread can run on.
 */
export type AgentModels = { 
/**
 * The server's model (`CONNOR_PROVIDER` / `CONNOR_MODEL`); `None` when it has no key.
 */
default: ModelChoice | null, 
/**
 * Curated models of each provider with a key, plus the default. Any other model id of
 * those providers is accepted too.
 */
available: Array<AgentModelOption>, 
/**
 * Providers with a key, in display order.
 */
providers: Array<Provider>, 
/**
 * CLI provider instances (`~/.connor/providers.jsonc`) with their status. A thread
 * moves to one with provider `cli:<id>`; its new session gets the history handoff.
 */
instances: Array<InstanceStatus>, 
/**
 * `model.*` keys that the managed settings lock: a choice with another value is
 * refused.
 */
locks: Array<SettingLock>, };

/**
 * Whether an instance can start now, and why not (`connor providers`).
 */
export type InstanceStatus = { id: string, driver: InstanceDriver, displayName: string, available: boolean, 
/**
 * Why the instance is unavailable.
 */
reason: string | null, 
/**
 * The adapter that would run.
 */
adapter: string | null, 
/**
 * The account's config folder.
 */
configDir: string, };

/**
 * How an instance runs.
 */
export type InstanceDriver = "claude-cli" | "codex-cli";

export type AgentWorktree = { 
/**
 * Repo-relative folder, `.connor-state/worktrees/<id>`.
 */
path: string, 
/**
 * `connor/<id>`. Connor never merges it: `git merge connor/<id>` or open a pull request.
 */
branch: string, 
/**
 * The commit the branch started from.
 */
base: string, 
/**
 * `false` after removal; the next run restores it from the branch.
 */
exists: boolean, 
/**
 * Its `scripts.setup` ran and failed (the thread notice has the output).
 */
setupFailed: boolean, };

export type ThreadStatus = { threadId: string, goal: string, scope: string, provider: string, model: string, 
/**
 * The effort the thread runs with; `None` when the provider has no effort setting.
 */
effort: string | null, 
/**
 * `true` when the thread chose its effort (`/effort`); `false` = the default.
 */
effortSet: boolean, 
/**
 * The variable to set when the provider has no key; `None` = the key is set.
 */
missingKey: string | null, worktree: StatusWorktree | null, 
/**
 * Tokens the last model call used (input incl. cache + output).
 */
contextTokens: number, 
/**
 * Every model call of the thread, summed.
 */
usage: Usage, 
/**
 * The estimated cost of `usage` (price table and its date in `cost.price_source`).
 */
cost: CostEstimate, 
/**
 * Compaction starts above this many context tokens; `0` = never automatically.
 */
compactAtTokens: number, 
/**
 * `seatbelt`, `bubblewrap` or `none`.
 */
sandbox: string, mcp: Array<McpServerState>, 
/**
 * Whether the turn-end gate runs in the thread's root, and why not.
 */
turnGate: TurnGateView, 
/**
 * Problems found while reading the status (e.g. a `.connor.jsonc` that cannot be read).
 */
notes: Array<string>, 
/**
 * The run phase as last saved, and the transition that led to it.
 */
run: RunPhaseView, };

/**
 * The estimated cost of some token use.
 */
export type CostEstimate = { 
/**
 * `false` = the provider reports no token counts (a CLI instance): tokens are n/a.
 */
tokensReported: boolean, 
/**
 * Estimated cost in millionths of a US dollar; `None` = n/a (no token counts, or no
 * price for the model).
 */
microUsd: number | null, 
/**
 * Where the price comes from (`built-in 2026-11-10` or a settings file); `None` = no
 * price.
 */
priceSource: string | null, };

/**
 * US dollars per million tokens.
 */
export type ModelPrice = { input: number, output: number, 
/**
 * Cached input read; absent = the input price.
 */
cacheRead?: number | null, 
/**
 * Input written to the cache; absent = the input price.
 */
cacheWrite?: number | null, };

/**
 * One row of the price table.
 */
export type PriceRow = { model: string, price: ModelPrice, 
/**
 * `built-in 2026-11-10`, or the settings file that set it.
 */
source: string, };

/**
 * One provider instance and model.
 */
export type InstanceUsage = { 
/**
 * `anthropic`, `openai`, `openrouter`, or `cli:<id>`.
 */
instance: string, model: string, threads: number, 
/**
 * Summed tokens; `None` = the instance reports no token counts (n/a).
 */
usage: Usage | null, cost: CostEstimate, };

/**
 * Usage per instance, most expensive first, with the price table it used.
 */
export type UsageReport = { 
/**
 * The day of the built-in prices.
 */
pricesAsOf: string, instances: Array<InstanceUsage>, 
/**
 * The sum of the estimates that have a price, in millionths of a US dollar.
 */
totalMicroUsd: number, 
/**
 * Threads with tokens but no estimate (a CLI instance, or a model without a price).
 */
unpricedThreads: number, prices: Array<PriceRow>, };

/**
 * Where a thread stands (its attention state), for thread lists.
 */
export type ThreadRunStatus = "working" | "blocked" | "idle" | "done" | "error";

/**
 * One thread's attention state (`GET /api/agent/attention`, `thread.attention_changed`).
 */
export type ThreadAttention = { id: string, status: ThreadRunStatus, 
/**
 * The title, else the goal, else the first message; `None` = an empty thread.
 */
label: string | null, 
/**
 * The thread this one was forked or delegated from.
 */
parent: string | null, 
/**
 * Last activity, in ms.
 */
last_ms: number, };

/**
 * `GET /api/agent/attention`: the threads that are not idle, blocked first, and the
 * count per state. Archived threads are left out.
 */
export type AttentionReport = { threads: Array<ThreadAttention>, blocked: number, error: number, done: number, working: number, };

/**
 * `CONNOR_NOTIFY`: unset, `on` or `all` = every kind; `off` = none (quiet mode); else a
 * comma list of kinds, `blocked` (waits for an approval) and `done` (a run finished or
 * failed). `CONNOR_NOTIFY_OS=on` (or the setting `notify.os`) adds macOS notifications
 * from `connor serve`.
 */
export type NotifySettings = { blocked: boolean, done: boolean, 
/**
 * `connor serve` also shows a macOS notification (through `osascript`).
 */
os: boolean, };

/**
 * A key that the managed file locks, for a UI that offers other values.
 */
export type SettingLock = { key: string, value: string, 
/**
 * `locked by managed settings (<file>)`.
 */
reason: string, };

export type StatusWorktree = { 
/**
 * Repo-relative folder.
 */
path: string, branch: string, };

/**
 * The phase of a thread's run for the frontends: the thread status and the run stream.
 */
export type RunPhaseView = { 
/**
 * The `enum` endpoint of the spec machine the phase belongs to ([`RUN_PHASE_ENUM`]).
 */
machine: string, phase: RunPhase, 
/**
 * The transition that led to `phase`; `None` before the first one.
 */
last: RunTransition | null, };

/**
 * One taken transition, as the thread log keeps it.
 */
export type RunTransition = { from: RunPhase, event: RunEvent, to: RunPhase, };

/**
 * Where a run is. At rest a thread is `Idle` (nothing pending) or `Paused`.
 */
export type RunPhase = "idle" | "calling_model" | "running_tools" | "paused" | "ended";

/**
 * What moves a run from one phase to another.
 */
export type RunEvent = "send" | "command" | "hook_block" | "tool_use" | "end_turn" | "turn_end_block" | "model_error" | "cancel" | "step_limit" | "results" | "needs_approval" | "decision" | "command_done" | "gate_override" | "interrupted";

/**
 * The gate state in the health and status replies: `turnGate: { on, reason }`.
 */
export type TurnGateView = { on: boolean, 
/**
 * Why the gate is off; `None` when it is on.
 */
reason: string | null, };

/**
 * One configured MCP server of a thread.
 */
export type McpServerState = { name: string, 
/**
 * Program and arguments from `.connor.jsonc`.
 */
command: Array<string>, 
/**
 * The `tools` allowlist from `.connor.jsonc`; `None` = all tools.
 */
allowed?: Array<string>, } & ({ "state": "running", 
/**
 * The tools it gives to the model (after the `tools` allowlist).
 */
tools: Array<string>, } | { "state": "starting" } | { "state": "stopped" } | { "state": "failed", 
/**
 * Why: the start error with the end of its stderr.
 */
error: string, });

/**
 * Whether a configured MCP server runs for a thread.
 */
export type McpState = { "state": "running", 
/**
 * The tools it gives to the model (after the `tools` allowlist).
 */
tools: Array<string>, } | { "state": "starting" } | { "state": "stopped" } | { "state": "failed", 
/**
 * Why: the start error with the end of its stderr.
 */
error: string, };

/**
 * Where a request stands, with the facts only that state has. On disk the fields sit
 * beside `status`; files written before `at_ms` existed load with `at_ms` = 0.
 */
export type RequestState = { "status": "open" } | { "status": "accepted", 
/**
 * The thread opened from the request.
 */
thread_id: string, at_ms: number, } | { "status": "dismissed", at_ms: number, };

export type ChangeRequest = { id: string, created_ms: number, 
/**
 * The thread that filed the request.
 */
from_thread: string, 
/**
 * That thread's scope when it filed the request.
 */
from_scope: string, 
/**
 * Repo-relative component folder (it has a `.connor.jsonc`).
 */
component: string, title: string, details: string, } & ({ "status": "open" } | { "status": "accepted", 
/**
 * The thread opened from the request.
 */
thread_id: string, at_ms: number, } | { "status": "dismissed", at_ms: number, });

/**
 * What a thread changed against its base commit.
 */
export type WorktreeDiff = { branch: string, base: string, 
/**
 * Repo-relative paths: committed, uncommitted and untracked changes.
 */
files: Array<string>, 
/**
 * Unified diff text.
 */
diff: string, 
/**
 * The diff was cut at the size limit.
 */
truncated: boolean, 
/**
 * Files with uncommitted changes in the worktree (untracked files count).
 */
uncommitted: number, };

/**
 * A GitHub issue or pull request.
 */
export type ForgeLink = { 
/**
 * `owner/repo`, or `{owner}/{repo}` for the repo of the checkout (gh fills it in).
 */
repo: string, number: number, title: string, url: string, 
/**
 * Pull request only: the branch on GitHub that the thread pushes to.
 */
headRef?: string | null, };

/**
 * What a thread is linked to on GitHub.
 */
export type ThreadForge = { 
/**
 * The issue the thread started from.
 */
issue?: ForgeLink | null, 
/**
 * The thread's pull request: the one it started from or the one it opened.
 */
pr?: ForgeLink | null, };

/**
 * A drafted pull request; the user edits it and confirms before anything is pushed.
 */
export type PrDraft = { title: string, body: string, 
/**
 * The branch on GitHub to push to.
 */
branch: string, 
/**
 * The branch the pull request goes into.
 */
base: string, 
/**
 * Files with uncommitted changes in the worktree; creating needs `commit`.
 */
uncommitted: number, 
/**
 * Commits on the thread's branch since it started.
 */
commits: Array<string>, files: Array<string>, 
/**
 * The thread has a pull request already: confirming only pushes to it.
 */
existing: ForgeLink | null, };

/**
 * One check run of the pull request's head commit.
 */
export type PrCheck = { id: number, name: string, 
/**
 * `queued`, `in_progress` or `completed`.
 */
status: string, 
/**
 * When completed: `success`, `failure`, `neutral`, `cancelled`, `skipped`,
 * `timed_out` or `action_required`.
 */
conclusion: string | null, url: string | null, 
/**
 * Completed with `failure`, `timed_out`, `cancelled` or `action_required`.
 */
failed: boolean, };

/**
 * A review comment thread whose last word is not the author's: it waits for an answer.
 */
export type PrComment = { id: number, author: string, path: string | null, line: number | null, 
/**
 * The first comment of the thread.
 */
body: string, 
/**
 * Later comments in the thread.
 */
replies: number, url: string, };

/**
 * The checks panel of a thread with a pull request.
 */
export type PrPanel = { pr: ForgeLink, 
/**
 * `open`, `closed` or `merged`.
 */
state: string, draft: boolean, checks: Array<PrCheck>, comments: Array<PrComment>, 
/**
 * What stops a merge: failed checks, comments waiting for an answer, open todos,
 * merge conflicts.
 */
blockers: Array<string>, };

/**
 * Where a run action is.
 */
export type RunActionState = "idle" | "running" | "stopping" | "exited" | "failed" | "stopped";

/**
 * One `scripts.run.<name>` action of a worktree.
 */
export type RunActionView = { name: string, 
/**
 * The command as written in `.connor.jsonc`.
 */
command: string, state: RunActionState, 
/**
 * Exit code after it ended; `None` while it runs or after a signal.
 */
exitCode: number | null, 
/**
 * The last 64 KB of stdout and stderr, in the order they came.
 */
output: string, };

/**
 * One custom command file.
 */
export type CustomCommand = { 
/**
 * The file stem, without the `/`.
 */
name: string, 
/**
 * One line for popups and `/help`; empty when the file gives none.
 */
description: string, 
/**
 * What to type after the name (`<file> [focus]`); shown in usage lines.
 */
argumentHint: string | null, 
/**
 * `provider/model`: the thread switches to it before the prompt is sent.
 */
model: string | null, 
/**
 * Repo-relative component folder to run in; a different scope starts a new thread.
 */
scope: string | null, 
/**
 * The prompt template (the file without its frontmatter).
 */
template: string, 
/**
 * Repo-relative path of the file.
 */
source: string, };

/**
 * A file's first bytes for the Inspector.
 */
export type FilePreview = { path: string, 
/**
 * SHA-256 of the whole file; send it back when saving to detect conflicts.
 */
sha: string, size: number, binary: boolean, truncated: boolean, text: string, };

/**
 * A finding the edit adds or removes.
 */
export type PreviewFinding = { code: string, component: string | null, target: string | null, message: string, };

/**
 * The check before and after the edit.
 */
export type SpecPreview = { 
/**
 * Findings now.
 */
before: number, 
/**
 * Findings with the edit applied.
 */
after: number, added: Array<PreviewFinding>, removed: Array<PreviewFinding>, };

/**
 * `POST /api/spec/propose`: the reviewed diff. Nothing is written.
 */
export type SpecProposal = { component: string, 
/**
 * Repo-relative `.connor.md`.
 */
file: string, 
/**
 * SHA-256 of the file now; `apply` refuses when the file changed since.
 */
base: string, 
/**
 * Unified diff of the file.
 */
diff: string, 
/**
 * The rules the edit makes stricter and looser, in words (`SpecDiff`).
 */
tightens: Array<string>, weakens: Array<string>, preview: SpecPreview, };

/**
 * `POST /api/spec/apply`.
 */
export type SpecApplied = { file: string, 
/**
 * SHA-256 of the written file.
 */
sha: string, };
