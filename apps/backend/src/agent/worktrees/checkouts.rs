//! Every linked worktree git knows of, also those Connor did not make.

use std::path::{Path, PathBuf};

use super::scripts::WorktreeScriptHelpers;
use super::worktree::{ThreadWorktree, WORKTREES_DIR, WorktreeError, WorktreeHelpers};

/// One entry of `git worktree list`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Checkout {
    pub path: PathBuf,
    /// `None` = detached HEAD (also during a rebase).
    pub branch: Option<String>,
    pub head: String,
    /// Why it is locked; empty when no reason was given.
    pub locked: Option<String>,
}

/// What `git status` says of a checkout.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckoutStatus {
    /// Files with uncommitted changes (untracked files count).
    pub uncommitted: usize,
    /// Ignored files and folders (a folder ends with `/`), relative to the checkout.
    pub ignored: Vec<String>,
}

impl Checkout {
    /// The main checkout, then its linked worktrees.
    pub fn list(root: &Path) -> Result<(PathBuf, Vec<Self>), WorktreeError> {
        let text = WorktreeHelpers::git(root, &["worktree", "list", "--porcelain", "-z"])?;
        let mut all = Self::parse(&text).into_iter();
        let main = all.next().map_or_else(|| root.to_path_buf(), |c| c.path);
        Ok((main, all.collect()))
    }

    fn parse(text: &str) -> Vec<Self> {
        let mut all: Vec<Self> = Vec::new();
        for line in text.split('\0') {
            let (key, value) = line.split_once(' ').unwrap_or((line, ""));
            if key == "worktree" {
                all.push(Self {
                    path: PathBuf::from(value),
                    ..Self::default()
                });
                continue;
            }
            let Some(last) = all.last_mut() else { continue };
            match key {
                "HEAD" => last.head = value.to_string(),
                "branch" => {
                    let name = value.strip_prefix("refs/heads/").unwrap_or(value);
                    last.branch = Some(name.to_string());
                }
                "locked" => last.locked = Some(value.to_string()),
                _ => {}
            }
        }
        all
    }

    /// Connor made it: it is in the `.connor-state/worktrees` of a checkout.
    pub fn is_connors(&self) -> bool {
        WorktreeHelpers::main_root(&self.path) != self.path
    }

    pub fn status(&self) -> Result<CheckoutStatus, WorktreeError> {
        let args = [
            "status",
            "--porcelain",
            "-z",
            "--ignored",
            "--untracked-files=normal",
        ];
        Ok(Self::parse_status(&WorktreeHelpers::git(
            &self.path, &args,
        )?))
    }

    fn parse_status(text: &str) -> CheckoutStatus {
        let mut status = CheckoutStatus::default();
        let mut fields = text.split('\0').filter(|field| !field.is_empty());
        while let Some(field) = fields.next() {
            let (kind, path) = field.split_at_checked(3).unwrap_or((field, ""));
            if kind == "!! " {
                status.ignored.push(path.to_string());
                continue;
            }
            status.uncommitted += 1;
            // The old name of a rename or a copy is a field of its own.
            if kind.contains(['R', 'C']) {
                fields.next();
            }
        }
        status
    }

    /// Removes the folder, or the entry of a folder that is gone; the branch stays. Git
    /// refuses uncommitted changes and a lock. Connor's own also run their archive script
    /// and free their ports.
    pub fn remove(&self, main: &Path) -> Result<(), WorktreeError> {
        let id = self.path.file_name().unwrap_or_default().to_string_lossy();
        let owner = WorktreeHelpers::main_root(&self.path);
        if self.is_connors() && self.path.is_dir() {
            let worktree = ThreadWorktree {
                path: format!("{WORKTREES_DIR}/{id}"),
                branch: self.branch.clone().unwrap_or_default(),
                base: self.head.clone(),
            };
            return WorktreeHelpers::remove(&owner, &worktree, false);
        }
        let path = self.path.display().to_string();
        WorktreeHelpers::git(main, &["worktree", "remove", "--", &path])?;
        if self.is_connors() {
            WorktreeScriptHelpers::forget(&owner, &id);
        }
        Ok(())
    }

    pub fn unlock(&self, main: &Path) -> Result<(), WorktreeError> {
        let path = self.path.display().to_string();
        WorktreeHelpers::git(main, &["worktree", "unlock", "--", &path]).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_and_status_are_parsed() {
        let text = "worktree /r\0HEAD a\0branch refs/heads/main\0\0worktree /r/x y\0HEAD b\0branch refs/heads/f/1\0locked agent (pid 7 start)\0\0worktree /r/z\0HEAD c\0detached\0locked\0\0";
        let all = Checkout::parse(text);
        assert_eq!(all.len(), 3);
        assert_eq!(all[1].path, Path::new("/r/x y"));
        assert_eq!(all[1].branch.as_deref(), Some("f/1"));
        assert_eq!(all[1].locked.as_deref(), Some("agent (pid 7 start)"));
        assert_eq!(
            (&all[2].branch, all[2].locked.as_deref()),
            (&None, Some(""))
        );
        let status = Checkout::parse_status("R  new\0old\0?? n\0!! target/\0!! .env\0");
        assert_eq!(status.uncommitted, 2);
        assert_eq!(status.ignored, ["target/", ".env"]);
    }
}
