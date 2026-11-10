//! Change heat: how many files changed per component in a git range.

use std::collections::BTreeMap;
use std::path::Path;
#[cfg(test)]
use std::process::Command;

use serde::Serialize;

use crate::error::BackendError;
use crate::scope::{META_FILE, ScopeHelpers};

#[derive(Debug, Serialize, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct HeatReport {
    /// Human-readable range, e.g. `HEAD~10..working tree`.
    pub range: String,
    /// Changed-file count per component folder (only components with changes).
    #[cfg_attr(test, ts(type = "Record<string, number>"))]
    pub components: BTreeMap<String, usize>,
}

pub struct HeatHelpers;

impl HeatHelpers {
    /// Files changed in the last `commits` commits plus uncommitted and untracked changes,
    /// attributed to the deepest `.connor.jsonc` component. Empty when git is unavailable.
    pub fn heat(workspace_root: &Path, commits: usize) -> Result<HeatReport, BackendError> {
        let git = |args: &[&str]| -> Option<String> {
            crate::scope::GitHelpers::command(workspace_root)
                .args(args)
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        };
        let depth: usize = git(&["rev-list", "--count", "HEAD"])
            .and_then(|n| n.trim().parse().ok())
            .unwrap_or(0);
        let back = commits.min(depth.saturating_sub(1));
        let mut files: Vec<String> = Vec::new();
        if back > 0 {
            files.extend(
                git(&["diff", "--name-only", &format!("HEAD~{back}"), "HEAD"])
                    .unwrap_or_default()
                    .lines()
                    .map(str::to_string),
            );
        }
        files.extend(
            git(&["diff", "--name-only", "HEAD"])
                .unwrap_or_default()
                .lines()
                .map(str::to_string),
        );
        files.extend(
            git(&["ls-files", "--others", "--exclude-standard"])
                .unwrap_or_default()
                .lines()
                .map(str::to_string),
        );
        files.sort();
        files.dedup();
        let components: Vec<String> = ScopeHelpers::walk_folders(workspace_root)?
            .into_iter()
            .filter(|f| workspace_root.join(f).join(META_FILE).is_file())
            .collect();
        let mut counts = BTreeMap::new();
        for file in &files {
            let owner = components
                .iter()
                .filter(|c| c.as_str() == "." || file.starts_with(&format!("{c}/")))
                .max_by_key(|c| {
                    if c.as_str() == "." {
                        0
                    } else {
                        c.split('/').count()
                    }
                });
            if let Some(owner) = owner {
                *counts.entry(owner.clone()).or_insert(0) += 1;
            }
        }
        Ok(HeatReport {
            range: if back > 0 {
                format!("HEAD~{back}..working tree")
            } else {
                "working tree".to_string()
            },
            components: counts,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_changed_files_per_component() {
        let dir = crate::scope::TestRepo::new("heat");
        std::fs::create_dir_all(dir.join("a/src")).unwrap();
        let run = |args: &[&str]| {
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
        run(&["init", "-q"]);
        run(&["config", "user.email", "t@t"]);
        run(&["config", "user.name", "t"]);
        std::fs::write(dir.join(".connor.jsonc"), "{}").unwrap();
        std::fs::write(dir.join("a/.connor.jsonc"), "{}").unwrap();
        std::fs::write(dir.join("a/src/x.rs"), "1").unwrap();
        run(&["add", "-A"]);
        run(&["commit", "-qm", "one"]);
        std::fs::write(dir.join("a/src/x.rs"), "2").unwrap();
        std::fs::write(dir.join("README.md"), "r").unwrap();
        run(&["commit", "-qam", "two"]);
        std::fs::write(dir.join("a/src/y.rs"), "new").unwrap();
        let report = HeatHelpers::heat(&dir, 10).unwrap();
        assert_eq!(report.range, "HEAD~1..working tree");
        assert_eq!(
            report.components,
            BTreeMap::from([(".".to_string(), 1), ("a".to_string(), 2)])
        );
    }
}
