// Generated from the Rust API types by `CONNOR_UPDATE_CONTRACTS=1 cargo test -p connor-backend contract`.
// Do not edit: `cargo test` fails when this file is stale.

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
export type ClaimKind = "uses" | "never" | "expose" | "flow_step" | "transition" | "guard" | "holds" | "unverified" | "forbid";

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
 * The evidence tier of a `holds` claim.
 */
export type EvidenceTier = "example" | "property" | "proof";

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
export type CheckCode = "C0001" | "C0002" | "C0003" | "C0004" | "C0005" | "C0006" | "C0007" | "C0008" | "C0009" | "C0010" | "C0011" | "C0012" | "C0013" | "C0014" | "C0015" | "C0016" | "C0017" | "C0018" | "C0019" | "C0020" | "C0021" | "C0022" | "C0023" | "C0024" | "C0025" | "C0026" | "C0027" | "C0028" | "C0029" | "C0030" | "C0031" | "C0032" | "C0033" | "C0034" | "C0035" | "C0036" | "C0037" | "C0038" | "C0039" | "C0040";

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
direct?: boolean, 
/**
 * A `holds` claim whose every `by` line names a usable test: how strong its strongest
 * test is (`example`, `property`, `proof`). Absent on other claims.
 */
tier?: EvidenceTier, };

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
 * How many of the `total` items each component owns (a component rule counts 1 for
 * the component itself), so a chart card can show its own coverage.
 */
totals: { [key in string]: number }, 
/**
 * The entry points or components the rule does not cover, sorted.
 */
gaps: Array<CoverageGap>, };

/**
 * The coverage of one check run, rule by rule (`flows for entries` only when the flow
 * stage ran).
 */
export type CheckCoverage = { rules: Array<CoverageRule>, };
