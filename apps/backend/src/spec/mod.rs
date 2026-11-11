//! The spec DSL: a component's intent (allowed and forbidden dependencies, allows, flows).
//! Language-agnostic; paths are real folders, `folder.symbol` names a public symbol in that
//! folder. Types and signatures come from the code, never from here.
//!
//! The DSL lives in `.connor.md`, a Markdown file: free prose for humans and agents, plus
//! exactly one fenced block with the info string `connor`. Only that block is read; line
//! numbers are lines of the whole file.
//!
//! ````text
//! # CLI
//!
//! The `connor` binary.
//!
//! ```connor
//! # comment
//! component apps/cli
//! purpose "connor check and connor chat"
//! uses apps/backend, apps/backend/src/check
//! never apps/frontend
//! layer app
//! tag cli
//! expose CheckCommand, Phase
//! generated Phase::Gen by "a build script (build.rs)"
//! forbid unsafe, panic, blocking_in_async
//! stability unstable
//! uses crate:serde, crate:tokio
//! never npm:axios
//! effects none
//! allow C0004 apps/backend/src/llm reason "migration to v2" until 2027-01-31 issue #123
//! flow check
//!   apps/cli.CheckCommand::execute -> apps/backend/src/check.CheckHelpers::run
//!   apps/backend/src/check.CheckHelpers::run => apps/backend/src/check.CheckReport
//!   branch apps/backend/src/check.CheckHelpers::run ~> apps/backend/src/scip.ScipIndex::load within 3
//!   emits apps/backend/src/check.CheckReport
//! holds "A check run writes nothing"
//!   by apps/cli.tests::check_writes_nothing
//!   by apps/frontend/src/chart/claims.test.ts "draws no edge for a clean run"
//! unverified "Keeps the prompt prefix stable" reason "needs a provider recording"
//! machine run
//!   enum apps/cli.Phase
//!   table apps/cli.PHASE_TABLE
//!   initial idle
//!   terminal done
//!   idle -> done on finish
//! ```
//! ````

mod arrows;
mod compose;
mod diff;
mod editor;
mod edits;
mod expiry;
mod forbid;
mod holds;
mod icons;
mod layers;
mod machine;
mod machine_diff;
mod markdown;
mod mermaid;
mod migrate;
mod packages;
mod parser;
mod proposal;
mod vars;

use serde::Serialize;

pub use diff::SpecDiff;
pub use editor::SpecEditor;
pub use edits::SpecEdit;
pub use expiry::SpecDate;
pub use forbid::{Forbid, ForbidRule};
pub use holds::{MODEL_REASON, StatementPrompt, StatementProposal, StatementWriter};
pub use markdown::{SpecBlock, SpecMarkdown};
pub use mermaid::{MermaidHelpers, MermaidVerdicts};
pub use migrate::{MigrateHelpers, MigrateOutcome};
pub use packages::{EffectRef, EffectSet, EffectsDecl, PackageManager, PackageRef, PackageRules};
pub use parser::SpecParser;
pub use proposal::PurposeChange;

/// Stable ids of spec claims, the same in `connor check` and the Mermaid export.
pub struct ClaimIds;

impl ClaimIds {
    pub fn uses(component: &str, folder: &str) -> String {
        format!("{component}|uses|{folder}")
    }

    pub fn never(component: &str, folder: &str) -> String {
        format!("{component}|never|{folder}")
    }

    /// A `guard` line, by its text.
    pub fn guard(component: &str, guard: &Guard) -> String {
        format!("{component}|guard|{}", guard.text())
    }

    pub fn flow_step(component: &str, flow: &str, index: usize) -> String {
        format!("{component}|flow|{flow}|{index}")
    }

    /// A `holds` or `unverified` statement: keyed by a hash of its text, so it survives
    /// line moves and a change between `holds` and `unverified`.
    pub fn statement(component: &str, text: &str) -> String {
        let hash = crate::scope::ScopeHelpers::sha256_hex(text);
        format!("{component}|holds|{}", &hash[..12])
    }

    pub fn transition(component: &str, machine: &str, t: &Transition) -> String {
        format!(
            "{component}|machine|{machine}|{}|{}|{}",
            t.from, t.event, t.to
        )
    }

    /// One `expose` line, by the first name on it.
    pub fn expose(component: &str, line: &[Exposed]) -> String {
        let first = line.first().map_or("", |e| e.name.as_str());
        format!("{component}|expose|{first}")
    }

    /// One `forbid` rule.
    pub fn forbid(component: &str, rule: ForbidRule) -> String {
        format!("{component}|forbid|{}", rule.text())
    }

    /// `expose` names (in spec order), one slice per line.
    pub fn expose_lines(expose: &[Exposed]) -> Vec<&[Exposed]> {
        expose.chunk_by(|a, b| a.line == b.line).collect()
    }
}

/// File name of a component's spec, beside its `.connor.jsonc`.
pub const SPEC_FILE: &str = ".connor.md";

/// A parsed spec. Every item keeps its 1-based line for diagnostics.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecView"))]
pub struct Spec {
    pub component: String,
    pub purpose: Option<String>,
    pub uses: Vec<FolderRef>,
    pub never: Vec<FolderRef>,
    /// `expose <name>, …`: the only symbols other components may use. Empty: no limit.
    pub expose: Vec<Exposed>,
    /// `generated <name>, … by "<what makes them>"`: symbols a build script or a macro
    /// makes, so the index (built without them, #619) does not have them. `flow` and
    /// `expose` accept them as claims that are not checked against code.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, ts(as = "Option<Vec<Generated>>", optional))]
    pub generated: Vec<Generated>,
    /// `forbid unsafe, panic, index, blocking_in_async`: constructs the component's
    /// non-test Rust code must not have (C0035).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, ts(as = "Option<Vec<Forbid>>", optional))]
    pub forbids: Vec<Forbid>,
    pub allows: Vec<SpecAllow>,
    pub flows: Vec<Flow>,
    pub machines: Vec<Machine>,
    /// `machine` blocks with `compose`: machines checked together (C0017).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, ts(as = "Option<Vec<Composition>>", optional))]
    pub compositions: Vec<Composition>,
    /// False when the root spec says `acyclic off` (no C0015 findings).
    pub acyclic: bool,
    /// `stability stable|unstable`; stable when not written.
    pub stability: Stability,
    /// Third-party packages and effects.
    #[serde(skip_serializing_if = "PackageRules::is_empty")]
    #[cfg_attr(test, ts(as = "Option<PackageRules>", optional))]
    pub packages: PackageRules,
    /// `layer <name>`: the component's layer. Child components inherit it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub layer: Option<Named>,
    /// `tag <name>, …`: the component's tags. Child components inherit them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, ts(as = "Option<Vec<Named>>", optional))]
    pub tags: Vec<Named>,
    /// Root only, `layers app > service > domain`: the layers from top to bottom. A
    /// component may depend on its own layer and the layers below it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, ts(as = "Option<Vec<Named>>", optional))]
    pub layers: Vec<Named>,
    /// Root only, `tag ui never tag infra`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, ts(as = "Option<Vec<TagRule>>", optional))]
    pub tag_rules: Vec<TagRule>,
    /// Root only, `require <rule>`: opt-in rules for every component.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, ts(as = "Option<Vec<Required>>", optional))]
    pub requires: Vec<Required>,
    /// `require holds property|proof` (any component): each of its `holds` claims must
    /// reach at least this evidence tier (else C0040).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub holds_tier: Option<RequiredTier>,
    /// `entry <folder>.<symbol>`: entry points that are not HTTP routes (a CLI command, a
    /// job). With the root `require flows for entries`, a flow must start at each one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, ts(as = "Option<Vec<EntryPoint>>", optional))]
    pub entries: Vec<EntryPoint>,
    /// `guard <from> -> <sink> via <gate>`: must-pass-through invariants (#686).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, ts(as = "Option<Vec<Guard>>", optional))]
    pub guards: Vec<Guard>,
    /// `shared`: its line. Every component may use this one without a `uses` entry
    /// (no C0004); `never` and the layer rules still apply.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub shared: Option<usize>,
    /// `icon <name>`: the component's picture on the chart (a Lucide name from `icons::ICONS`).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub icon: Option<Named>,
    /// `holds "<text>"` statements with the tests that prove them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, ts(as = "Option<Vec<Holds>>", optional))]
    pub holds: Vec<Holds>,
    /// `unverified "<text>" reason "<why>"` statements: true, but nothing proves them yet.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, ts(as = "Option<Vec<Unverified>>", optional))]
    pub unverified: Vec<Unverified>,
}

/// `holds "<text>"` and its indented `by` lines: a behaviour of the component and the
/// tests that prove it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecHolds"))]
pub struct Holds {
    pub text: String,
    pub by: Vec<Evidence>,
    pub line: usize,
}

/// One `by` line of a `holds`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecEvidence"))]
pub struct Evidence {
    pub test: EvidenceTest,
    pub line: usize,
}

/// The test a `by` line names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecEvidenceTest"))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EvidenceTest {
    /// `by <folder>.<path::test>`: a Rust test function, named like a flow step symbol.
    Symbol { endpoint: Endpoint },
    /// `by <file> "<title>"`: a TypeScript (vitest) test, by file and title.
    Titled { file: String, title: String },
    /// `by kani <folder>.<harness>`: a Kani bounded model-checking harness
    /// (`#[kani::proof]`), run with `cargo kani --harness`.
    Kani { endpoint: Endpoint },
}

impl Evidence {
    /// As written after `by`.
    pub fn text(&self) -> String {
        match &self.test {
            EvidenceTest::Symbol { endpoint } => endpoint.text(),
            EvidenceTest::Titled { file, title } => format!("{file} {}", Quote::text(title)),
            EvidenceTest::Kani { endpoint } => format!("kani {}", endpoint.text()),
        }
    }
}

/// `unverified "<text>" reason "<why>"`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecUnverified"))]
pub struct Unverified {
    pub text: String,
    pub reason: String,
    pub line: usize,
}

/// Quoted DSL strings.
pub struct Quote;

impl Quote {
    /// `text` as a DSL string: `"…"` with `\"` and `\\` escaped.
    pub fn text(text: &str) -> String {
        format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
    }
}

/// `entry <folder>.<symbol>`: an entry point that is not an HTTP route.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecEntry"))]
pub struct EntryPoint {
    pub endpoint: Endpoint,
    pub line: usize,
}

/// `guard <from> -> <sink> via <gate>` (#686): every non-test call path from `from` to
/// `sink` passes through `gate`. Each end is a folder (every function in it) or a
/// `folder.symbol` (a function, or every method of a type).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecGuard"))]
pub struct Guard {
    pub from: Endpoint,
    pub sink: Endpoint,
    pub gate: Endpoint,
    pub line: usize,
}

impl Guard {
    /// As written in a spec, without the keyword: `a.f -> b.g via c.h`.
    pub fn text(&self) -> String {
        format!(
            "{} -> {} via {}",
            self.from.text(),
            self.sink.text(),
            self.gate.text()
        )
    }
}

/// One opt-in rule of the root spec.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecRequirement"))]
#[serde(rename_all = "snake_case")]
pub enum Requirement {
    /// `require allow until`: every `allow` needs an `until` date (else C0006).
    AllowUntil,
    /// `require reviewed`: an approved component whose code facts changed since the
    /// approval fails the check (C0028 instead of the warning C0027).
    Reviewed,
    /// `require flows for entries`: a flow step names each HTTP route handler and each
    /// `entry` (else C0033).
    FlowsForEntries,
    /// `require boundary`: every component but the root has a `never` line (else C0034).
    Boundary,
    /// `require layer`: every component but the root has a `layer`, its own or a parent's.
    Layer,
    /// `require expose`: every component that another component's `uses` names has an
    /// `expose` line.
    Expose,
    /// `require effects`: every component but the root has an `effects` line.
    Effects,
    /// `require holds`: every component but the root has a `holds` or `unverified` line.
    Holds,
}

impl Requirement {
    /// Every rule.
    pub const ALL: [Self; 8] = [
        Self::AllowUntil,
        Self::Reviewed,
        Self::FlowsForEntries,
        Self::Boundary,
        Self::Layer,
        Self::Expose,
        Self::Effects,
        Self::Holds,
    ];

    /// The rule as written after `require`.
    pub fn text(self) -> &'static str {
        match self {
            Self::AllowUntil => "allow until",
            Self::Reviewed => "reviewed",
            Self::FlowsForEntries => "flows for entries",
            Self::Boundary => "boundary",
            Self::Layer => "layer",
            Self::Expose => "expose",
            Self::Effects => "effects",
            Self::Holds => "holds",
        }
    }
}

/// The least evidence tier that `require holds <tier>` asks of a component's `holds`
/// claims. A higher tier is stricter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecHoldsTier"))]
#[serde(rename_all = "snake_case")]
pub enum HoldsTier {
    /// A test that uses a property-testing package, or a Kani proof.
    Property,
    /// A Kani proof (`by kani …`).
    Proof,
}

impl HoldsTier {
    /// The tier as written after `require holds`.
    pub fn text(self) -> &'static str {
        match self {
            Self::Property => "property",
            Self::Proof => "proof",
        }
    }
}

/// `require holds <tier>` and its line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecRequiredTier"))]
pub struct RequiredTier {
    pub tier: HoldsTier,
    pub line: usize,
}

/// `require <rule>` and its line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecRequired"))]
pub struct Required {
    pub rule: Requirement,
    pub line: usize,
}

/// How a public API change of the component is reported (C0013 or C0020).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecStability"))]
#[serde(rename_all = "snake_case")]
pub enum Stability {
    /// A breaking change (an item removed or changed) is C0013, an error.
    #[default]
    Stable,
    /// Every public API change is C0020, a warning.
    Unstable,
}

/// A name with its line: a layer or a tag.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecNamed"))]
pub struct Named {
    pub name: String,
    pub line: usize,
}

/// `tag <from> never tag <to>`: a component tagged `from` must not depend on one tagged `to`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecTagRule"))]
pub struct TagRule {
    pub from: String,
    pub to: String,
    pub line: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecFolderRef"))]
pub struct FolderRef {
    pub folder: String,
    pub line: usize,
    /// `never direct <folder>`: forbids only a direct dependency, not a chain.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(test, ts(as = "Option<bool>", optional))]
    pub direct: bool,
}

/// One `expose` name: a symbol of the component (`run`, `Type`, `Type::method`, `module`).
/// It also exposes the members of a type and the items of a module it names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecExposed"))]
pub struct Exposed {
    pub name: String,
    pub line: usize,
}

/// One `generated` name: a symbol of the component that a build script or a macro makes
/// (`function`, `Type`, `Type::method`). A type covers its members.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecGenerated"))]
pub struct Generated {
    pub name: String,
    /// What makes the symbol, as written after `by`.
    pub by: String,
    pub line: usize,
}

impl Generated {
    /// True when `name` (as a flow step or `expose` writes it) is this symbol or a member
    /// of it.
    pub fn covers(&self, name: &str) -> bool {
        name == self.name
            || name
                .strip_prefix(self.name.as_str())
                .is_some_and(|rest| rest.starts_with("::"))
    }

    /// Why a claim that rests on this symbol is not checked.
    pub fn why(&self, name: &str) -> String {
        format!(
            "`{name}` is declared `generated` (by {}): not in the index, so this is not verified against code",
            Quote::text(&self.by)
        )
    }
}

impl Spec {
    /// The `generated` line that covers `name`.
    pub fn generated_for(&self, name: &str) -> Option<&Generated> {
        self.generated.iter().find(|g| g.covers(name))
    }
}

/// `allow <code> <target> reason "<text>" [until YYYY-MM-DD] [issue #<n>]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SpecAllow {
    pub code: String,
    pub target: String,
    pub reason: String,
    /// Last day the allow covers its finding (UTC); after it, the allow is expired.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub until: Option<String>,
    /// The issue that tracks the end of the exception: `#123` or a link.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub issue: Option<String>,
    pub line: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecFlow"))]
pub struct Flow {
    pub name: String,
    pub line: usize,
    pub steps: Vec<FlowStep>,
    pub emits: Vec<FlowEmit>,
}

/// One step of a flow: `[branch] <from> -> <to>` (a call), `=>` (a type or value use) or
/// `~> <to> [within <n>]` (a chain of calls).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecFlowStep"))]
pub struct FlowStep {
    pub from: Endpoint,
    pub to: Endpoint,
    pub kind: StepKind,
    /// `branch`: the step leaves an earlier point of the flow, not the previous step.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(test, ts(as = "Option<bool>", optional))]
    pub branch: bool,
    /// `within <n>` of a `~>` step; `None` means [`FlowStep::DEFAULT_HOPS`].
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub within: Option<usize>,
    pub line: usize,
}

impl FlowStep {
    /// Most calls a `~>` step may take without `within`.
    pub const DEFAULT_HOPS: usize = 4;
    /// Largest `within` a `~>` step accepts.
    pub const MAX_HOPS: usize = 8;

    /// Most calls (or uses) between the two ends: 1 for `->` and `=>`.
    pub fn max_hops(&self) -> usize {
        match self.kind {
            StepKind::Reach => self.within.unwrap_or(Self::DEFAULT_HOPS),
            StepKind::Call | StepKind::TypeUse => 1,
        }
    }

    /// The step as written: `a.f ~> b.g within 3`.
    pub fn text(&self) -> String {
        let within = self
            .within
            .map_or(String::new(), |n| format!(" within {n}"));
        format!(
            "{} {} {}{within}",
            self.from.text(),
            self.kind.arrow(),
            self.to.text()
        )
    }
}

/// What a step claims.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecStepKind"))]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    /// `->`: `from` calls `to` directly.
    Call,
    /// `=>`: `from` uses the type or value `to`.
    TypeUse,
    /// `~>`: `from` reaches `to` through a chain of calls (at most `within`).
    Reach,
}

impl StepKind {
    /// The arrow as written in a spec.
    pub fn arrow(self) -> &'static str {
        match self {
            Self::Call => "->",
            Self::TypeUse => "=>",
            Self::Reach => "~>",
        }
    }
}

/// `emits <folder>.<symbol>`: the flow produces this symbol.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecFlowEmit"))]
pub struct FlowEmit {
    pub event: Endpoint,
    pub line: usize,
}

/// A `machine` block: one state machine, compared with its enum and transition table in
/// the code and searched exhaustively (dead ends, unreachable states, invariant breaks).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecMachine"))]
pub struct Machine {
    pub name: String,
    pub line: usize,
    /// The code enum; states are its variants in snake_case.
    pub states_enum: Endpoint,
    /// The code table of `(From, Event, To)` entries.
    pub table: Endpoint,
    pub initial: String,
    pub terminal: Vec<String>,
    pub transitions: Vec<Transition>,
    pub invariants: Vec<Invariant>,
    /// `var <name> <min>..<max> [= <initial>]`: bounded integers that guards read and
    /// updates write.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, ts(as = "Option<Vec<MachineVar>>", optional))]
    pub vars: Vec<MachineVar>,
}

/// `var <name> <min>..<max> [= <initial>]`: an integer from `min` to `max`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecMachineVar"))]
pub struct MachineVar {
    pub name: String,
    pub min: i32,
    pub max: i32,
    pub initial: i32,
    pub line: usize,
}

/// `<from> -> <to> on <event> [<guard>] / <updates>`; the guard and the updates are
/// optional.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecTransition"))]
pub struct Transition {
    pub from: String,
    pub to: String,
    pub event: String,
    pub line: usize,
    /// `[<var> <op> <n> and …]`: the transition can happen only when every test is true
    /// (on the values before it).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, ts(as = "Option<Vec<VarTest>>", optional))]
    pub guard: Vec<VarTest>,
    /// `/ <var> = | += | -= <n>, …`: applied together when the transition happens.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, ts(as = "Option<Vec<VarUpdate>>", optional))]
    pub updates: Vec<VarUpdate>,
}

/// `<var> <op> <n>`: a test of a machine variable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecVarTest"))]
pub struct VarTest {
    pub var: String,
    pub op: CompareOp,
    pub value: i32,
}

/// `==`, `!=`, `<`, `<=`, `>`, `>=`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecCompareOp"))]
#[serde(rename_all = "snake_case")]
pub enum CompareOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// `<var> = <n>`, `<var> += <n>` or `<var> -= <n>`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecVarUpdate"))]
pub struct VarUpdate {
    pub var: String,
    pub op: UpdateOp,
    pub value: i32,
}

/// `=`, `+=`, `-=`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecUpdateOp"))]
#[serde(rename_all = "snake_case")]
pub enum UpdateOp {
    Set,
    Add,
    Sub,
}

/// `invariant <from> -> <to> via <state>`: every path passes through `state`.
/// `invariant never <from> -> <to>`: no path exists (`via` is `None`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecInvariant"))]
pub struct Invariant {
    pub from: String,
    pub to: String,
    pub via: Option<String>,
    pub line: usize,
}

/// A `machine` block with `compose`: machines that run side by side and take a shared
/// event together (each machine that knows the event must take it at once). `connor check`
/// model-checks its `always` and `eventually` properties with stateright (C0017).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecComposition"))]
pub struct Composition {
    pub name: String,
    pub line: usize,
    pub machines: Vec<MachineRef>,
    pub properties: Vec<StateProperty>,
    /// `bound <n>`: the most states the check visits; [`Composition::DEFAULT_BOUND`] when
    /// not written.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub bound: Option<usize>,
}

/// `compose` names: `<machine>` in the same component or `<folder>.<machine>`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecMachineRef"))]
pub struct MachineRef {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub folder: Option<String>,
    pub name: String,
}

/// `always <expr>` or `eventually <expr>`. The expression is `or` of `and` of atoms
/// `[not] <machine>.<state>`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecStateProperty"))]
pub struct StateProperty {
    pub kind: PropertyKind,
    /// The expression as written.
    pub text: String,
    /// True when one of the groups has every atom true.
    pub any: Vec<Vec<StateAtom>>,
    pub line: usize,
}

/// `always`: every reachable state. `eventually`: every run that stops passes a state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecPropertyKind"))]
#[serde(rename_all = "snake_case")]
pub enum PropertyKind {
    Always,
    Eventually,
}

/// `[not] <machine>.<state>`: the machine is (not) in the state. With `test`,
/// `[not] <machine>.<var> <op> <n>`: `state` is the variable and the test is on its value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecStateAtom"))]
pub struct StateAtom {
    pub machine: String,
    pub state: String,
    pub negated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub test: Option<VarTest>,
}

/// `folder` or `folder.symbol` (root: `.` or `.symbol`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecEndpoint"))]
pub struct Endpoint {
    pub folder: String,
    pub symbol: Option<String>,
}

impl Endpoint {
    /// As written in a spec: `folder`, `folder.symbol`, or `.symbol` at the root.
    pub fn text(&self) -> String {
        match &self.symbol {
            Some(symbol) if self.folder == "." => format!(".{symbol}"),
            Some(symbol) => format!("{}.{symbol}", self.folder),
            None => self.folder.clone(),
        }
    }
}

/// A parse or validation error at a 1-based line and column.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SpecError {
    pub line: usize,
    pub column: usize,
    pub message: String,
}
