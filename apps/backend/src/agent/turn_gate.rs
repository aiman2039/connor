//! The turn-end gate: a turn that changed files does not end while `connor check` has new
//! findings in the components it touched. The model is sent back once; after that the
//! user overrides or sends it back again. A check that could not verify the current
//! sources (an index error, sources that changed during the check) never counts as a pass.
//!
//! "New" is against the findings of the same check run before the turn's first call that
//! can change files. `CONNOR_TURN_GATE=off` turns the gate off.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::checks::ChecksHelpers;
use super::thread::{AgentThread, ToolCall};
use super::toolbox::check_tool::CHECK_TOOL;
use super::toolbox::scip_tool::SCIP_TOOL;
use super::tools::ToolHelpers;
use super::worktree::WorktreeHelpers;
use crate::check::{CheckHelpers, CheckMode, CheckOptions, CheckReport, Diagnostic};
use crate::config::EnvFlag;
use crate::scip::ScipIndex;
use crate::scope::RepoTrust;

/// How many times one turn sends the model back before asking the user.
const MAX_SEND_BACKS: u32 = 1;
/// Findings listed in the note and the approval text.
const MAX_LISTED: usize = 20;

/// The gate's state for the current turn. `None` on the thread until a call that can
/// change files runs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnGateState {
    /// Findings before the turn's first change; `None` when that check failed, so every
    /// finding counts as new.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<BTreeSet<String>>,
    /// Times this turn sent the model back.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub sent_back: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// What the gate decided at the end of a turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GateVerdict {
    /// No new findings in the touched components.
    Pass,
    /// New findings: the rendered list.
    Findings(Vec<String>),
    /// The check could not verify the current sources.
    Unverified(String),
}

/// Whether the gate runs in a repo, and if not, why.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateState {
    On,
    /// `CONNOR_TURN_GATE=off`.
    OffByEnv,
    /// The repo is not trusted, so no check code may run.
    Untrusted,
    /// The repo has no components.
    NoComponents,
}

impl GateState {
    /// The first reason that turns the gate off, in this order: the variable, trust,
    /// components.
    pub fn decide(env_off: bool, trusted: bool, has_components: bool) -> Self {
        if env_off {
            Self::OffByEnv
        } else if !trusted {
            Self::Untrusted
        } else if !has_components {
            Self::NoComponents
        } else {
            Self::On
        }
    }

    pub fn is_on(self) -> bool {
        self == Self::On
    }

    /// Why the gate is off, for the user; `None` when it is on.
    pub fn off_reason(self) -> Option<&'static str> {
        match self {
            Self::On => None,
            Self::OffByEnv => Some("CONNOR_TURN_GATE=off"),
            Self::Untrusted => Some("repo not trusted"),
            Self::NoComponents => Some("no components"),
        }
    }

    pub fn view(self) -> TurnGateView {
        TurnGateView {
            on: self.is_on(),
            reason: self.off_reason().map(str::to_string),
        }
    }
}

/// The gate state in the health and status replies: `turnGate: { on, reason }`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct TurnGateView {
    pub on: bool,
    /// Why the gate is off; `None` when it is on.
    pub reason: Option<String>,
}

pub struct TurnGateHelpers;

impl TurnGateHelpers {
    /// Off when `CONNOR_TURN_GATE=off`, the repo is not trusted (no check code may run),
    /// or it has no components. The folder walk runs only when the first two pass.
    pub fn state(workspace_root: &Path) -> GateState {
        let env_off = EnvFlag::off("CONNOR_TURN_GATE");
        let trusted = RepoTrust::is_trusted(workspace_root);
        let has_components = env_off
            || !trusted
            || CheckHelpers::layout(workspace_root)
                .is_ok_and(|layout| !layout.components.is_empty());
        GateState::decide(env_off, trusted, has_components)
    }

    /// True for a call that can change files: everything plan mode does not let through,
    /// except `connor_check` and `scip_query` with `refresh` (plan mode refuses them
    /// because they run indexers, but they write only the index cache).
    pub fn may_change_files(call: &ToolCall) -> bool {
        ![CHECK_TOOL, SCIP_TOOL].contains(&call.name.as_str())
            && ToolHelpers::plan_refusal(&call.name, &call.input).is_some()
    }

    /// Blocking: the findings before the turn's first change. A failed check gives `None`,
    /// which counts every later finding as new.
    pub fn baseline(workspace_root: &Path, scip: &ScipIndex) -> Option<BTreeSet<String>> {
        match CheckHelpers::run(workspace_root, scip, CheckMode::AllStages) {
            Ok(report) if ScipIndex::is_current(workspace_root, &report.index) => {
                Some(report.diagnostics.iter().map(Self::key).collect())
            }
            Ok(_) => None,
            Err(err) => {
                tracing::warn!("turn gate baseline failed: {err}");
                None
            }
        }
    }

    /// Blocking: the verdict for a turn that touched `touched`.
    pub fn evaluate(input: GateInput) -> GateVerdict {
        let GateInput {
            workspace_root,
            scip,
            touched,
            baseline,
        } = input;
        let options = CheckOptions {
            mode: CheckMode::AllStages,
            today: crate::spec::SpecDate::today(),
            evidence: super::SandboxedEvidence::for_touched(&workspace_root, &touched),
        };
        let report = match CheckHelpers::run_with(&workspace_root, &scip, &options) {
            Ok(report) => report,
            Err(err) => return GateVerdict::Unverified(format!("the check could not run: {err}")),
        };
        if let Some(reason) = Self::not_indexed(&report) {
            return GateVerdict::Unverified(reason);
        }
        if !ScipIndex::is_current(&workspace_root, &report.index) {
            return GateVerdict::Unverified(
                "the sources changed while the check ran, so its index is stale".to_string(),
            );
        }
        let new = Self::new_findings(report, &touched, baseline.as_ref());
        if new.is_empty() {
            GateVerdict::Pass
        } else {
            GateVerdict::Findings(new)
        }
    }

    /// Why a report with code that was not indexed (an indexer is not installed) cannot
    /// pass: its rules are unchecked (#633).
    fn not_indexed(report: &CheckReport) -> Option<String> {
        let parts: Vec<String> = report
            .not_indexed
            .iter()
            .map(|n| {
                format!(
                    "code not indexed ({}; components: {}): {}",
                    n.indexer,
                    n.components.join(", "),
                    n.describe()
                )
            })
            .collect();
        (!parts.is_empty()).then(|| parts.join("; "))
    }

    /// Files the turn changed: its write tools, plus what `git status` shows (a command
    /// can write files too).
    pub fn touched(workspace_root: &Path, thread: &AgentThread) -> Vec<String> {
        let mut files = ChecksHelpers::touched(thread);
        if let Ok(changed) = WorktreeHelpers::changed_paths(workspace_root) {
            files.extend(changed);
        }
        files.sort();
        files.dedup();
        files
    }

    /// The `[gate]` note the model sees.
    pub fn note(reason: &str) -> String {
        format!(
            "[gate] `connor check` found new problems in the components this turn changed. Fix them before you finish:\n{reason}"
        )
    }

    /// The list of findings as one text, cut at [`MAX_LISTED`].
    pub fn list(findings: &[String]) -> String {
        let mut text = findings
            .iter()
            .take(MAX_LISTED)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n");
        if findings.len() > MAX_LISTED {
            text.push_str(&format!("\n… and {} more", findings.len() - MAX_LISTED));
        }
        text
    }

    /// True when the turn may send the model back again.
    pub fn may_send_back(state: &TurnGateState) -> bool {
        state.sent_back < MAX_SEND_BACKS
    }

    /// Rendered findings in the touched components that the baseline does not hold.
    fn new_findings(
        report: CheckReport,
        touched: &[String],
        baseline: Option<&BTreeSet<String>>,
    ) -> Vec<String> {
        let found = CheckHelpers::touched_findings(report, touched);
        found
            .diagnostics
            .iter()
            .filter(|d| !d.code.is_warning())
            .filter(|d| !baseline.is_some_and(|known| known.contains(&Self::key(d))))
            .map(Self::render)
            .collect()
    }

    /// What identifies a finding across the turn. No line number: a line can move when
    /// the code above it changes.
    fn key(diagnostic: &Diagnostic) -> String {
        format!(
            "{}|{}|{}|{}|{}",
            diagnostic.code,
            diagnostic.file,
            diagnostic.component.as_deref().unwrap_or(""),
            diagnostic.target.as_deref().unwrap_or(""),
            diagnostic.message
        )
    }

    fn render(diagnostic: &Diagnostic) -> String {
        let at = match diagnostic.line {
            Some(line) => format!("{}:{line}", diagnostic.file),
            None => diagnostic.file.clone(),
        };
        format!("error[{}] {at}: {}", diagnostic.code, diagnostic.message)
    }
}

/// Input for [`TurnGateHelpers::evaluate`].
pub struct GateInput {
    pub workspace_root: PathBuf,
    pub scip: ScipIndex,
    pub touched: Vec<String>,
    pub baseline: Option<BTreeSet<String>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::{Code, Stage};

    const VALID: &str = "{ \"title\": \"T\", \"oneLiner\": \"O\" }\n";

    #[test]
    fn gate_state_names_each_off_reason() {
        assert_eq!(GateState::decide(false, true, true), GateState::On);
        assert_eq!(GateState::decide(true, false, false), GateState::OffByEnv);
        assert_eq!(GateState::decide(false, false, true), GateState::Untrusted);
        assert_eq!(
            GateState::decide(false, true, false),
            GateState::NoComponents
        );
        assert_eq!(GateState::On.view().reason, None);
        assert_eq!(
            GateState::Untrusted.view(),
            TurnGateView {
                on: false,
                reason: Some("repo not trusted".to_string()),
            }
        );
    }

    #[test]
    fn a_repo_without_components_has_the_gate_off() {
        let repo = crate::scope::TestRepo::new("gate-state");
        // `cargo test` trusts every repo (`.cargo/config.toml`).
        let state = TurnGateHelpers::state(&repo);
        assert!(
            matches!(state, GateState::NoComponents | GateState::OffByEnv),
            "{state:?}"
        );
    }

    fn finding(code: Code, file: &str, message: &str) -> Diagnostic {
        Diagnostic {
            file: file.into(),
            line: Some(3),
            code,
            message: message.into(),
            help: None,
            component: None,
            target: None,
            stage: Stage::Intent,
        }
    }

    fn report(diagnostics: Vec<Diagnostic>) -> CheckReport {
        let component = |folder: &str| crate::check::Component {
            folder: folder.to_string(),
            meta: None,
            spec: None,
        };
        CheckReport {
            components: vec![component("a"), component("b")],
            diagnostics,
            stopped_at: None,
            index: Vec::new(),
            cycles: Vec::new(),
            claims: Vec::new(),
            exceptions: Vec::new(),
            snapshot: Default::default(),
            coverage: Default::default(),
            not_indexed: Vec::new(),
        }
    }

    #[test]
    fn only_new_errors_in_touched_components_count() {
        let touched = ["a/x.rs".to_string()];
        let known = finding(Code::C0003, "a/old.rs", "old");
        let baseline: BTreeSet<String> = [TurnGateHelpers::key(&known)].into_iter().collect();
        let report = report(vec![
            known,
            finding(Code::C0003, "a/new.rs", "new"),
            finding(Code::C0014, "a/warn.rs", "only a warning"),
            finding(Code::C0003, "b/y.rs", "another component"),
        ]);
        let new = TurnGateHelpers::new_findings(report, &touched, Some(&baseline));
        assert_eq!(new, ["error[C0003] a/new.rs:3: new"]);
    }

    #[test]
    fn a_failing_evidence_test_is_always_new() {
        // The baseline check runs no tests, so a C0032 is never in it.
        let touched = ["a/x.rs".to_string()];
        let failing = finding(Code::C0032, "a/.connor.md", "the test `a::t` fails");
        let new =
            TurnGateHelpers::new_findings(report(vec![failing]), &touched, Some(&BTreeSet::new()));
        assert_eq!(new, ["error[C0032] a/.connor.md:3: the test `a::t` fails"]);
    }

    #[test]
    fn without_a_baseline_every_finding_is_new() {
        let touched = ["a/x.rs".to_string()];
        let report = report(vec![finding(Code::C0003, "a/old.rs", "old")]);
        assert_eq!(
            TurnGateHelpers::new_findings(report, &touched, None).len(),
            1
        );
    }

    #[test]
    fn a_check_that_cannot_run_is_unverified_not_a_pass() {
        let root = crate::scope::TestRepo::new("gate");
        std::fs::write(root.join(".connor.jsonc"), VALID).unwrap();
        std::fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
        let verdict = TurnGateHelpers::evaluate(GateInput {
            workspace_root: root.to_path_buf(),
            scip: ScipIndex::without_indexers(),
            touched: vec!["x.rs".to_string()],
            baseline: None,
        });
        assert!(
            matches!(&verdict, GateVerdict::Unverified(reason) if reason.contains("could not run")),
            "{verdict:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn code_that_was_not_indexed_is_unverified_not_a_pass() {
        if which::which("scip-typescript").is_ok() {
            crate::scope::test_skip::skipped("scip-typescript is on PATH");
            return;
        }
        // A TypeScript project with `node_modules` but no `scip-typescript`.
        let root = crate::scope::TestRepo::new("gate-unindexed");
        for (path, body) in [
            (".connor.jsonc", VALID),
            ("web/.connor.jsonc", VALID),
            ("web/package.json", "{}"),
            ("web/tsconfig.json", "{}"),
            ("web/node_modules/.keep", ""),
            ("web/src/a.ts", "export const a = 1;\n"),
        ] {
            std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            std::fs::write(root.join(path), body).unwrap();
        }
        let verdict = TurnGateHelpers::evaluate(GateInput {
            workspace_root: root.to_path_buf(),
            scip: ScipIndex::new(),
            touched: vec!["web/src/a.ts".to_string()],
            baseline: None,
        });
        assert!(
            matches!(&verdict, GateVerdict::Unverified(reason) if reason.contains("not indexed")),
            "{verdict:?}"
        );
    }
}
