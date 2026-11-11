//! `connor check --mutants [component]` (#691): mutation testing of the `holds` evidence
//! with `cargo-mutants` and StrykerJS, through the agent's sandbox. Exit 0 when every mutant was tested
//! (C0038 is a warning), 2 when nothing or not everything was checked.

use std::io::Write;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use connor_backend::check::{MutantsHelpers, MutantsProgress, MutantsReport, MutantsRequest};
use connor_backend::scip::ScipIndex;

use crate::render::RenderHelpers;

/// `connor check --mutants` with its inputs.
pub struct MutantsRun<'a> {
    pub root: &'a Path,
    /// Empty: every component.
    pub component: &'a str,
    pub minutes: u64,
}

impl MutantsRun<'_> {
    pub fn execute(&self) -> Result<ExitCode, String> {
        let progress = |p: &MutantsProgress| {
            let _ = writeln!(
                std::io::stderr(),
                "mutants: {}: {} of {} tested, {} survived",
                p.package,
                p.tested,
                p.total,
                p.survived
            );
        };
        let report = MutantsHelpers::run(&MutantsRequest {
            workspace_root: self.root,
            scip: &ScipIndex::new(),
            component: (!self.component.is_empty()).then_some(self.component),
            runner: std::sync::Arc::new(connor_backend::agent::SandboxedEvidence::new(self.root)),
            limit: Duration::from_secs(self.minutes.saturating_mul(60)),
            progress: &progress,
        })
        .map_err(|err| err.to_string())?;
        std::io::stdout()
            .write_all(Self::text(&report).as_bytes())
            .map_err(|err| format!("cannot write output: {err}"))?;
        Ok(
            if report.not_checked.is_some() || !report.partial.is_empty() {
                ExitCode::from(2)
            } else {
                ExitCode::SUCCESS
            },
        )
    }

    /// The findings, the notes and one summary line.
    pub fn text(report: &MutantsReport) -> String {
        let mut out = RenderHelpers::findings(&report.findings);
        for note in &report.notes {
            out.push_str(&format!("note: {note}\n"));
        }
        if let Some(why) = &report.not_checked {
            out.push_str(&format!("not checked: {why}\n"));
            return out;
        }
        for why in &report.partial {
            out.push_str(&format!("partial: {why}\n"));
        }
        let c = &report.counts;
        out.push_str(&format!(
            "mutants: {} of {} tested: {} caught, {} survived, {} timed out, {} unviable; {} weak evidence warning(s)\n",
            c.tested(),
            c.total,
            c.caught,
            c.missed,
            c.timeout,
            c.unviable,
            report.findings.len()
        ));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_tool_prints_the_install_hint() {
        let report = MutantsReport {
            not_checked: Some("`cargo-mutants` is not installed; install it with `cargo install --locked cargo-mutants`".to_string()),
            ..MutantsReport::default()
        };
        let text = MutantsRun::text(&report);
        assert!(
            text.starts_with("not checked: `cargo-mutants` is not installed"),
            "{text}"
        );
        assert!(!text.contains("mutants:"), "{text}");
    }
}
