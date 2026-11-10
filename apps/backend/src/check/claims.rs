//! The claims list: one verdict per spec claim (`uses`, `never`, `expose` line, flow step,
//! machine transition, `forbid` rule, `holds` and `unverified` statement), from one snapshot. `connor check`,
//! the chart, Mermaid and the TUI read it.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;

use super::allow::{AllowHelpers, AllowNote};
use super::components::{Component, ComponentHelpers};
use super::deps::Edge;
use super::diagnostic::{Code, Diagnostic, Stage};
use super::evidence::{StatementClaims, StatementInput};
use crate::scope::{GitHelpers, ScopeHelpers};
use crate::spec::{ClaimIds, Exposed, Flow, FlowStep, Forbid, ForbidRule, Machine, SPEC_FILE};

/// What a claim states.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ClaimKind {
    /// `uses <folder>`.
    Uses,
    /// `never <folder>`.
    Never,
    /// One `expose <name>, …` line.
    Expose,
    /// One step of a `flow`.
    FlowStep,
    /// One transition of a `machine`.
    Transition,
    /// A `holds` statement and the tests that prove it.
    Holds,
    /// An `unverified` statement: nothing proves it yet, and the spec says why.
    Unverified,
    /// One `forbid` rule (`unsafe`, `panic`, `index`, `blocking_in_async`).
    Forbid,
}

/// The single verdict of a claim.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "ClaimVerdict"))]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Verdict {
    /// The code matches the claim.
    Proven,
    /// The code or the spec contradicts the claim.
    Violated,
    /// Nothing in the code backs the claim (it is declared but not built).
    Open,
    /// An `allow` covers the finding of this claim (`until`: its last day, `issue`: the
    /// issue that tracks it).
    Excepted {
        reason: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[cfg_attr(test, ts(optional))]
        until: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[cfg_attr(test, ts(optional))]
        issue: Option<String>,
    },
    /// The claim could not be checked.
    Unchecked { why: String },
}

impl Verdict {
    /// The verdict's name, as written in the JSON and the docs.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Proven => "proven",
            Self::Violated => "violated",
            Self::Open => "open",
            Self::Excepted { .. } => "excepted",
            Self::Unchecked { .. } => "unchecked",
        }
    }
}

/// One claim of a component's spec, with its verdict.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "CheckClaim"))]
#[serde(rename_all = "camelCase")]
pub struct Claim {
    /// Stable across runs: component, kind and a key that does not depend on lines.
    pub id: String,
    pub component: String,
    pub kind: ClaimKind,
    pub file: String,
    pub line: Option<usize>,
    /// The source folder of the claim (`uses`/`never`: the component; a step: its `from`).
    pub from: String,
    /// The target folder.
    pub to: String,
    /// Short text for one line: `uses apps/backend`, `check: a.f -> b.g`.
    pub label: String,
    /// The flow or machine name.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub group: Option<String>,
    pub verdict: Verdict,
    /// Evidence (a code reference) or the finding's message.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub detail: Option<String>,
    /// A proven claim's backing references, in order: for a flow step one for `->` and
    /// `=>`, the shortest chain of calls for `~>`; for a `uses` the smallest reference; for
    /// an `expose` line one use per name from another component. For an `expose` line with
    /// hidden uses (C0019), those uses.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, ts(as = "Option<Vec<WitnessHop>>", optional))]
    pub witness: Vec<WitnessHop>,
    /// A `never direct` claim: only direct dependencies count, not chains.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(test, ts(as = "Option<bool>", optional))]
    pub direct: bool,
}

/// One reference of a witness path: `from` calls or uses `to` at `file:line`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct WitnessHop {
    /// Node id of the enclosing function; `None` for code outside a function.
    pub from: Option<String>,
    /// `Type::method` of `from`.
    pub from_name: Option<String>,
    /// The component that owns the reference.
    pub from_folder: Option<String>,
    /// Node id of the called or used symbol.
    pub to: String,
    pub to_name: String,
    pub to_folder: Option<String>,
    /// Workspace-relative file of the reference.
    pub file: String,
    /// 1-based line of the reference.
    pub line: u32,
}

/// Witness paths by flow-step and `expose` claim id.
pub(super) type Witnesses = BTreeMap<String, Vec<WitnessHop>>;

/// A finding that an `allow` covers, for what it does not show as a claim
/// (an allowed undeclared dependency has no `uses` claim).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "CheckException"))]
#[serde(rename_all = "camelCase")]
pub struct Exception {
    pub code: Code,
    pub component: String,
    pub target: String,
    pub reason: String,
    /// The last day the `allow` covers the finding.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub until: Option<String>,
    /// The issue that tracks the end of the exception.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub issue: Option<String>,
    pub file: String,
    pub line: Option<usize>,
}

/// What one list of claims was computed from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "CheckSnapshot"))]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    /// HEAD; empty outside a git repo.
    pub head: String,
    /// Uncommitted changes exist.
    pub dirty: bool,
    /// Hash of the uncommitted changes (`git status` and `git diff HEAD`).
    pub changes: String,
    /// Hash over every `.connor.jsonc` and `.connor.md`.
    pub specs: String,
    /// Fingerprint of the indexed sources; empty when no index was loaded.
    pub index: String,
    /// One id over the fields above: two lists with one id read the same state.
    pub id: String,
}

/// The inputs of [`ClaimHelpers::build`].
pub(super) struct ClaimsInput<'a> {
    pub(super) components: &'a [Component],
    pub(super) raw: &'a [Diagnostic],
    /// The real edges, when the dependency stage ran.
    pub(super) edges: Option<&'a [Edge]>,
    /// The stage the run stopped after, when later stages did not run.
    pub(super) stopped_at: Option<Stage>,
    /// Witness paths of the flow steps the code backs.
    pub(super) witnesses: &'a Witnesses,
    /// `YYYY-MM-DD`: an `allow` that ended before it excepts nothing.
    pub(super) today: &'a str,
}

pub(super) struct ClaimHelpers;

impl ClaimHelpers {
    /// `claims: 40 proven, 0 violated, 2 open, 1 excepted, 3 unchecked; holds: …`.
    pub(super) fn summary(claims: &[Claim]) -> String {
        let count = |state: &str| claims.iter().filter(|c| c.verdict.name() == state).count();
        let mut out = format!(
            "claims: {} proven, {} violated, {} open, {} excepted, {} unchecked",
            count("proven"),
            count("violated"),
            count("open"),
            count("excepted"),
            count("unchecked")
        );
        out.push_str(&StatementClaims::summary(claims));
        out
    }

    /// One claim per `uses`, `never`, `expose` line, flow step and machine transition, sorted by component
    /// and line, each with its single verdict.
    pub(super) fn build(input: &ClaimsInput<'_>) -> Vec<Claim> {
        let allows = AllowHelpers::reasons(input.components, input.today);
        let judge = Judge {
            input,
            allows: &allows,
        };
        let mut claims = Vec::new();
        for component in input.components {
            claims.extend(judge.dependency_claims(component));
            claims.extend(judge.spec_claims(component));
        }
        claims.sort_by(|a, b| {
            (&a.component, a.line, a.kind, &a.id).cmp(&(&b.component, b.line, b.kind, &b.id))
        });
        claims
    }

    /// A claim that rests on a `generated` name is a claim, not proof: a proven one is
    /// `unchecked`, with the reason.
    pub(super) fn mark_declared(claims: &mut [Claim], declared: &BTreeMap<String, String>) {
        for claim in claims.iter_mut() {
            if claim.verdict == Verdict::Proven
                && let Some(why) = declared.get(&claim.id)
            {
                claim.verdict = Verdict::Unchecked { why: why.clone() };
                claim.witness.clear();
            }
        }
    }

    /// Allowed raw findings, the ones with no claim of their own included.
    pub(super) fn exceptions(
        components: &[Component],
        raw: &[Diagnostic],
        today: &str,
    ) -> Vec<Exception> {
        let allows = AllowHelpers::reasons(components, today);
        let mut out = Vec::new();
        for finding in raw {
            let (Some(component), Some(target)) = (&finding.component, &finding.target) else {
                continue;
            };
            if let Some(note) = allows.get(&(component.clone(), finding.code, target.clone())) {
                out.push(Exception {
                    code: finding.code,
                    component: component.clone(),
                    target: target.clone(),
                    reason: note.reason.clone(),
                    until: note.until.clone(),
                    issue: note.issue.clone(),
                    file: finding.file.clone(),
                    line: finding.line,
                });
            }
        }
        out.sort_by(|a, b| {
            (&a.component, &a.target, a.code).cmp(&(&b.component, &b.target, b.code))
        });
        out
    }

    /// Fingerprint of what the claims were read from: HEAD, uncommitted changes, specs and
    /// index keys.
    pub(super) fn snapshot(
        workspace_root: &Path,
        components: &[Component],
        index: &str,
    ) -> Snapshot {
        let git = |args: &[&str]| -> String {
            GitHelpers::command(workspace_root)
                .args(args)
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                .unwrap_or_default()
        };
        let head = git(&["rev-parse", "HEAD"]).trim().to_string();
        let status = git(&["status", "--porcelain"]);
        let changes = if status.trim().is_empty() {
            String::new()
        } else {
            ScopeHelpers::sha256_hex(&format!("{status}\n{}", git(&["diff", "HEAD"])))
        };
        let specs = Self::specs_hash(workspace_root, components);
        let id = ScopeHelpers::sha256_hex(&format!("{head}|{changes}|{specs}|{index}"));
        Snapshot {
            dirty: !changes.is_empty(),
            head,
            changes,
            specs,
            index: index.to_string(),
            id,
        }
    }

    fn specs_hash(workspace_root: &Path, components: &[Component]) -> String {
        let mut text = String::new();
        for component in components {
            for name in [crate::scope::META_FILE, SPEC_FILE] {
                let file = ComponentHelpers::rel_file(&component.folder, name);
                text.push_str(&file);
                text.push('\0');
                text.push_str(
                    &std::fs::read_to_string(workspace_root.join(&file)).unwrap_or_default(),
                );
                text.push('\0');
            }
        }
        ScopeHelpers::sha256_hex(&text)
    }
}

/// Reads the raw findings and allows for one claim.
struct Judge<'a> {
    input: &'a ClaimsInput<'a>,
    allows: &'a BTreeMap<(String, Code, String), AllowNote>,
}

impl Judge<'_> {
    fn dependency_claims(&self, component: &Component) -> Vec<Claim> {
        let Some(intent) = component.intent() else {
            return Vec::new();
        };
        let folder = component.folder.as_str();
        let mut out = Vec::new();
        for dep in &intent.uses {
            out.push(self.uses_claim(folder, dep, &intent.file));
        }
        for dep in &intent.never {
            out.push(self.never_claim(folder, dep, &intent.file));
        }
        out
    }

    fn spec_claims(&self, component: &Component) -> Vec<Claim> {
        let Some(spec) = &component.spec else {
            return Vec::new();
        };
        let folder = component.folder.as_str();
        let file = ComponentHelpers::rel_file(folder, SPEC_FILE);
        let mut out = Vec::new();
        for (index, line) in ClaimIds::expose_lines(&spec.expose).into_iter().enumerate() {
            out.push(self.expose_claim(folder, &file, line, index == 0));
        }
        for flow in &spec.flows {
            for (index, step) in flow.steps.iter().enumerate() {
                out.push(self.step_claim(folder, &file, flow, step, index));
            }
        }
        for machine in &spec.machines {
            out.extend(self.transition_claims(folder, &file, machine));
        }
        for forbid in &spec.forbids {
            out.push(self.forbid_claim(folder, &file, forbid));
        }
        let statements = StatementInput::new(folder, &file, self.input);
        out.extend(StatementClaims::build(spec, &statements));
        out
    }

    /// `why` when the stage that decides the claim did not run.
    fn not_run(&self, stage: Stage) -> Option<String> {
        let last = self.input.stopped_at?;
        (stage > last).then(|| {
            format!(
                "stage {} ({}) did not run: an earlier stage has findings",
                stage.number(),
                stage.name()
            )
        })
    }

    /// Raw findings in `component` with one of `codes`, about `target`.
    fn findings<'b>(
        &'b self,
        component: &'b str,
        codes: &'b [Code],
        target: &'b str,
    ) -> impl Iterator<Item = &'b Diagnostic> {
        self.input.raw.iter().filter(move |d| {
            d.component.as_deref() == Some(component)
                && d.target.as_deref() == Some(target)
                && codes.contains(&d.code)
        })
    }

    fn allowed(&self, finding: &Diagnostic) -> Option<&AllowNote> {
        self.allows.get(&(
            finding.component.clone()?,
            finding.code,
            finding.target.clone()?,
        ))
    }

    /// A finding's verdict: excepted when an `allow` covers it, else `fallback`.
    fn judged(&self, finding: &Diagnostic, fallback: Verdict) -> (Verdict, Option<String>) {
        let verdict = match self.allowed(finding) {
            Some(note) => Verdict::Excepted {
                reason: note.reason.clone(),
                until: note.until.clone(),
                issue: note.issue.clone(),
            },
            None => fallback,
        };
        (verdict, Some(finding.message.clone()))
    }

    fn uses_claim(&self, folder: &str, dep: &super::components::Declared, file: &str) -> Claim {
        let target = dep.folder.as_str();
        let mut witness = Vec::new();
        let (verdict, detail) = if let Some(finding) =
            self.findings(folder, &[Code::C0003], target).next()
        {
            self.judged(finding, Verdict::Violated)
        } else if let Some(why) = self.not_run(Stage::Dependencies) {
            (Verdict::Unchecked { why }, None)
        } else if let Some(finding) = self.findings(folder, &[Code::C0005], target).next() {
            self.judged(finding, Verdict::Open)
        } else {
            let evidence = self
                .input
                .edges
                .and_then(|edges| edges.iter().find(|e| e.from == folder && e.to == target));
            witness.extend(evidence.map(Self::uses_witness));
            (
                Verdict::Proven,
                evidence.map(|e| format!("{}:{} {}", e.file, e.line.unwrap_or_default(), e.via)),
            )
        };
        Claim {
            id: ClaimIds::uses(folder, target),
            component: folder.to_string(),
            kind: ClaimKind::Uses,
            file: file.to_string(),
            line: dep.line,
            from: folder.to_string(),
            to: target.to_string(),
            label: format!("uses {target}"),
            group: None,
            verdict,
            detail,
            witness,
            direct: false,
        }
    }

    /// The one reference that backs a proven `uses`: the dependency's evidence (the
    /// smallest `file:line`; line 1 for a Cargo dependency with no known line).
    fn uses_witness(edge: &Edge) -> WitnessHop {
        WitnessHop {
            from: None,
            from_name: None,
            from_folder: Some(edge.from.clone()),
            to: edge.to_id.clone(),
            to_name: edge.to_name.clone(),
            to_folder: Some(edge.to.clone()),
            file: edge.file.clone(),
            line: edge.line.map_or(1, |line| line as u32),
        }
    }

    fn never_claim(&self, folder: &str, dep: &super::components::Declared, file: &str) -> Claim {
        let target = dep.folder.as_str();
        let (verdict, detail) = if let Some(why) = self.not_run(Stage::Dependencies) {
            (Verdict::Unchecked { why }, None)
        } else if let Some(finding) = self.input.raw.iter().find(|d| {
            d.code == Code::C0010
                && d.component.as_deref() == Some(folder)
                && d.target.as_deref().is_some_and(|reached| {
                    reached == target || ComponentHelpers::is_inside(reached, target)
                })
        }) {
            self.judged(finding, Verdict::Violated)
        } else {
            (Verdict::Proven, None)
        };
        Claim {
            id: ClaimIds::never(folder, target),
            component: folder.to_string(),
            kind: ClaimKind::Never,
            file: file.to_string(),
            line: dep.line,
            from: folder.to_string(),
            to: target.to_string(),
            label: format!("never {}{target}", if dep.direct { "direct " } else { "" }),
            group: None,
            verdict,
            detail,
            witness: Vec::new(),
            direct: dep.direct,
        }
    }

    /// One `expose` line: violated by a name on it that names no symbol, and (on the first
    /// line, as no line names them) by a use of a symbol the component does not expose.
    fn expose_claim(&self, folder: &str, file: &str, line: &[Exposed], first: bool) -> Claim {
        let at = line.first().map(|e| e.line);
        let unknown = format!("{folder}|expose|");
        let findings: Vec<&Diagnostic> = self
            .input
            .raw
            .iter()
            .filter(|d| d.code == Code::C0019)
            .filter(|d| match (d.component.as_deref(), d.target.as_deref()) {
                (Some(c), Some(t)) if c == folder && t.starts_with(&unknown) => d.line == at,
                (Some(c), Some(t)) => first && t == folder && c != folder,
                _ => false,
            })
            .collect();
        let id = ClaimIds::expose(folder, line);
        let (verdict, detail) = if let Some(why) = self.not_run(Stage::Dependencies) {
            (Verdict::Unchecked { why }, None)
        } else if let Some(finding) = findings.iter().find(|d| self.allowed(d).is_none()) {
            let more = findings
                .iter()
                .filter(|d| self.allowed(d).is_none())
                .count()
                - 1;
            let tail = if more > 0 {
                format!(" (+{more} more)")
            } else {
                String::new()
            };
            (
                Verdict::Violated,
                Some(format!("{}{tail}", finding.message)),
            )
        } else if let Some(finding) = findings.first() {
            self.judged(finding, Verdict::Violated)
        } else {
            (Verdict::Proven, None)
        };
        let witness = match verdict {
            Verdict::Unchecked { .. } => Vec::new(),
            _ => self.input.witnesses.get(&id).cloned().unwrap_or_default(),
        };
        let names: Vec<&str> = line.iter().map(|e| e.name.as_str()).collect();
        Claim {
            id,
            component: folder.to_string(),
            kind: ClaimKind::Expose,
            file: file.to_string(),
            line: at,
            from: folder.to_string(),
            to: folder.to_string(),
            label: format!("expose {}", names.join(", ")),
            group: None,
            verdict,
            detail,
            witness,
            direct: false,
        }
    }

    fn step_claim(
        &self,
        folder: &str,
        file: &str,
        flow: &Flow,
        step: &FlowStep,
        index: usize,
    ) -> Claim {
        let at_step = |d: &&Diagnostic| {
            d.component.as_deref() == Some(folder)
                && d.target.as_deref() == Some(flow.name.as_str())
                && d.line == Some(step.line)
        };
        let finding = |codes: &[Code]| {
            self.input
                .raw
                .iter()
                .filter(at_step)
                .find(|d| codes.contains(&d.code))
        };
        let (verdict, detail) = if let Some(finding) = finding(&[Code::C0012, Code::C0018]) {
            self.judged(finding, Verdict::Violated)
        } else if let Some(why) = self.not_run(Stage::Flows) {
            (Verdict::Unchecked { why }, None)
        } else if let Some(finding) = finding(&[Code::C0011]) {
            self.judged(finding, Verdict::Open)
        } else {
            (Verdict::Proven, None)
        };
        let id = ClaimIds::flow_step(folder, &flow.name, index);
        let witness = match verdict {
            Verdict::Proven => self.input.witnesses.get(&id).cloned().unwrap_or_default(),
            _ => Vec::new(),
        };
        Claim {
            id,
            component: folder.to_string(),
            kind: ClaimKind::FlowStep,
            file: file.to_string(),
            line: Some(step.line),
            from: step.from.folder.clone(),
            to: step.to.folder.clone(),
            label: format!("{}: {}", flow.name, step.text()),
            group: Some(flow.name.clone()),
            verdict,
            detail,
            witness,
            direct: false,
        }
    }

    /// One `forbid` rule: violated by a C0035 hit no `allow` covers (every hit is a witness
    /// hop), excepted when `allow`s cover them all.
    fn forbid_claim(&self, folder: &str, file: &str, forbid: &Forbid) -> Claim {
        let hits: Vec<&Diagnostic> = self
            .input
            .raw
            .iter()
            .filter(|d| {
                d.code == Code::C0035
                    && d.component.as_deref() == Some(folder)
                    && d.target.as_deref().and_then(ForbidRule::of_target) == Some(forbid.rule)
            })
            .collect();
        let open: Vec<&&Diagnostic> = hits.iter().filter(|d| self.allowed(d).is_none()).collect();
        let (verdict, detail) = if let Some(why) = self.not_run(Stage::Dependencies) {
            (Verdict::Unchecked { why }, None)
        } else if let Some(first) = open.first() {
            let more = match open.len() - 1 {
                0 => String::new(),
                n => format!(" (+{n} more)"),
            };
            (
                Verdict::Violated,
                Some(format!(
                    "{}:{} {}{more}",
                    first.file,
                    first.line.unwrap_or_default(),
                    first.message
                )),
            )
        } else if let Some(first) = hits.first() {
            self.judged(first, Verdict::Violated)
        } else {
            (Verdict::Proven, None)
        };
        let witness = match verdict {
            Verdict::Violated => open
                .iter()
                .map(|d| WitnessHop {
                    from: None,
                    from_name: None,
                    from_folder: Some(folder.to_string()),
                    to: d.target.clone().unwrap_or_default(),
                    to_name: d.message.clone(),
                    to_folder: None,
                    file: d.file.clone(),
                    line: d.line.unwrap_or_default() as u32,
                })
                .collect(),
            _ => Vec::new(),
        };
        let rule = forbid.rule.text();
        Claim {
            id: ClaimIds::forbid(folder, forbid.rule),
            component: folder.to_string(),
            kind: ClaimKind::Forbid,
            file: file.to_string(),
            line: Some(forbid.line),
            from: folder.to_string(),
            to: folder.to_string(),
            label: format!("forbid {rule}"),
            group: None,
            verdict,
            detail,
            witness,
            direct: false,
        }
    }

    fn transition_claims(&self, folder: &str, file: &str, machine: &Machine) -> Vec<Claim> {
        let drift = [Code::C0016, Code::C0017];
        // A machine that cannot be read leaves every transition unchecked.
        let unread = self
            .findings(folder, &drift, &machine.name)
            .find(|d| {
                d.line == Some(machine.line)
                    && (d.message.contains("unknown ") || d.message.contains("cannot read"))
            })
            .map(|d| d.message.clone());
        machine
            .transitions
            .iter()
            .map(|t| {
                let text = format!("{} -> {} on {}", t.from, t.to, t.event);
                let on_line = self
                    .findings(folder, &drift, &machine.name)
                    .find(|d| d.line == Some(t.line));
                let (verdict, detail) = if let Some(why) = self.not_run(Stage::Flows) {
                    (Verdict::Unchecked { why }, None)
                } else if let Some(finding) = on_line {
                    self.judged(finding, Verdict::Violated)
                } else if let Some(why) = unread.clone() {
                    (Verdict::Unchecked { why }, None)
                } else {
                    (Verdict::Proven, None)
                };
                Claim {
                    id: ClaimIds::transition(folder, &machine.name, t),
                    component: folder.to_string(),
                    kind: ClaimKind::Transition,
                    file: file.to_string(),
                    line: Some(t.line),
                    from: folder.to_string(),
                    to: folder.to_string(),
                    label: format!("{}: {text}", machine.name),
                    group: Some(machine.name.clone()),
                    verdict,
                    detail,
                    witness: Vec::new(),
                    direct: false,
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scope::ConnorFolderMeta;
    use crate::spec::SpecParser;

    fn component(folder: &str, dsl: &str) -> Component {
        Component {
            folder: folder.to_string(),
            meta: Some(ConnorFolderMeta::default()),
            spec: Some(SpecParser::parse_dsl(dsl, folder).unwrap()),
        }
    }

    fn finding(
        code: Code,
        component: &str,
        target: &str,
        line: usize,
        message: &str,
    ) -> Diagnostic {
        Diagnostic {
            file: format!("{component}/.connor.md"),
            line: Some(line),
            code,
            message: message.to_string(),
            help: None,
            component: Some(component.to_string()),
            target: Some(target.to_string()),
            stage: code.stage(),
        }
    }

    fn verdict<'a>(claims: &'a [Claim], label: &str) -> &'a Verdict {
        &claims.iter().find(|c| c.label == label).unwrap().verdict
    }

    const SPEC: &str = "component a\nuses b, c, d\nnever e\nallow C0005 c reason \"migration\" until 2027-02-01\nflow f\n  a.x -> b.y\n  b.y -> c.z\n  c.z -> d.w\nmachine m\n  enum a.P\n  table a.T\n  initial i\n  terminal d\n  i -> d on go\n  i -> w on wait\n  w -> d on done\n";

    fn raw() -> Vec<Diagnostic> {
        vec![
            finding(
                Code::C0005,
                "a",
                "b",
                2,
                "declared dependency `b` is not used by `a`",
            ),
            finding(
                Code::C0005,
                "a",
                "c",
                2,
                "declared dependency `c` is not used by `a`",
            ),
            finding(Code::C0010, "a", "e", 3, "forbidden"),
            finding(Code::C0011, "a", "f", 6, "open step"),
            finding(Code::C0012, "a", "f", 7, "unknown symbol"),
            finding(
                Code::C0016,
                "a",
                "m",
                14,
                "transition not in the code table",
            ),
        ]
    }

    #[test]
    fn verdicts_cover_every_claim_kind() {
        let components = [component("a", SPEC)];
        let raw = raw();
        let hop = WitnessHop {
            from: Some("c::z".to_string()),
            from_name: Some("z".to_string()),
            from_folder: Some("c".to_string()),
            to: "d::w".to_string(),
            to_name: "w".to_string(),
            to_folder: Some("d".to_string()),
            file: "c/lib.rs".to_string(),
            line: 3,
        };
        // A witness of a step that is not proven (a stale map entry) is not shown.
        let witnesses = Witnesses::from([
            (ClaimIds::flow_step("a", "f", 0), vec![hop.clone()]),
            (ClaimIds::flow_step("a", "f", 2), vec![hop.clone()]),
        ]);
        let claims = ClaimHelpers::build(&ClaimsInput {
            components: &components,
            raw: &raw,
            edges: Some(&[]),
            stopped_at: None,
            witnesses: &witnesses,
            today: "2027-01-31",
        });
        let step = |label: &str| claims.iter().find(|c| c.label == label).unwrap();
        assert!(step("f: a.x -> b.y").witness.is_empty());
        assert_eq!(step("f: c.z -> d.w").witness, [hop]);
        assert_eq!(claims.len(), 10, "{claims:?}");
        assert_eq!(*verdict(&claims, "uses b"), Verdict::Open);
        assert_eq!(
            *verdict(&claims, "uses c"),
            Verdict::Excepted {
                reason: "migration".to_string(),
                until: Some("2027-02-01".to_string()),
                issue: None,
            }
        );
        assert_eq!(*verdict(&claims, "uses d"), Verdict::Proven);
        assert_eq!(*verdict(&claims, "never e"), Verdict::Violated);
        assert_eq!(*verdict(&claims, "f: a.x -> b.y"), Verdict::Open);
        assert_eq!(*verdict(&claims, "f: b.y -> c.z"), Verdict::Violated);
        assert_eq!(*verdict(&claims, "f: c.z -> d.w"), Verdict::Proven);
        assert_eq!(*verdict(&claims, "m: i -> d on go"), Verdict::Violated);
        assert_eq!(*verdict(&claims, "m: i -> w on wait"), Verdict::Proven);
        let ids: std::collections::BTreeSet<&str> = claims.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids.len(), claims.len(), "ids are unique");
    }

    #[test]
    fn each_expose_line_is_a_claim() {
        let components = [
            component(
                "a",
                "component a\nexpose run, Config\nexpose Store\nexpose missing\n",
            ),
            component("b", "component b\nuses a\n"),
            component("c", "component c\nexpose go\n"),
            component(
                "d",
                "component d\nuses c\nallow C0019 c reason \"moving\"\n",
            ),
        ];
        let mut hidden = finding(Code::C0019, "b", "a", 7, "`b` uses `secret` of `a`");
        hidden.file = "b/lib.rs".to_string();
        let mut allowed = finding(Code::C0019, "d", "c", 3, "`d` uses `hid` of `c`");
        allowed.file = "d/lib.rs".to_string();
        let raw = [
            hidden,
            allowed,
            finding(Code::C0019, "a", "a|expose|missing", 4, "names no symbol"),
        ];
        let hop = WitnessHop {
            from: None,
            from_name: None,
            from_folder: Some("b".to_string()),
            to: "a::secret".to_string(),
            to_name: "secret".to_string(),
            to_folder: Some("a".to_string()),
            file: "b/lib.rs".to_string(),
            line: 7,
        };
        let first = ClaimIds::expose("a", &components[0].spec.as_ref().unwrap().expose[..1]);
        let witnesses = Witnesses::from([(first.clone(), vec![hop.clone()])]);
        let run = |stopped_at| {
            ClaimHelpers::build(&ClaimsInput {
                components: &components,
                raw: &raw,
                edges: Some(&[]),
                stopped_at,
                witnesses: &witnesses,
                today: "2027-01-31",
            })
        };
        let claims = run(None);
        let expose: Vec<&Claim> = claims
            .iter()
            .filter(|c| c.kind == ClaimKind::Expose)
            .collect();
        assert_eq!(expose.len(), 4, "{expose:?}");
        let claim = |label: &str| *expose.iter().find(|c| c.label == label).unwrap();
        let run_line = claim("expose run, Config");
        assert_eq!(run_line.id, first);
        assert_eq!(
            run_line.verdict,
            Verdict::Violated,
            "a hidden use: the first line"
        );
        assert_eq!(run_line.witness, [hop], "the hidden use is the witness");
        assert_eq!((run_line.from.as_str(), run_line.to.as_str()), ("a", "a"));
        assert_eq!(claim("expose Store").verdict, Verdict::Proven);
        assert_eq!(claim("expose missing").verdict, Verdict::Violated);
        assert_eq!(claim("expose missing").line, Some(4));
        assert_eq!(
            claim("expose go").verdict,
            Verdict::Excepted {
                reason: "moving".to_string(),
                until: None,
                issue: None,
            }
        );
        let json = serde_json::to_value(run_line).unwrap();
        assert_eq!(json["kind"], "expose");
        assert!(
            run(Some(Stage::Intent))
                .iter()
                .filter(|c| c.kind == ClaimKind::Expose)
                .all(|c| matches!(c.verdict, Verdict::Unchecked { .. }) && c.witness.is_empty())
        );
    }

    #[test]
    fn a_never_direct_claim_says_direct() {
        let components = [component("a", "component a\nnever b\nnever direct c\n")];
        let claims = ClaimHelpers::build(&ClaimsInput {
            components: &components,
            raw: &[],
            edges: Some(&[]),
            stopped_at: None,
            witnesses: &Witnesses::new(),
            today: "2027-01-31",
        });
        let direct: Vec<(&str, bool)> = claims.iter().map(|c| (c.to.as_str(), c.direct)).collect();
        assert_eq!(direct, [("b", false), ("c", true)]);
        let json = serde_json::to_value(&claims).unwrap();
        assert!(json[0].get("direct").is_none(), "false is left out");
        assert_eq!(json[1]["direct"], true);
    }

    #[test]
    fn a_proven_uses_has_the_same_witness_on_every_run() {
        let components = [component("a", "component a\nuses d\n")];
        let edges = [Edge {
            from: "a".to_string(),
            to: "d".to_string(),
            file: "a/src/lib.rs".to_string(),
            line: Some(4),
            via: "calls `w()`".to_string(),
            to_id: "d::w".to_string(),
            to_name: "w".to_string(),
        }];
        let run = || {
            ClaimHelpers::build(&ClaimsInput {
                components: &components,
                raw: &[],
                edges: Some(&edges),
                stopped_at: None,
                witnesses: &Witnesses::new(),
                today: "2027-01-31",
            })
        };
        let claims = run();
        assert_eq!(claims[0].verdict, Verdict::Proven);
        let hop = &claims[0].witness;
        assert_eq!(hop.len(), 1, "{claims:?}");
        assert_eq!((hop[0].file.as_str(), hop[0].line), ("a/src/lib.rs", 4));
        assert_eq!(hop[0].to_name, "w");
        assert_eq!(hop[0].to_folder.as_deref(), Some("d"));
        assert_eq!(run(), claims, "two runs give the same witness");
    }

    #[test]
    fn claims_of_stages_that_did_not_run_are_unchecked() {
        let components = [component(
            "a",
            "component a\nuses b\nflow f\n  a.x -> b.y\n",
        )];
        let claims = ClaimHelpers::build(&ClaimsInput {
            components: &components,
            raw: &[],
            edges: None,
            stopped_at: Some(Stage::Intent),
            witnesses: &Witnesses::new(),
            today: "2027-01-31",
        });
        assert_eq!(claims.len(), 2);
        assert!(
            claims
                .iter()
                .all(|c| matches!(c.verdict, Verdict::Unchecked { .. })),
            "{claims:?}"
        );
    }

    #[test]
    fn a_machine_that_cannot_be_read_leaves_transitions_unchecked() {
        let components = [component(
            "a",
            "component a\nmachine m\n  enum a.P\n  table a.T\n  initial i\n  terminal d\n  i -> d on go\n",
        )];
        let raw = [finding(
            Code::C0016,
            "a",
            "m",
            2,
            "machine `m`: unknown enum `P` in `a`",
        )];
        let claims = ClaimHelpers::build(&ClaimsInput {
            components: &components,
            raw: &raw,
            edges: Some(&[]),
            stopped_at: None,
            witnesses: &Witnesses::new(),
            today: "2027-01-31",
        });
        assert!(
            matches!(claims[0].verdict, Verdict::Unchecked { .. }),
            "{claims:?}"
        );
    }

    #[test]
    fn the_snapshot_changes_with_uncommitted_files_and_specs() {
        let dir = crate::scope::TestRepo::new("snapshot");
        let init = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&dir)
                .output()
                .unwrap();
        };
        init(&["init", "-q"]);
        init(&["config", "user.email", "a@b"]);
        init(&["config", "user.name", "a"]);
        std::fs::write(dir.join(".connor.jsonc"), "{}").unwrap();
        init(&["add", "."]);
        init(&["commit", "-q", "-m", "x"]);
        let components = [component(".", "component .\n")];
        let clean = ClaimHelpers::snapshot(&dir, &components, "idx");
        assert!(!clean.dirty);
        assert_eq!(clean.head.len(), 40);
        std::fs::write(dir.join("new.rs"), "x").unwrap();
        let dirty = ClaimHelpers::snapshot(&dir, &components, "idx");
        assert!(dirty.dirty);
        assert_ne!(dirty.id, clean.id);
        let other_index = ClaimHelpers::snapshot(&dir, &components, "idx2");
        assert_ne!(other_index.id, dirty.id);
    }
}
