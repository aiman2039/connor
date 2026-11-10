//! Findings trend: each full check run saves its finding count per component under the
//! commit it ran on (HEAD), in `.connor-cache/check-history.json`. The chart reads it for
//! the last commits. Old commits are not checked again: a commit with no saved run has
//! no counts.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::{CheckHelpers, CheckMode, CheckReport};
use crate::error::BackendError;
use crate::scip::ScipIndex;
use crate::scope::GitHelpers;

/// The history file format version.
const VERSION: u32 = 1;
/// The most commits the history keeps; the oldest saved runs go first.
const KEEP: usize = 200;
/// The most commits one trend request reads.
const TREND_MAX: usize = 100;

/// The findings of one check run on one commit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    /// When the run was saved (Unix ms).
    pub at_ms: u64,
    /// The run saw uncommitted changes, so it may not match the commit.
    pub dirty: bool,
    /// The index fingerprint of the run.
    pub index: String,
    /// Findings with a component (errors and warnings, after `allow`).
    pub total: usize,
    /// Component folder -> findings; components with none are left out.
    #[cfg_attr(test, ts(type = "Record<string, number>"))]
    pub components: BTreeMap<String, usize>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct HistoryFile {
    version: u32,
    /// Commit sha -> its saved run.
    commits: BTreeMap<String, HistoryEntry>,
}

/// One commit of the trend, oldest first in [`FindingsTrend::commits`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct TrendCommit {
    pub sha: String,
    pub subject: String,
    /// Commit time (Unix seconds).
    pub time: u64,
    /// The saved run, when a full check ran on this commit.
    pub entry: Option<HistoryEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct FindingsTrend {
    pub commits: Vec<TrendCommit>,
}

pub struct CheckHistory;

impl CheckHistory {
    /// Every stage in `workspace_root`, as `GET /api/check` shows it. With `main` (the
    /// server's index of the main tree) the run is saved in the findings trend; a failed
    /// save never fails the check. Without it the run is a thread worktree's: a fresh index
    /// (built or read from that checkout's own cache, like the turn gate), not saved, since
    /// the trend follows the main tree.
    pub fn run_all(
        workspace_root: &Path,
        main: Option<&ScipIndex>,
    ) -> Result<CheckReport, BackendError> {
        let fresh = ScipIndex::new();
        let report =
            CheckHelpers::run(workspace_root, main.unwrap_or(&fresh), CheckMode::AllStages)?;
        if main.is_some()
            && let Err(err) = Self::record(workspace_root, &report)
        {
            tracing::warn!("cannot save the check history: {err}");
        }
        Ok(report)
    }

    /// Saves the report's counts under its HEAD. Returns false (nothing saved) for a run
    /// that stopped before the last stage or outside git. A run with uncommitted changes
    /// does not replace a clean run of the same commit.
    pub fn record(workspace_root: &Path, report: &CheckReport) -> Result<bool, BackendError> {
        let head = report.snapshot.head.as_str();
        if report.stopped_at.is_some() || head.is_empty() {
            return Ok(false);
        }
        let mut components: BTreeMap<String, usize> = BTreeMap::new();
        for d in &report.diagnostics {
            if let Some(component) = &d.component {
                *components.entry(component.clone()).or_insert(0) += 1;
            }
        }
        let entry = HistoryEntry {
            at_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
            dirty: report.snapshot.dirty,
            index: report.snapshot.index.clone(),
            total: components.values().sum(),
            components,
        };
        Self::save(workspace_root, head, entry).map_err(|source| BackendError::Io {
            path: Self::path(workspace_root).display().to_string(),
            source,
        })
    }

    fn save(workspace_root: &Path, head: &str, entry: HistoryEntry) -> std::io::Result<bool> {
        let mut file = Self::load(workspace_root);
        if file
            .commits
            .get(head)
            .is_some_and(|old| !old.dirty && entry.dirty)
        {
            return Ok(false);
        }
        file.version = VERSION;
        file.commits.insert(head.to_string(), entry);
        while file.commits.len() > KEEP {
            let oldest = file
                .commits
                .iter()
                .min_by_key(|(_, e)| e.at_ms)
                .map(|(sha, _)| sha.clone());
            if let Some(sha) = oldest {
                file.commits.remove(&sha);
            }
        }
        let path = Self::path(workspace_root);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        let text = serde_json::to_string(&file).map_err(std::io::Error::other)?;
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &path)?;
        Ok(true)
    }

    /// The last `limit` commits on HEAD's first-parent line, oldest first, each with its
    /// saved run. Empty outside git.
    pub fn trend(workspace_root: &Path, limit: usize) -> FindingsTrend {
        let file = Self::load(workspace_root);
        let output = GitHelpers::command(workspace_root)
            .args([
                "log",
                "--first-parent",
                &format!("-n{}", limit.clamp(1, TREND_MAX)),
                "--format=%H%x1f%ct%x1f%s",
                "HEAD",
                "--",
            ])
            .output()
            .ok()
            .filter(|o| o.status.success());
        let text = output.map_or(String::new(), |o| {
            String::from_utf8_lossy(&o.stdout).to_string()
        });
        let mut commits: Vec<TrendCommit> = text
            .lines()
            .filter_map(|line| {
                let mut parts = line.splitn(3, '\u{1f}');
                let sha = parts.next()?.to_string();
                let time = parts.next()?.parse().unwrap_or(0);
                let subject = parts.next().unwrap_or_default().to_string();
                let entry = file.commits.get(&sha).cloned();
                Some(TrendCommit {
                    sha,
                    subject,
                    time,
                    entry,
                })
            })
            .collect();
        commits.reverse();
        FindingsTrend { commits }
    }

    fn load(workspace_root: &Path) -> HistoryFile {
        std::fs::read_to_string(Self::path(workspace_root))
            .ok()
            .and_then(|text| serde_json::from_str::<HistoryFile>(&text).ok())
            .filter(|file| file.version == VERSION)
            .unwrap_or_default()
    }

    fn path(workspace_root: &Path) -> PathBuf {
        workspace_root.join(".connor-cache/check-history.json")
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;
    use crate::check::{CheckHelpers, CheckMode};
    use crate::scip::ScipIndex;

    fn git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "{args:?}");
    }

    fn write(dir: &Path, path: &str, text: &str) {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn entry(dirty: bool, at_ms: u64) -> HistoryEntry {
        HistoryEntry {
            at_ms,
            dirty,
            index: String::new(),
            total: 1,
            components: BTreeMap::from([("a".to_string(), 1)]),
        }
    }

    #[test]
    fn a_dirty_run_does_not_replace_a_clean_one() {
        let dir = crate::scope::TestRepo::new("history-dirty");
        assert!(CheckHistory::save(&dir, "c1", entry(false, 1)).unwrap());
        assert!(!CheckHistory::save(&dir, "c1", entry(true, 2)).unwrap());
        assert!(!CheckHistory::load(&dir).commits["c1"].dirty);
        assert!(CheckHistory::save(&dir, "c2", entry(true, 3)).unwrap());
        assert!(CheckHistory::save(&dir, "c2", entry(false, 4)).unwrap());
        assert_eq!(CheckHistory::load(&dir).commits["c2"].at_ms, 4);
    }

    #[test]
    fn the_history_keeps_the_newest_runs() {
        let dir = crate::scope::TestRepo::new("history-keep");
        for n in 0..=KEEP {
            CheckHistory::save(&dir, &format!("c{n}"), entry(false, n as u64)).unwrap();
        }
        let file = CheckHistory::load(&dir);
        assert_eq!(file.commits.len(), KEEP);
        assert!(!file.commits.contains_key("c0"));
    }

    #[test]
    fn full_runs_are_saved_per_commit_and_read_oldest_first() {
        let dir = crate::scope::TestRepo::new("history-trend");
        git(&dir, &["init", "-q"]);
        git(&dir, &["config", "user.email", "t@t"]);
        git(&dir, &["config", "user.name", "t"]);
        write(&dir, ".gitignore", ".connor-cache/\n");
        write(
            &dir,
            ".connor.jsonc",
            "{ \"title\": \"R\", \"oneLiner\": \"r\" }",
        );
        write(
            &dir,
            "a/.connor.jsonc",
            "{ \"title\": \"A\", \"oneLiner\": \"a\" }",
        );
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "first"]);
        let run = || CheckHelpers::run(&dir, &ScipIndex::new(), CheckMode::AllStages).unwrap();
        assert!(CheckHistory::record(&dir, &run()).unwrap());
        // A source folder with no `.connor.jsonc` is a finding (C0001) of the root.
        write(&dir, "b/main.rs", "fn main() {}\n");
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "second"]);
        let report = run();
        assert!(CheckHistory::record(&dir, &report).unwrap());
        git(&dir, &["commit", "-q", "--allow-empty", "-m", "third"]);

        let trend = CheckHistory::trend(&dir, 10);
        let subjects: Vec<&str> = trend.commits.iter().map(|c| c.subject.as_str()).collect();
        assert_eq!(subjects, ["first", "second", "third"]);
        let first = trend.commits[0].entry.as_ref().unwrap();
        let second = trend.commits[1].entry.as_ref().unwrap();
        assert_eq!(first.total, 0);
        assert!(second.total > first.total, "{second:?}");
        assert!(!second.dirty);
        assert!(
            trend.commits[2].entry.is_none(),
            "no run on the last commit"
        );
        assert_eq!(CheckHistory::trend(&dir, 1).commits.len(), 1);

        let mut partial = report;
        partial.stopped_at = Some(crate::check::Stage::Metadata);
        assert!(!CheckHistory::record(&dir, &partial).unwrap());
    }

    #[test]
    fn outside_git_there_is_no_trend_and_nothing_is_saved() {
        let dir = crate::scope::TestRepo::new("history-nogit");
        write(
            &dir,
            ".connor.jsonc",
            "{ \"title\": \"R\", \"oneLiner\": \"r\" }",
        );
        let report = CheckHelpers::run(&dir, &ScipIndex::new(), CheckMode::AllStages).unwrap();
        assert!(!CheckHistory::record(&dir, &report).unwrap());
        assert!(CheckHistory::trend(&dir, 5).commits.is_empty());
    }
}
