//! Rule proposals of `connor init --auto` (#596). For each component the run filled, the
//! model proposes `never <folder>`, `never effect <set>`, `effects …` and `layer <name>`
//! lines; `expose` comes from today's real uses (`connor api expose`), never from the
//! model. A line is screened first (only these kinds, only a stricter spec), then kept
//! only when `connor check` passes with it ([`Gate`]). A line that fails is dropped.

use connor_backend::check::{CheckHelpers, Diagnostic};
use connor_backend::spec::{SpecDiff, SpecEditor, SpecParser};

use super::Draft;
use super::gate::{Gate, GateOutcome, LineSet};

/// The kinds of line the model may propose.
const MODEL_KINDS: [&str; 3] = ["never", "effects", "layer"];

/// What the model proposed for one component.
#[derive(Clone, Debug)]
pub struct Proposal {
    pub folder: String,
    pub lines: Vec<String>,
}

/// What the rule pass did.
#[derive(Debug, Default)]
pub struct RulesOutcome {
    /// `<folder>: <line>`.
    pub kept: Vec<String>,
    /// `<folder>: <line>: <why>`.
    pub dropped: Vec<String>,
}

pub struct Rules<'a> {
    pub gate: &'a Gate<'a>,
    /// Every component folder.
    pub folders: &'a [String],
}

impl Rules<'_> {
    /// Screens and checks the proposals, adds an `expose` line from today's uses to each
    /// proposed component without one, and writes the lines the check accepts.
    pub fn run(
        &self,
        draft: &mut Draft,
        findings: &mut Vec<Diagnostic>,
        proposals: &[Proposal],
    ) -> Result<RulesOutcome, String> {
        let mut outcome = RulesOutcome::default();
        let exposed = CheckHelpers::expose_proposal(self.gate.root, self.gate.scip)
            .map_err(|e| e.to_string())?;
        let mut sets = Vec::new();
        for proposal in proposals {
            let expose = exposed
                .get(&proposal.folder)
                .filter(|names| !names.is_empty())
                .map(|names| format!("expose {}", names.join(", ")));
            let set = self.screen(draft, proposal, expose, &mut outcome.dropped);
            sets.push(set);
        }
        let GateOutcome { kept, dropped } = self.gate.add(draft, findings, &sets)?;
        outcome.kept.extend(kept);
        outcome.dropped.extend(dropped);
        Ok(outcome)
    }

    /// The lines of `proposal` that may go to the check: the model's lines of the allowed
    /// kinds, and `expose` from today's uses. Each, added alone, must parse and make the
    /// spec stricter; lines that conflict with each other are sorted out by the gate.
    pub(super) fn screen(
        &self,
        draft: &Draft,
        proposal: &Proposal,
        expose: Option<String>,
        dropped: &mut Vec<String>,
    ) -> LineSet {
        let folder = proposal.folder.as_str();
        let text = draft.read(&Draft::spec_path(folder)).unwrap_or_default();
        let mut lines = Vec::new();
        let model = proposal.lines.iter().map(|line| (line.trim(), true));
        let ours = expose.iter().map(|line| (line.as_str(), false));
        for (line, from_model) in model.chain(ours) {
            match self.screen_line(&text, folder, line, from_model) {
                Ok(()) => lines.push(line.to_string()),
                Err(why) => dropped.push(format!("{folder}: {line}: {why}")),
            }
        }
        LineSet {
            folder: folder.to_string(),
            lines,
        }
    }

    /// Why `line`, added to `text` alone, is not taken.
    fn screen_line(
        &self,
        text: &str,
        folder: &str,
        line: &str,
        from_model: bool,
    ) -> Result<(), String> {
        if line.is_empty() || line.contains(['\n', '\r', '#']) {
            return Err("not one spec line".to_string());
        }
        let kind = line.split_whitespace().next().unwrap_or_default();
        if from_model && !MODEL_KINDS.contains(&kind) {
            return Err(format!(
                "the run takes only {} lines from the model",
                MODEL_KINDS.join(", ")
            ));
        }
        let old = SpecParser::parse(text, folder).map_err(|_| "the spec does not parse")?;
        let edited = SpecEditor::append(text, folder, &[line.to_string()]).ok_or(
            "the spec does not parse with it (not a spec line, or it conflicts with a line there)",
        )?;
        let new = SpecParser::parse(&edited, folder).map_err(|_| "the spec does not parse")?;
        let diff = SpecDiff::between(Some(&old), &new);
        if !diff.weakens.is_empty() {
            return Err(format!("it loosens the spec: {}", diff.weakens.join("; ")));
        }
        if diff.tightens.is_empty() {
            return Err("it adds no rule".to_string());
        }
        if let Some(unknown) = new.never.iter().find(|n| {
            !old.never.iter().any(|o| o.folder == n.folder)
                && (n.folder == folder || !self.folders.contains(&n.folder))
        }) {
            return Err(format!(
                "`{}` is not another component of this repo",
                unknown.folder
            ));
        }
        Ok(())
    }
}
