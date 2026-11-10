//! Runs `holds` evidence tests through the same OS sandbox as the agent's commands: the
//! repo is read-only except `target` (a test cannot write `.connor-cache`, where its own
//! pass is kept); temp dirs and the toolchain caches are writable. With no sandbox on the machine the tests run unsandboxed.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::sandbox::Sandbox;
use super::tools::ToolHelpers;
use crate::check::{CheckHelpers, EvidenceMode, EvidenceRunner, RunOutput};
use crate::process::{MAX_STREAM_BYTES, ProcessError, ProcessHelpers, ProcessRequest};

/// The evidence runner of `connor check --evidence`, the turn gate and the web UI.
pub struct SandboxedEvidence {
    root: PathBuf,
}

impl SandboxedEvidence {
    /// A runner for the repo at `root` (canonical).
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
        }
    }

    /// The evidence mode of the turn gate: run the `holds` tests of the components a turn
    /// touched (the deepest component that holds each file), in the sandbox. A failing
    /// test is C0032, new by definition: the baseline check runs no tests.
    pub fn for_touched(workspace_root: &Path, touched: &[String]) -> EvidenceMode {
        let folders = CheckHelpers::layout(workspace_root)
            .map(|layout| layout.components)
            .unwrap_or_default();
        let mut only: Vec<String> = touched
            .iter()
            .filter_map(|file| {
                folders
                    .iter()
                    .filter(|f| *f == "." || file.starts_with(&format!("{f}/")))
                    .max_by_key(|f| (f.as_str() != ".", f.len()))
                    .cloned()
            })
            .collect();
        only.sort();
        only.dedup();
        EvidenceMode::Run {
            runner: std::sync::Arc::new(Self::new(workspace_root)),
            only: Some(only),
        }
    }
}

impl EvidenceRunner for SandboxedEvidence {
    fn run(&self, argv: &[String], cwd: &Path, timeout: Duration) -> Result<RunOutput, String> {
        // A scope the policy keeps read-only: the tests get no writable repo folder but `target`.
        let policy = ToolHelpers::policy(&self.root, self.root.join(".connor-cache"));
        let wrapped = Sandbox::detect().wrap(argv, &policy);
        let output = ProcessHelpers::run_blocking(ProcessRequest {
            argv: &wrapped,
            cwd,
            stdin: None,
            env: &[],
            timeout,
            max_stream_bytes: MAX_STREAM_BYTES,
        })
        .map_err(|err| match err {
            ProcessError::TimedOut => format!("timed out after {}s", timeout.as_secs()),
            other => format!("cannot run `{}`: {other}", argv.join(" ")),
        })?;
        Ok(RunOutput {
            success: output.status.success(),
            text: output.text(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gate_runs_the_evidence_of_the_touched_components() {
        let root = crate::scope::TestRepo::new("gate-evidence");
        for folder in [".", "a", "a/b", "c"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
            std::fs::write(
                root.join(folder).join(".connor.jsonc"),
                "{ \"title\": \"T\", \"oneLiner\": \"O\" }\n",
            )
            .unwrap();
        }
        let touched = ["a/x.rs".to_string(), "a/b/y.rs".to_string()];
        match SandboxedEvidence::for_touched(&root, &touched) {
            EvidenceMode::Run { only, .. } => {
                assert_eq!(only, Some(vec!["a".to_string(), "a/b".to_string()]));
            }
            other @ EvidenceMode::Cached => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_command_runs_and_reports_its_exit() {
        let dir = crate::scope::TestRepo::new("evidence-runner").canonical();
        let runner = SandboxedEvidence::new(&dir);
        let argv = |cmd: &str| ["sh", "-c", cmd].map(String::from);
        let ok = runner
            .run(&argv("echo fine"), &dir, Duration::from_secs(20))
            .unwrap();
        assert!(ok.success && ok.text.contains("fine"), "{}", ok.text);
        let bad = runner
            .run(
                &argv("echo broke >&2; exit 3"),
                &dir,
                Duration::from_secs(20),
            )
            .unwrap();
        assert!(!bad.success && bad.text.contains("broke"), "{}", bad.text);
    }
}
