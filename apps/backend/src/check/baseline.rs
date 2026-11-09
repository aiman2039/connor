//! `connor check --baseline` / `--new-since`: compare findings with a snapshot, by key
//! (code, component, target), so moving a line does not make a finding new.

use std::collections::BTreeMap;
use std::path::Path;
#[cfg(test)]
use std::process::Command;

use serde::{Deserialize, Serialize};

use super::{CheckHelpers, CheckMode, CheckReport, Diagnostic};
use crate::error::BackendError;
use crate::scip::ScipIndex;
use crate::scope::ScopeHelpers;

/// The baseline file format version.
const VERSION: u32 = 1;

/// Failing findings at one point in time: key to how many findings have that key.
/// Warnings are not in a baseline; they never fail the check.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Baseline {
    pub version: u32,
    pub findings: BTreeMap<String, usize>,
}

/// A report compared with a [`Baseline`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BaselineDiff {
    /// Findings the baseline does not have, in report order.
    pub new: Vec<Diagnostic>,
    /// Keys the baseline has more of than the report, with how many went away.
    pub fixed: BTreeMap<String, usize>,
    /// Findings the baseline already has.
    pub unchanged: usize,
}

pub struct BaselineHelpers;

impl BaselineHelpers {
    /// The failing findings of `report` as a baseline.
    pub fn snapshot(report: &CheckReport) -> Baseline {
        let mut findings = BTreeMap::new();
        for d in report.diagnostics.iter().filter(|d| !d.code.is_warning()) {
            *findings.entry(d.key()).or_default() += 1;
        }
        Baseline {
            version: VERSION,
            findings,
        }
    }

    /// `None` when the file does not exist.
    pub fn read(path: &Path) -> Result<Option<Baseline>, BackendError> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(source) => {
                return Err(BackendError::Io {
                    path: path.display().to_string(),
                    source,
                });
            }
        };
        let baseline: Baseline =
            serde_json::from_str(&text).map_err(|err| BackendError::BadRequest {
                reason: format!("baseline `{}` is not valid: {err}", path.display()),
            })?;
        if baseline.version != VERSION {
            return Err(BackendError::BadRequest {
                reason: format!(
                    "baseline `{}` has version {}; this connor reads version {VERSION}",
                    path.display(),
                    baseline.version
                ),
            });
        }
        Ok(Some(baseline))
    }

    /// Stable, sorted JSON, so the file diffs well in a repo.
    pub fn write(path: &Path, baseline: &Baseline) -> Result<(), BackendError> {
        let mut text =
            serde_json::to_string_pretty(baseline).map_err(|err| BackendError::BadRequest {
                reason: format!("cannot serialize the baseline: {err}"),
            })?;
        text.push('\n');
        std::fs::write(path, text).map_err(|source| BackendError::Io {
            path: path.display().to_string(),
            source,
        })
    }

    /// Splits the failing findings of a report into new and already known.
    pub fn compare(baseline: &Baseline, diagnostics: &[Diagnostic]) -> BaselineDiff {
        let mut remaining = baseline.findings.clone();
        let mut new = Vec::new();
        let mut unchanged = 0;
        for d in diagnostics.iter().filter(|d| !d.code.is_warning()) {
            match remaining.get_mut(&d.key()) {
                Some(count) if *count > 0 => {
                    *count -= 1;
                    unchanged += 1;
                }
                _ => new.push(d.clone()),
            }
        }
        remaining.retain(|_, count| *count > 0);
        BaselineDiff {
            new,
            fixed: remaining,
            unchanged,
        }
    }

    /// Runs the check at the merge-base of `HEAD` and `rev` in a temporary worktree and
    /// returns its findings as a baseline, plus the base commit.
    pub fn at_merge_base(
        root: &Path,
        scip: &ScipIndex,
        rev: &str,
    ) -> Result<(String, Baseline), BackendError> {
        let sha = Self::merge_base(root, rev)?;
        let baseline = Self::with_worktree(root, &sha, |tmp| {
            let report = CheckHelpers::run(tmp, scip, CheckMode::AllStages)?;
            Ok(Self::snapshot(&report))
        })?;
        Ok((sha, baseline))
    }

    fn merge_base(root: &Path, rev: &str) -> Result<String, BackendError> {
        if rev.is_empty() || rev.starts_with('-') || rev.chars().any(char::is_whitespace) {
            return Err(BackendError::BadRequest {
                reason: format!("invalid revision `{rev}`"),
            });
        }
        let output = Self::git(root, &["merge-base", "HEAD", rev])?;
        if !output.status.success() {
            return Err(BackendError::BadRequest {
                reason: format!(
                    "no merge-base of HEAD and `{rev}`: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ),
            });
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    /// Runs `f` on a temporary checkout of `sha`, and removes it afterwards.
    fn with_worktree<T>(
        root: &Path,
        sha: &str,
        f: impl FnOnce(&Path) -> Result<T, BackendError>,
    ) -> Result<T, BackendError> {
        let tmp = std::env::temp_dir().join(format!(
            "connor-baseline-{}-{}",
            std::process::id(),
            &sha[..12.min(sha.len())]
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let tmp_str = tmp.display().to_string();
        let added = Self::git(
            root,
            &["worktree", "add", "--detach", "--quiet", &tmp_str, sha],
        )?;
        if !added.status.success() {
            return Err(BackendError::Provider {
                reason: format!(
                    "git worktree add failed: {}",
                    String::from_utf8_lossy(&added.stderr).trim()
                ),
            });
        }
        Self::link_node_modules(root, &tmp);
        let result = f(&tmp);
        let _ = Self::git(root, &["worktree", "remove", "--force", &tmp_str]);
        result
    }

    /// A fresh checkout has no `node_modules`, and the TypeScript indexer needs them. Links
    /// each folder's `node_modules` from the main tree; a missing one is the indexer's
    /// usual error.
    fn link_node_modules(root: &Path, tmp: &Path) {
        let Ok(folders) = ScopeHelpers::walk_folders(tmp) else {
            return;
        };
        for folder in folders {
            let source = root.join(&folder).join("node_modules");
            if source.is_dir() {
                #[cfg(unix)]
                let _ = std::os::unix::fs::symlink(&source, tmp.join(&folder).join("node_modules"));
            }
        }
    }

    fn git(root: &Path, args: &[&str]) -> Result<std::process::Output, BackendError> {
        crate::scope::GitHelpers::command(root)
            .args(args)
            .output()
            .map_err(|err| BackendError::Provider {
                reason: format!("cannot run git: {err}"),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Code, Stage};
    use super::*;

    fn finding(code: Code, component: &str, target: &str, line: usize) -> Diagnostic {
        Diagnostic {
            file: format!("{component}/x.rs"),
            line: Some(line),
            code,
            message: "m".to_string(),
            help: None,
            component: Some(component.to_string()),
            target: Some(target.to_string()),
            stage: Stage::Dependencies,
        }
    }

    fn base(entries: &[(&str, usize)]) -> Baseline {
        Baseline {
            version: VERSION,
            findings: entries
                .iter()
                .map(|(k, n)| ((*k).to_string(), *n))
                .collect(),
        }
    }

    fn report(diagnostics: Vec<Diagnostic>) -> CheckReport {
        CheckReport {
            components: Vec::new(),
            diagnostics,
            stopped_at: None,
            index: Vec::new(),
            claims: Vec::new(),
            exceptions: Vec::new(),
            snapshot: Default::default(),
            cycles: Vec::new(),
        }
    }

    #[test]
    fn snapshot_counts_keys_and_skips_warnings() {
        let snapshot = BaselineHelpers::snapshot(&report(vec![
            finding(Code::C0004, "a", "b", 1),
            finding(Code::C0004, "a", "b", 9),
            finding(Code::C0014, "a", "a", 2),
        ]));
        assert_eq!(snapshot, base(&[("C0004|a|b", 2)]));
    }

    #[test]
    fn a_moved_line_is_unchanged_and_extra_findings_are_new() {
        let baseline = base(&[("C0004|a|b", 1), ("C0005|a|c", 1)]);
        let diagnostics = [
            finding(Code::C0004, "a", "b", 40),
            finding(Code::C0004, "a", "b", 41),
            finding(Code::C0010, "a", "z", 3),
            finding(Code::C0014, "a", "a", 2),
        ];
        let diff = BaselineHelpers::compare(&baseline, &diagnostics);
        assert_eq!(diff.unchanged, 1);
        assert_eq!(diff.new, [diagnostics[1].clone(), diagnostics[2].clone()]);
        assert_eq!(diff.fixed, BTreeMap::from([("C0005|a|c".to_string(), 1)]));
    }

    #[test]
    fn a_missing_file_reads_as_none_and_a_written_one_round_trips() {
        let dir = std::env::temp_dir().join(format!("connor-baseline-file-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("b.json");
        let _ = std::fs::remove_file(&path);
        assert_eq!(BaselineHelpers::read(&path).unwrap(), None);
        let baseline = base(&[("C0004|a|b", 2)]);
        BaselineHelpers::write(&path, &baseline).unwrap();
        assert_eq!(BaselineHelpers::read(&path).unwrap(), Some(baseline));
        std::fs::write(&path, "{\"version\":9,\"findings\":{}}").unwrap();
        assert!(
            BaselineHelpers::read(&path)
                .unwrap_err()
                .to_string()
                .contains("version 9")
        );
        std::fs::write(&path, "nope").unwrap();
        assert!(BaselineHelpers::read(&path).is_err());
    }

    #[test]
    fn at_merge_base_checks_the_old_commit_and_cleans_up() {
        let dir = std::env::temp_dir().join(format!("connor-baseline-git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .args(args)
                    .current_dir(&dir)
                    .output()
                    .unwrap()
                    .status
                    .success(),
                "{args:?}"
            );
        };
        let write = |p: &str, c: &str| {
            let path = dir.join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, c).unwrap();
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "t@t"]);
        git(&["config", "user.name", "t"]);
        write(".connor.jsonc", "{ \"title\": \"R\", \"oneLiner\": \"r\" }");
        write("old/Cargo.toml", "[package]\n");
        git(&["add", "-A"]);
        git(&["commit", "-qm", "base"]);
        std::fs::remove_dir_all(dir.join("old")).unwrap();
        write("new/Cargo.toml", "[package]\n");
        git(&["add", "-A"]);
        git(&["commit", "-qm", "head"]);
        let scip = ScipIndex::new();
        let (sha, before) = BaselineHelpers::at_merge_base(&dir, &scip, "HEAD~1").unwrap();
        assert_eq!(sha.len(), 40);
        assert_eq!(before, base(&[("C0001|.|old", 1)]));
        let now = CheckHelpers::run(&dir, &scip, CheckMode::AllStages).unwrap();
        let diff = BaselineHelpers::compare(&before, &now.diagnostics);
        assert_eq!(diff.new.len(), 1);
        assert_eq!(diff.new[0].target.as_deref(), Some("new"));
        assert_eq!(diff.fixed, BTreeMap::from([("C0001|.|old".to_string(), 1)]));
        assert_eq!(diff.unchanged, 0);
        assert!(BaselineHelpers::at_merge_base(&dir, &scip, "--upload-pack=x").is_err());
        let worktrees = Command::new("git")
            .args(["worktree", "list"])
            .current_dir(&dir)
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&worktrees.stdout).lines().count(),
            1,
            "temporary worktree removed"
        );
    }
}
