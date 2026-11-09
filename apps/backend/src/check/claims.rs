//! The claims list: one verdict per spec claim (`uses`, `never`, flow step, machine
//! transition), from one snapshot. `connor check`, the chart, Mermaid and the TUI read it.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;

use super::allow::AllowHelpers;
use super::components::{Component, ComponentHelpers};
use super::deps::Edge;
use super::diagnostic::{Code, Diagnostic, Stage};
use crate::scope::{GitHelpers, ScopeHelpers};
use crate::spec::{ClaimIds, Endpoint, Flow, FlowStep, Machine, SPEC_FILE, StepKind};

/// What a claim states.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimKind {
    /// `uses <folder>`.
    Uses,
    /// `never <folder>`.
    Never,
    /// One step of a `flow`.
    FlowStep,
    /// One transition of a `machine`.
    Transition,
}

/// The single verdict of a claim.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Verdict {
    /// The code matches the claim.
    Proven,
    /// The code or the spec contradicts the claim.
    Violated,
    /// Nothing in the code backs the claim (it is declared but not built).
    Open,
    /// An `allow` covers the finding of this claim.
    Excepted { reason: String },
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
    pub group: Option<String>,
    pub verdict: Verdict,
    /// Evidence (a code reference) or the finding's message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// A finding that an `allow` covers, for what it does not show as a claim
/// (an allowed undeclared dependency has no `uses` claim).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Exception {
    pub code: Code,
    pub component: String,
    pub target: String,
    pub reason: String,
    pub file: String,
    pub line: Option<usize>,
}

/// What one list of claims was computed from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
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
}

pub(super) struct ClaimHelpers;

impl ClaimHelpers {
    /// `claims: 40 proven, 0 violated, 2 open, 1 excepted, 3 unchecked`.
    pub(super) fn summary(claims: &[Claim]) -> String {
        let count = |state: &str| claims.iter().filter(|c| c.verdict.name() == state).count();
        format!(
            "claims: {} proven, {} violated, {} open, {} excepted, {} unchecked",
            count("proven"),
            count("violated"),
            count("open"),
            count("excepted"),
            count("unchecked")
        )
    }

    /// One claim per `uses`, `never`, flow step and machine transition, sorted by component
    /// and line, each with its single verdict.
    pub(super) fn build(input: &ClaimsInput<'_>) -> Vec<Claim> {
        let allows = AllowHelpers::reasons(input.components);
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

    /// Allowed raw findings, the ones with no claim of their own included.
    pub(super) fn exceptions(components: &[Component], raw: &[Diagnostic]) -> Vec<Exception> {
        let allows = AllowHelpers::reasons(components);
        let mut out = Vec::new();
        for finding in raw {
            let (Some(component), Some(target)) = (&finding.component, &finding.target) else {
                continue;
            };
            if let Some(reason) = allows.get(&(component.clone(), finding.code, target.clone())) {
                out.push(Exception {
                    code: finding.code,
                    component: component.clone(),
                    target: target.clone(),
                    reason: reason.clone(),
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
    allows: &'a BTreeMap<(String, Code, String), String>,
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
        for flow in &spec.flows {
            for (index, step) in flow.steps.iter().enumerate() {
                out.push(self.step_claim(folder, &file, flow, step, index));
            }
        }
        for machine in &spec.machines {
            out.extend(self.transition_claims(folder, &file, machine));
        }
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

    fn allowed(&self, finding: &Diagnostic) -> Option<&String> {
        self.allows.get(&(
            finding.component.clone()?,
            finding.code,
            finding.target.clone()?,
        ))
    }

    /// A finding's verdict: excepted when an `allow` covers it, else `fallback`.
    fn judged(&self, finding: &Diagnostic, fallback: Verdict) -> (Verdict, Option<String>) {
        let verdict = match self.allowed(finding) {
            Some(reason) => Verdict::Excepted {
                reason: reason.clone(),
            },
            None => fallback,
        };
        (verdict, Some(finding.message.clone()))
    }

    fn uses_claim(&self, folder: &str, dep: &super::components::Declared, file: &str) -> Claim {
        let target = dep.folder.as_str();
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
        Claim {
            id: ClaimIds::flow_step(folder, &flow.name, index),
            component: folder.to_string(),
            kind: ClaimKind::FlowStep,
            file: file.to_string(),
            line: Some(step.line),
            from: step.from.folder.clone(),
            to: step.to.folder.clone(),
            label: format!("{}: {}", flow.name, Self::step_text(step)),
            group: Some(flow.name.clone()),
            verdict,
            detail,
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
                }
            })
            .collect()
    }

    fn step_text(step: &FlowStep) -> String {
        let arrow = match step.kind {
            StepKind::Call => "->",
            StepKind::TypeUse => "=>",
        };
        format!(
            "{} {arrow} {}",
            Self::end_text(&step.from),
            Self::end_text(&step.to)
        )
    }

    fn end_text(end: &Endpoint) -> String {
        match &end.symbol {
            Some(symbol) if end.folder == "." => format!(".{symbol}"),
            Some(symbol) => format!("{}.{symbol}", end.folder),
            None => end.folder.clone(),
        }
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

    const SPEC: &str = "component a\nuses b, c, d\nnever e\nallow C0005 c reason \"migration\"\nflow f\n  a.x -> b.y\n  b.y -> c.z\n  c.z -> d.w\nmachine m\n  enum a.P\n  table a.T\n  initial i\n  terminal d\n  i -> d on go\n  i -> w on wait\n  w -> d on done\n";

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
        let claims = ClaimHelpers::build(&ClaimsInput {
            components: &components,
            raw: &raw,
            edges: Some(&[]),
            stopped_at: None,
        });
        assert_eq!(claims.len(), 10, "{claims:?}");
        assert_eq!(*verdict(&claims, "uses b"), Verdict::Open);
        assert_eq!(
            *verdict(&claims, "uses c"),
            Verdict::Excepted {
                reason: "migration".to_string()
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
        });
        assert!(
            matches!(claims[0].verdict, Verdict::Unchecked { .. }),
            "{claims:?}"
        );
    }

    #[test]
    fn the_snapshot_changes_with_uncommitted_files_and_specs() {
        let dir = std::env::temp_dir().join(format!("connor-snapshot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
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
