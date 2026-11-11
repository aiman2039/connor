//! Git status of the working tree for the web file tree: one entry per path that
//! `git status --porcelain -z --ignored` lists (read-only; it changes nothing).

use std::path::Path;

use serde::Serialize;

use crate::error::BackendError;
use crate::scope::GitHelpers;

/// The status the file tree shows for one path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "lowercase")]
pub enum TreeGitStatus {
    Added,
    Modified,
    Deleted,
    Untracked,
    Ignored,
}

/// One path of `git status`: a file, or a folder (`dir`) that is untracked or ignored as a whole.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct TreeStatusEntry {
    /// Workspace-relative path with `/`, without a trailing `/`.
    pub path: String,
    pub dir: bool,
    pub status: TreeGitStatus,
}

/// `GET /api/explore/status`: the git status of the workspace root.
#[derive(Clone, Debug, Default, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct TreeStatus {
    /// False when the root is not a git checkout (then `entries` is empty).
    pub git: bool,
    pub entries: Vec<TreeStatusEntry>,
}

pub struct TreeStatusHelpers;

impl TreeStatusHelpers {
    /// The status of the checkout at `root`, with paths relative to `root` (which may be a
    /// subfolder of the repo). Not a checkout gives `git: false`.
    pub fn status(root: &Path) -> Result<TreeStatus, BackendError> {
        let Some(prefix) = Self::git(root, &["rev-parse", "--show-prefix"])? else {
            return Ok(TreeStatus::default());
        };
        let porcelain = Self::git(
            root,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--ignored",
                "--untracked-files=normal",
                "--",
                ".",
            ],
        )?
        .unwrap_or_default();
        let prefix = prefix.trim_end_matches(['\n', '\r']);
        let entries = Self::parse(&porcelain)
            .into_iter()
            .filter_map(|mut entry| {
                entry.path = entry.path.strip_prefix(prefix)?.to_string();
                (!entry.path.is_empty()).then_some(entry)
            })
            .collect();
        Ok(TreeStatus { git: true, entries })
    }

    /// The output of `git <args>` in `root`, or `None` when git fails (not a checkout).
    fn git(root: &Path, args: &[&str]) -> Result<Option<String>, BackendError> {
        let output = GitHelpers::command(root)
            .args(args)
            .output()
            .map_err(|source| BackendError::Io {
                path: root.display().to_string(),
                source,
            })?;
        Ok(output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).to_string()))
    }

    /// Entries of `git status --porcelain=v1 -z`; a rename or copy gives its new path
    /// (the old path is the next field).
    pub fn parse(porcelain: &str) -> Vec<TreeStatusEntry> {
        let mut fields = porcelain.split('\0').filter(|field| !field.is_empty());
        let mut entries = Vec::new();
        while let Some(field) = fields.next() {
            let (Some(code), Some(path)) = (field.get(..2), field.get(3..)) else {
                continue;
            };
            if code.starts_with('R') || code.starts_with('C') {
                fields.next();
            }
            entries.push(TreeStatusEntry {
                path: path.trim_end_matches('/').to_string(),
                dir: path.ends_with('/'),
                status: Self::status_of(code),
            });
        }
        entries
    }

    /// The `XY` code as one status: the work tree side wins over the index side.
    fn status_of(code: &str) -> TreeGitStatus {
        match code {
            "??" => TreeGitStatus::Untracked,
            "!!" => TreeGitStatus::Ignored,
            _ if code.contains('D') => TreeGitStatus::Deleted,
            _ if code.ends_with('M') || code.contains('U') => TreeGitStatus::Modified,
            _ if code.starts_with(['A', 'R', 'C']) => TreeGitStatus::Added,
            _ => TreeGitStatus::Modified,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    #[test]
    fn parses_porcelain_codes_renames_and_folders() {
        let porcelain =
            " M a.rs\0A  b.rs\0R  new.rs\0old.rs\0 D gone.rs\0?? tmp/\0!! target/\0UU c.rs\0";
        let entries = TreeStatusHelpers::parse(porcelain);
        let pairs: Vec<(&str, bool, TreeGitStatus)> = entries
            .iter()
            .map(|entry| (entry.path.as_str(), entry.dir, entry.status))
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("a.rs", false, TreeGitStatus::Modified),
                ("b.rs", false, TreeGitStatus::Added),
                ("new.rs", false, TreeGitStatus::Added),
                ("gone.rs", false, TreeGitStatus::Deleted),
                ("tmp", true, TreeGitStatus::Untracked),
                ("target", true, TreeGitStatus::Ignored),
                ("c.rs", false, TreeGitStatus::Modified),
            ]
        );
    }

    #[test]
    fn reads_the_status_of_a_real_checkout() {
        let dir = crate::scope::TestRepo::new("tree-status");
        let run = |args: &[&str]| {
            let ok = Command::new("git")
                .args(args)
                .current_dir(&dir)
                .output()
                .is_ok_and(|out| out.status.success());
            assert!(ok, "{args:?}");
        };
        run(&["init", "-q"]);
        run(&["config", "user.email", "t@t"]);
        run(&["config", "user.name", "t"]);
        std::fs::write(dir.join(".gitignore"), "out/\n").unwrap();
        std::fs::write(dir.join("kept.rs"), "1").unwrap();
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/inner.rs"), "1").unwrap();
        run(&["add", "-A"]);
        run(&["commit", "-qm", "one"]);
        std::fs::write(dir.join("kept.rs"), "2").unwrap();
        std::fs::write(dir.join("new.rs"), "n").unwrap();
        std::fs::create_dir_all(dir.join("out")).unwrap();
        std::fs::write(dir.join("out/x"), "x").unwrap();
        let status = TreeStatusHelpers::status(&dir).unwrap();
        assert!(status.git);
        let find = |path: &str| {
            status
                .entries
                .iter()
                .find(|e| e.path == path)
                .map(|e| e.status)
        };
        assert_eq!(find("kept.rs"), Some(TreeGitStatus::Modified));
        assert_eq!(find("new.rs"), Some(TreeGitStatus::Untracked));
        assert_eq!(find("out"), Some(TreeGitStatus::Ignored));

        std::fs::write(dir.join("sub/inner.rs"), "2").unwrap();
        let inner = TreeStatusHelpers::status(&dir.join("sub")).unwrap();
        let paths: Vec<&str> = inner.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, vec!["inner.rs"]);

        let plain = crate::scope::TestRepo::new("tree-status-plain");
        let status = TreeStatusHelpers::status(&plain).unwrap();
        assert!(!status.git && status.entries.is_empty());
    }
}
