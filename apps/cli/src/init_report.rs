//! What a `connor init --auto` run reviewed, corrected and could not finish.

use std::collections::BTreeSet;
use std::fmt::Write;

use crate::analysis::{Analysis, Verified};
use crate::auto::AutoOutcome;
use crate::contracts::RenderInput;
use crate::init_auto::InitAutoCommand;

pub(crate) struct AutoReport {
    verified: Verified,
    /// Incomplete evidence.
    pub(crate) gaps: Vec<String>,
    /// Source ranges without an analysis.
    unread: Vec<String>,
    stopped: Option<String>,
}

impl AutoReport {
    /// Reviews the final contracts, then writes the evidence of those that passed.
    pub(crate) fn finish(
        analysis: &Analysis<'_>,
        outcome: &mut AutoOutcome,
        refresh: bool,
    ) -> Result<Self, String> {
        let skipped: BTreeSet<String> = outcome
            .populate
            .skipped
            .iter()
            .filter_map(|line| line.split_once(": "))
            .map(|(folder, _)| folder.to_string())
            .collect();
        let ready = !analysis.strict || (skipped.is_empty() && !outcome.failed());
        let mut verified = if ready {
            analysis.verify_saved(&mut outcome.draft, &skipped)?
        } else {
            Verified::default()
        };
        if !analysis.legacy {
            verified.held.extend(skipped);
            let unreviewed = analysis.contracts.unreviewed_changes(&outcome.draft);
            verified.held.extend(unreviewed);
        }
        let skipped = analysis.steer.settle(&mut outcome.draft);
        verified.open.retain(|folder| !skipped.contains(folder));
        verified.held.extend(skipped);
        if analysis.steer.has_user() {
            // The user sees the open points before they apply, and applying accepts them: with
            // new evidence the next run does not start over on these contracts.
            verified
                .held
                .retain(|folder| !verified.open.contains(folder));
        }
        let input = RenderInput {
            refresh,
            held: &verified.held,
        };
        let gaps =
            analysis
                .contracts
                .render_to(&mut outcome.draft, &input, &mut std::io::sink())?;
        let stopped = analysis.stopped();
        if let Some(reason) = &stopped {
            // One line says it for all contracts that the run did not reach.
            let suffix = format!(": not reviewed: {reason}");
            let before = verified.drift.len();
            verified.drift.retain(|line| !line.ends_with(&suffix));
            let left = before - verified.drift.len();
            if left > 0 {
                verified
                    .drift
                    .push(format!("{left} contracts not reviewed yet"));
            }
        }
        Ok(Self {
            verified,
            gaps,
            unread: analysis.gaps(),
            stopped,
        })
    }

    /// Components whose issues the model did not solve, and why the run stopped early.
    pub(crate) fn open(&self) -> (BTreeSet<String>, Option<String>) {
        (self.verified.open.clone(), self.stopped.clone())
    }

    pub(crate) fn incomplete(&self) -> bool {
        self.stopped.is_some() || !self.verified.drift.is_empty() || !self.unread.is_empty()
    }

    pub(crate) fn lines(&self) -> String {
        let mut out = String::new();
        if let Some(reason) = &self.stopped {
            let _ = writeln!(
                out,
                "stopped: {reason}\nThe finished work is saved; repeat the command to go on."
            );
        }
        for folder in &self.verified.corrected {
            let _ = writeln!(out, "corrected {folder}");
        }
        for (title, list) in [
            ("drift, most severe first:", &self.verified.drift),
            ("source not analyzed:", &self.unread),
            ("evidence gaps:", &self.gaps),
        ] {
            if !list.is_empty() {
                let _ = writeln!(out, "{title}\n  - {}", list.join("\n  - "));
            }
        }
        out
    }

    /// The report of a preview, with the outcome of the draft.
    pub(crate) fn text(&self, outcome: &AutoOutcome) -> String {
        let mut out = self.lines();
        for (verb, list) in [
            ("filled", &outcome.populate.filled),
            ("not done", &outcome.populate.skipped),
            ("note:", &outcome.notes),
        ] {
            for line in list {
                let _ = writeln!(out, "{verb} {line}");
            }
        }
        let mut findings = Vec::new();
        InitAutoCommand::report(&mut findings, outcome);
        out.push_str(&String::from_utf8_lossy(&findings));
        out
    }
}
