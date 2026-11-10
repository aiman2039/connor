//! `connor check --baseline <file>` and `connor check --new-since <rev>`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use connor_backend::check::{
    Baseline, BaselineDiff, BaselineHelpers, COVERAGE_FILE, CheckHelpers, CheckMode, CheckOptions,
    CheckReport, EvidenceMode,
};
use connor_backend::scip::ScipIndex;
use serde_json::json;

use super::render::RenderHelpers;
use super::{CheckFormat, EXIT_FINDINGS};

/// Where the comparison base comes from.
pub enum BaselineSource<'a> {
    /// `--baseline`: a file, written when missing or with `update`.
    File { path: &'a Path, update: bool },
    /// `--new-since`: the merge-base of `HEAD` and this revision.
    NewSince { rev: &'a str },
}

/// One baseline or new-since run.
pub struct BaselineRun<'a> {
    pub root: &'a Path,
    pub format: CheckFormat,
    pub source: BaselineSource<'a>,
}

impl BaselineRun<'_> {
    /// Runs every stage (a baselined stage must not hide findings in later ones),
    /// compares with the base, and fails only on new findings.
    pub fn execute(&self) -> Result<ExitCode, String> {
        if self.format == CheckFormat::Sarif {
            return Err(
                "`--format sarif` does not work with `--baseline` or `--new-since`".to_string(),
            );
        }
        let scip = ScipIndex::new();
        let report =
            CheckHelpers::run(self.root, &scip, CheckMode::AllStages).map_err(|e| e.to_string())?;
        let (baseline, label) = match &self.source {
            BaselineSource::File { path, update } => {
                let path = self.resolve(path);
                match Self::file_base(&path, *update, &report)? {
                    Some(baseline) => (baseline, path.display().to_string()),
                    None => return Ok(ExitCode::SUCCESS),
                }
            }
            BaselineSource::NewSince { rev } => {
                let (sha, baseline) = BaselineHelpers::at_merge_base(self.root, &scip, rev)
                    .map_err(|e| e.to_string())?;
                (baseline, format!("{rev} ({})", &sha[..12.min(sha.len())]))
            }
        };
        let diff = BaselineHelpers::compare(&baseline, &report.diagnostics);
        let shown = CheckReport {
            diagnostics: Self::kept(&report, &diff),
            ..report
        };
        let output = self.render(&shown, &diff, &label)?;
        std::io::stdout()
            .write_all(output.as_bytes())
            .map_err(|err| format!("cannot write output: {err}"))?;
        Ok(if shown.failed() {
            ExitCode::from(EXIT_FINDINGS)
        } else {
            ExitCode::SUCCESS
        })
    }

    fn resolve(&self, path: &Path) -> PathBuf {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.root.join(path)
        }
    }

    /// The baseline in the file. A missing file, or `--update-baseline`, writes the
    /// current findings instead and returns `None` (the run ends there).
    fn file_base(
        path: &Path,
        update: bool,
        report: &CheckReport,
    ) -> Result<Option<Baseline>, String> {
        if !update && let Some(baseline) = BaselineHelpers::read(path).map_err(|e| e.to_string())? {
            return Ok(Some(baseline));
        }
        let snapshot = BaselineHelpers::snapshot(report);
        BaselineHelpers::write(path, &snapshot).map_err(|e| e.to_string())?;
        let count: usize = snapshot.findings.values().sum();
        let mut out = std::io::stdout();
        writeln!(
            out,
            "baseline: wrote {count} finding(s) to {}",
            path.display()
        )
        .map_err(|err| format!("cannot write output: {err}"))?;
        Ok(None)
    }

    /// `connor check --update-coverage`: writes the gaps of the required coverage rules to
    /// [`COVERAGE_FILE`].
    pub fn update_coverage(root: &Path, today: &str) -> Result<ExitCode, String> {
        let options = CheckOptions {
            mode: CheckMode::AllStages,
            today: today.to_string(),
            evidence: EvidenceMode::Cached,
        };
        let report =
            CheckHelpers::run_with(root, &ScipIndex::new(), &options).map_err(|e| e.to_string())?;
        let snapshot = CheckHelpers::coverage_snapshot(&report);
        let path = root.join(COVERAGE_FILE);
        BaselineHelpers::write(&path, &snapshot).map_err(|e| e.to_string())?;
        let count: usize = snapshot.findings.values().sum();
        writeln!(
            std::io::stdout(),
            "coverage: wrote {count} gap(s) to {COVERAGE_FILE}"
        )
        .map_err(|err| format!("cannot write output: {err}"))?;
        Ok(ExitCode::SUCCESS)
    }

    /// New findings, plus warnings (never baselined).
    fn kept(report: &CheckReport, diff: &BaselineDiff) -> Vec<connor_backend::check::Diagnostic> {
        let mut kept = diff.new.clone();
        kept.extend(
            report
                .diagnostics
                .iter()
                .filter(|d| d.code.is_warning())
                .cloned(),
        );
        kept.sort();
        kept
    }

    fn render(
        &self,
        report: &CheckReport,
        diff: &BaselineDiff,
        label: &str,
    ) -> Result<String, String> {
        if self.format == CheckFormat::Json {
            let extra = json!({
                "base": label,
                "new": diff.new.len(),
                "fixed": diff.fixed,
                "unchanged": diff.unchanged,
            });
            return RenderHelpers::json_with_baseline(report, &extra).map_err(|e| e.to_string());
        }
        let mut text = RenderHelpers::text(report);
        text.push_str(&format!(
            "baseline {label}: {} new, {} fixed, {} unchanged\n",
            diff.new.len(),
            diff.fixed.values().sum::<usize>(),
            diff.unchanged
        ));
        for (key, count) in &diff.fixed {
            text.push_str(&format!("fixed: {key} ({count})\n"));
        }
        Ok(text)
    }
}
