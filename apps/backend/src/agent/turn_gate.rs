//! The turn-end gate: a turn that changed files does not end while `connor check` has new
//! findings in the components it touched. The model is sent back once; after that the
//! user overrides or sends it back again. A check that could not verify the current
//! sources (an index error, sources that changed during the check) never counts as a pass.
//!
//! "New" is against the findings of the same check run before the turn's first call that
//! can change files. The gate is off by default, because the check can start slow indexers;
//! `CONNOR_TURN_GATE=on` turns it on.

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
use crate::config::LayeredSettings;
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
    /// `CONNOR_TURN_GATE` is not `on` (the default).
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
            Self::OffByEnv => Some("off by default; CONNOR_TURN_GATE=on turns it on"),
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
pub struct TurnGateView {
    pub on: bool,
    /// Why the gate is off; `None` when it is on.
    pub reason: Option<String>,
}

pub struct TurnGateHelpers;

impl TurnGateHelpers {
    /// Off unless `CONNOR_TURN_GATE=on`, and when the repo is not trusted (no check code
    /// may run) or has no components. The folder walk runs only when the first two pass.
    pub fn state(workspace_root: &Path) -> GateState {
        // This crate's unit tests cover the gate, so it is on there without the variable.
        let env_off = LayeredSettings::var("CONNOR_TURN_GATE")
            .map_or(!cfg!(test), |value| !Self::turns_on(&value));
        let trusted = RepoTrust::is_trusted(workspace_root);
        let has_components = env_off
            || !trusted
            || CheckHelpers::layout(workspace_root)
                .is_ok_and(|layout| !layout.components.is_empty());
        GateState::decide(env_off, trusted, has_components)
    }

    /// Only `on` turns the gate on, in any case and with spaces around it.
    fn turns_on(value: &str) -> bool {
        value.trim().eq_ignore_ascii_case("on")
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
#[path = "tests/turn_gate_test.rs"]
mod tests;
