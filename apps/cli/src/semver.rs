//! `connor api semver` and `connor check --semver` (#689): `cargo-semver-checks` against a
//! git baseline, in a trusted repo only and through the agent's OS sandbox (the tool
//! builds rustdoc, which runs the repo's build scripts and proc macros). A missing tool
//! or an untrusted repo is "not checked", never a download.

use std::path::Path;
use std::time::Duration;

use connor_backend::agent::SandboxedEvidence;
use connor_backend::api::{BASELINE_FILE, SEMVER_INSTALL, SemverHelpers, SemverOutcome};
use connor_backend::check::EvidenceRunner;
use connor_backend::scope::{GitHelpers, RepoTrust};
use serde::Serialize;

/// Two builds of rustdoc for every library crate: allow a slow first build.
const TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// The result of one semver check.
#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SemverResult {
    /// Nothing ran: why, and what to do.
    NotChecked { reason: String },
    /// The tool ran against `baseline` (a commit SHA).
    Checked {
        baseline: String,
        #[serde(flatten)]
        outcome: SemverOutcome,
    },
}

impl SemverResult {
    /// 0 = no break, 1 = a break, 2 = not checked or the tool failed.
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Checked {
                outcome: SemverOutcome::Pass,
                ..
            } => 0,
            Self::Checked {
                outcome: SemverOutcome::Breaking { .. },
                ..
            } => super::EXIT_FINDINGS,
            _ => super::EXIT_FAILURE,
        }
    }

    pub fn text(&self) -> String {
        match self {
            Self::NotChecked { reason } => format!("semver: not checked: {reason}\n"),
            Self::Checked { baseline, outcome } => {
                let short = &baseline[..baseline.len().min(12)];
                match outcome {
                    SemverOutcome::Pass => {
                        format!("semver: no change needs a major version since {short}\n")
                    }
                    SemverOutcome::Failed { reason } => {
                        format!("semver: cargo-semver-checks failed against {short}:\n{reason}\n")
                    }
                    SemverOutcome::Breaking { breaks } => {
                        let mut out = format!(
                            "semver: major: {} breaking change(s) since {short}\n",
                            breaks.len()
                        );
                        for b in breaks {
                            let krate = b.krate.as_deref().unwrap_or("?");
                            out.push_str(&format!("  ! {krate} {}: {}\n", b.lint, b.summary));
                            for item in &b.items {
                                out.push_str(&format!("      {item}\n"));
                            }
                        }
                        out
                    }
                }
            }
        }
    }
}

pub struct SemverRun;

impl SemverRun {
    /// Checks the workspace at `root` against `baseline` (a git ref), or by default the
    /// last commit that changed `connor-api.json` (the approved snapshot).
    pub fn run(root: &Path, baseline: Option<&str>) -> SemverResult {
        Self::run_with(
            root,
            baseline,
            SemverHelpers::find_tool_from_env().as_deref(),
            &SandboxedEvidence::new(root),
        )
    }

    fn run_with(
        root: &Path,
        baseline: Option<&str>,
        tool: Option<&Path>,
        runner: &dyn EvidenceRunner,
    ) -> SemverResult {
        let not_checked = |reason: String| SemverResult::NotChecked { reason };
        if !RepoTrust::is_trusted(root) {
            return not_checked(RepoTrust::refusal(root));
        }
        if !root.join("Cargo.toml").is_file() {
            return not_checked("no Cargo.toml at the repo root".to_string());
        }
        let Some(tool) = tool else {
            return not_checked(format!(
                "cargo-semver-checks is not installed (Connor does not download it); install it with `{SEMVER_INSTALL}`"
            ));
        };
        let rev = match Self::baseline(root, baseline) {
            Ok(rev) => rev,
            Err(reason) => return not_checked(reason),
        };
        let argv = SemverHelpers::argv(tool, &rev);
        let outcome = match runner.run(&argv, root, TIMEOUT) {
            Ok(out) => SemverHelpers::parse(out.success, &out.text),
            Err(reason) => SemverOutcome::Failed { reason },
        };
        SemverResult::Checked {
            baseline: rev,
            outcome,
        }
    }

    /// The baseline commit: `given` resolved to a SHA, else the last commit that changed
    /// `connor-api.json`.
    fn baseline(root: &Path, given: Option<&str>) -> Result<String, String> {
        let (args, what): (Vec<String>, String) = match given {
            Some(rev) => (
                vec![
                    "rev-parse".to_string(),
                    "--verify".to_string(),
                    "--quiet".to_string(),
                    "--end-of-options".to_string(),
                    format!("{rev}^{{commit}}"),
                ],
                format!("`--baseline {rev}` is not a commit"),
            ),
            None => (
                vec![
                    "log".to_string(),
                    "-1".to_string(),
                    "--format=%H".to_string(),
                    "--".to_string(),
                    BASELINE_FILE.to_string(),
                ],
                format!(
                    "no commit has {BASELINE_FILE} (approve with `connor api snapshot` and commit it), or pass `--baseline <ref>`"
                ),
            ),
        };
        let out = GitHelpers::command(root)
            .args(&args)
            .output()
            .map_err(|err| format!("cannot run git: {err}"))?;
        let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !out.status.success() || sha.is_empty() {
            return Err(what);
        }
        Ok(sha)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use connor_backend::check::RunOutput;
    use std::sync::Mutex;

    /// Records each command instead of running it.
    #[derive(Default)]
    struct Recorder(Mutex<Vec<Vec<String>>>);

    impl EvidenceRunner for Recorder {
        fn run(&self, argv: &[String], _: &Path, _: Duration) -> Result<RunOutput, String> {
            self.0.lock().unwrap().push(argv.to_vec());
            Ok(RunOutput {
                success: true,
                text: String::new(),
            })
        }
    }

    // The untrusted path runs the binary without the trust variable:
    // `tests/it/cases/semver.rs`.
    #[test]
    fn a_missing_tool_is_not_checked_and_runs_nothing() {
        let dir = connor_backend::scope::TestRepo::new("semver-missing").canonical();
        std::fs::write(dir.join("Cargo.toml"), "[workspace]\n").unwrap();
        let runner = Recorder::default();
        let result = SemverRun::run_with(&dir, None, None, &runner);
        let text = result.text();
        assert!(text.contains("not installed"), "{text}");
        assert!(text.contains(SEMVER_INSTALL), "{text}");
        assert_eq!(result.exit_code(), crate::EXIT_FAILURE);
        assert!(runner.0.lock().unwrap().is_empty());
    }

    #[test]
    fn a_baseline_that_is_not_a_commit_is_not_checked() {
        let dir = connor_backend::scope::TestRepo::new("semver-ref").canonical();
        std::fs::write(dir.join("Cargo.toml"), "[workspace]\n").unwrap();
        let runner = Recorder::default();
        let tool = Path::new("/bin/cargo-semver-checks");
        let result = SemverRun::run_with(&dir, Some("--output=x"), Some(tool), &runner);
        assert!(
            result.text().contains("is not a commit"),
            "{}",
            result.text()
        );
        assert!(runner.0.lock().unwrap().is_empty());
    }
}
