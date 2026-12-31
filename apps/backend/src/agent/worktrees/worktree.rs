//! One git worktree and branch per agent thread: `.connor-state/worktrees/<id>` on branch
//! `connor/<id>`. The agent's tools, sandbox, checks and hooks run in the worktree, so
//! parallel threads cannot clash. Connor never merges a branch by itself; that is the
//! user's call: `git merge connor/<id>`, a pull request, or "Apply to main checkout"
//! (`apply.rs`: a preview, then only the user's confirm applies it).
//!
//! Worktrees are used only when the workspace root is the git top-level and HEAD has a
//! commit. `CONNOR_WORKTREES=off` turns them off for new threads.
//!
//! A worktree starts from a commit, so spec files (`.connor.md`, `.connor.jsonc`) with
//! uncommitted changes in the main checkout are not in it. Their paths are noted when the
//! worktree is made, and the thread gets one notice at its first run (#648).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::scope::RepoTrust;

use super::scripts::WorktreeScriptHelpers;

/// Folder (repo-relative) that holds the thread worktrees.
pub const WORKTREES_DIR: &str = ".connor-state/worktrees";
/// The diff text is cut after this many bytes.
const MAX_DIFF_BYTES: usize = 2_000_000;
/// A git command still running after this is killed.
const GIT_TIMEOUT: Duration = Duration::from_mins(2);
/// Folder under [`WORKTREES_DIR`] with one note per new worktree whose main checkout had
/// uncommitted spec files; the note goes when the thread has its notice.
const SPEC_NOTES_DIR: &str = ".uncommitted-specs";
/// The notice names this many paths, then counts the rest.
const SPEC_NOTICE_PATHS: usize = 8;

/// The spec files that had uncommitted changes in the main checkout when a worktree was
/// made, so the worktree does not have those changes.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct SpecNote {
    /// The commit the worktree started from.
    base: String,
    /// Repo-relative, sorted.
    paths: Vec<String>,
}

/// Where a thread works. Stored in the thread header.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadWorktree {
    /// Repo-relative path, `.connor-state/worktrees/<id>`.
    pub path: String,
    /// `connor/<id>`.
    pub branch: String,
    /// The commit the branch started from.
    pub base: String,
}

/// What a thread changed against its base commit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeDiff {
    pub branch: String,
    pub base: String,
    /// Repo-relative paths: committed, uncommitted and untracked changes.
    pub files: Vec<String>,
    /// Unified diff text.
    pub diff: String,
    /// The diff was cut at the size limit.
    pub truncated: bool,
    /// Files with uncommitted changes in the worktree (untracked files count).
    pub uncommitted: usize,
}

/// A worktree to create for a new thread.
pub struct NewWorktree<'a> {
    /// Canonical repo root.
    pub root: &'a Path,
    pub thread_id: &'a str,
    /// Branch or commit to start from; `None` = HEAD.
    pub from: Option<&'a str>,
}

#[derive(Debug, thiserror::Error)]
pub enum WorktreeError {
    #[error("git {args} failed in '{dir}': {reason}")]
    Git {
        args: String,
        dir: String,
        reason: String,
    },
    #[error("git {args} in '{dir}' did not finish within {secs}s")]
    Timeout {
        args: String,
        dir: String,
        secs: u64,
    },
    #[error("worktree error on '{path}': {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error(
        "worktree '{path}' has uncommitted changes; commit them, or remove with force to discard them"
    )]
    Dirty { path: String },
    #[error(
        "branch `{branch}` of this thread is gone, so its worktree cannot be restored; fork the thread or start a new one"
    )]
    BranchGone { branch: String },
    #[error("cannot apply to the main checkout: {reason}")]
    ApplyRefused { reason: String },
    #[error("apply to the main checkout: {reason}")]
    ApplyFailed { reason: String },
}

pub struct WorktreeHelpers;

impl WorktreeHelpers {
    /// `false` when `CONNOR_WORKTREES=off`.
    pub fn enabled() -> bool {
        !crate::config::EnvFlag::off("CONNOR_WORKTREES")
    }

    /// Creates the worktree and its branch. `Ok(None)` when worktrees are off, the root is
    /// not a git top-level, or HEAD has no commit: the thread then runs in the main tree.
    pub fn create(input: NewWorktree<'_>) -> Result<Option<ThreadWorktree>, WorktreeError> {
        Self::create_with(input, None)
    }

    /// [`Self::create`] on branch `branch` instead of `connor/<id>`.
    pub fn create_named(
        input: NewWorktree<'_>,
        branch: &str,
    ) -> Result<Option<ThreadWorktree>, WorktreeError> {
        Self::create_with(input, Some(branch))
    }

    fn create_with(
        input: NewWorktree<'_>,
        branch: Option<&str>,
    ) -> Result<Option<ThreadWorktree>, WorktreeError> {
        let NewWorktree {
            root,
            thread_id,
            from,
        } = input;
        if !Self::enabled() || !Self::is_toplevel(root) {
            return Ok(None);
        }
        let base = match from {
            Some(from) => Self::rev_parse(root, from)?,
            None => match Self::rev_parse(root, "HEAD") {
                Ok(base) => base,
                Err(_) => return Ok(None),
            },
        };
        Self::prune(root)?;
        Self::ignore_worktrees_dir(root)?;
        let worktree = ThreadWorktree {
            path: format!("{WORKTREES_DIR}/{thread_id}"),
            branch: branch.map_or_else(|| format!("connor/{thread_id}"), str::to_string),
            base,
        };
        Self::git(
            root,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                &worktree.branch,
                &worktree.path,
                &worktree.base,
            ],
        )?;
        Self::note_uncommitted_specs(root, thread_id, &worktree.base);
        Ok(Some(worktree))
    }

    /// Spec files (`.connor.md`, `.connor.jsonc`) with uncommitted changes in the checkout
    /// at `dir`, repo-relative and sorted. New (untracked) and deleted ones count; ignored
    /// ones do not.
    pub fn uncommitted_specs(dir: &Path) -> Result<Vec<String>, WorktreeError> {
        let status = Self::git(
            dir,
            &[
                "status",
                "--porcelain",
                "-z",
                "--untracked-files=all",
                "--",
                ":(glob)**/.connor.md",
                ":(glob)**/.connor.jsonc",
            ],
        )?;
        let mut paths = Self::status_paths(&status);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }

    /// Saves the note for the new worktree `thread_id` when the main checkout has
    /// uncommitted spec files. A failure only gives a log line: the worktree is made.
    fn note_uncommitted_specs(root: &Path, thread_id: &str, base: &str) {
        let paths = match Self::uncommitted_specs(root) {
            Ok(paths) if paths.is_empty() => return,
            Ok(paths) => paths,
            Err(err) => {
                tracing::warn!("cannot look for uncommitted spec files: {err}");
                return;
            }
        };
        let note = SpecNote {
            base: base.to_string(),
            paths,
        };
        let file = Self::spec_note_path(root, thread_id);
        let saved = serde_json::to_vec(&note)
            .map_err(|err| err.to_string())
            .and_then(|bytes| {
                crate::scope::AtomicFile::write(&file, &bytes).map_err(|err| err.to_string())
            });
        if let Err(err) = saved {
            tracing::warn!("cannot save {}: {err}", file.display());
        }
    }

    fn spec_note_path(root: &Path, thread_id: &str) -> PathBuf {
        root.join(WORKTREES_DIR)
            .join(SPEC_NOTES_DIR)
            .join(format!("{thread_id}.json"))
    }

    /// The notice for the thread whose worktree is `thread_root`: the main checkout had
    /// uncommitted spec files when the worktree was made. Given once: the note is removed.
    /// `None` outside a thread worktree and when there is no note.
    pub fn take_spec_notice(thread_root: &Path) -> Option<String> {
        let main = Self::main_root(thread_root);
        if main == thread_root {
            return None;
        }
        let file = Self::spec_note_path(&main, &thread_root.file_name()?.to_string_lossy());
        let text = std::fs::read_to_string(&file).ok()?;
        let _ = std::fs::remove_file(&file);
        let note: SpecNote = serde_json::from_str(&text).ok()?;
        Some(Self::spec_notice(&note))
    }

    fn spec_notice(note: &SpecNote) -> String {
        let shown: Vec<String> = note
            .paths
            .iter()
            .take(SPEC_NOTICE_PATHS)
            .map(|path| format!("`{path}`"))
            .collect();
        let more = match note.paths.len().saturating_sub(SPEC_NOTICE_PATHS) {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        let base: String = note.base.chars().take(12).collect();
        format!(
            "Warning: the main checkout has uncommitted spec changes, and this thread's worktree does not have them (it starts from commit {base}): {}{more}. The agent, the turn gate and `connor check` in this thread use the committed specs. To use the changes, commit them in the main checkout and start a new thread, or start the thread without a worktree (`--no-worktree`).",
            shown.join(", ")
        )
    }

    /// The main repo root for a thread root: `<root>` for `<root>/.connor-state/worktrees/<id>`,
    /// else `thread_root` itself.
    pub fn main_root(thread_root: &Path) -> PathBuf {
        let worktrees = Path::new(WORKTREES_DIR);
        thread_root
            .parent()
            .filter(|parent| parent.ends_with(worktrees))
            .and_then(|_| {
                thread_root
                    .ancestors()
                    .nth(worktrees.components().count() + 1)
            })
            .unwrap_or(thread_root)
            .to_path_buf()
    }

    /// The checkout whose `.connor-state/worktrees` holds the thread's worktree. Checkouts of
    /// one repo share their threads (#910), so a thread seen from `root` may have its worktree
    /// in another one; git's own list of the main checkout says where. `root` when the
    /// worktree is there or nowhere.
    pub fn owner(root: &Path, worktree: &ThreadWorktree) -> PathBuf {
        let rel = Path::new(&worktree.path);
        if root.join(rel).is_dir() {
            return root.to_path_buf();
        }
        std::fs::read_dir(RepoTrust::main_root(root).join(".git/worktrees"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let text = std::fs::read_to_string(entry.path().join("gitdir")).ok()?;
                // Relative to git's folder with `worktree.useRelativePaths`.
                let dot_git = entry.path().join(text.trim()).canonicalize().ok()?;
                dot_git.parent().map(Path::to_path_buf)
            })
            .filter(|dir| dir.ends_with(rel))
            .find_map(|dir| {
                dir.ancestors()
                    .nth(rel.components().count())
                    .map(Path::to_path_buf)
            })
            .unwrap_or_else(|| root.to_path_buf())
    }

    /// The folder the thread works in: its worktree, or `root` for threads without one.
    /// A missing worktree folder is pruned and restored from the thread's branch.
    pub fn thread_root(
        root: &Path,
        worktree: Option<&ThreadWorktree>,
    ) -> Result<PathBuf, WorktreeError> {
        let Some(worktree) = worktree else {
            return Ok(root.to_path_buf());
        };
        let root = &Self::owner(root, worktree);
        let dir = root.join(&worktree.path);
        if !dir.is_dir() {
            Self::restore(root, worktree)?;
        }
        dir.canonicalize().map_err(|source| WorktreeError::Io {
            path: dir.display().to_string(),
            source,
        })
    }

    /// The worktree folder exists.
    pub fn exists(root: &Path, worktree: &ThreadWorktree) -> bool {
        Self::owner(root, worktree).join(&worktree.path).is_dir()
    }

    /// The worktree has changes that are not committed (untracked files count).
    pub fn is_dirty(root: &Path, worktree: &ThreadWorktree) -> Result<bool, WorktreeError> {
        Ok(Self::uncommitted(root, worktree)? > 0)
    }

    /// How many files have uncommitted changes (untracked files count). 0 when the
    /// worktree folder is gone.
    pub fn uncommitted(root: &Path, worktree: &ThreadWorktree) -> Result<usize, WorktreeError> {
        let dir = Self::owner(root, worktree).join(&worktree.path);
        if !dir.is_dir() {
            return Ok(0);
        }
        let status = Self::git(&dir, &["status", "--porcelain", "-z"])?;
        Ok(Self::status_entries(&status))
    }

    /// Paths with uncommitted changes (untracked files count) in the checkout at `dir`,
    /// repo-relative; a rename or copy gives its new path. An error when `dir` is not a
    /// git checkout.
    pub fn changed_paths(dir: &Path) -> Result<Vec<String>, WorktreeError> {
        let status = Self::git(dir, &["status", "--porcelain", "-z"])?;
        Ok(Self::status_paths(&status))
    }

    /// The paths of `git status --porcelain -z`; a rename or copy gives its new path.
    pub(in crate::agent) fn status_paths(status: &str) -> Vec<String> {
        let mut fields = status.split('\0').filter(|f| !f.is_empty());
        let mut paths = Vec::new();
        while let Some(entry) = fields.next() {
            if entry.starts_with('R') || entry.starts_with('C') {
                fields.next();
            }
            paths.extend(entry.get(3..).map(str::to_string));
        }
        paths
    }

    /// Entries of `git status --porcelain -z`; a rename or copy has one more path field.
    fn status_entries(status: &str) -> usize {
        let mut fields = status.split('\0').filter(|f| !f.is_empty());
        let mut count = 0;
        while let Some(entry) = fields.next() {
            count += 1;
            if entry.starts_with('R') || entry.starts_with('C') {
                fields.next();
            }
        }
        count
    }

    /// Changes of the worktree against its base: commits on the branch, uncommitted edits
    /// and untracked (not ignored) files.
    pub fn diff(root: &Path, worktree: &ThreadWorktree) -> Result<WorktreeDiff, WorktreeError> {
        let dir = Self::thread_root(root, Some(worktree))?;
        let (files, mut diff) = Self::diff_against(&dir, &worktree.base)?;
        let uncommitted = Self::uncommitted(root, worktree)?;
        let truncated = diff.len() > MAX_DIFF_BYTES;
        if truncated {
            let cut = (0..=MAX_DIFF_BYTES)
                .rev()
                .find(|i| diff.is_char_boundary(*i))
                .unwrap_or(0);
            diff.truncate(cut);
        }
        Ok(WorktreeDiff {
            branch: worktree.branch.clone(),
            base: worktree.base.clone(),
            files,
            diff,
            truncated,
            uncommitted,
        })
    }

    /// Changes of the checkout at `dir` against `base` (a commit or ref): committed and
    /// uncommitted edits plus untracked (not ignored) files. A sorted file list and the
    /// unified diff text, not cut.
    pub fn diff_against(dir: &Path, base: &str) -> Result<(Vec<String>, String), WorktreeError> {
        let mut files: Vec<String> = Self::git(dir, &["diff", "--name-only", "-z", base, "--"])?
            .split('\0')
            .filter(|f| !f.is_empty())
            .map(str::to_string)
            .collect();
        let mut diff = Self::git(dir, &["diff", "--no-color", "--no-ext-diff", base, "--"])?;
        let untracked = Self::git(dir, &["ls-files", "--others", "--exclude-standard", "-z"])?;
        for file in untracked.split('\0').filter(|f| !f.is_empty()) {
            diff.push_str(&Self::new_file_diff(dir, file)?);
            files.push(file.to_string());
        }
        files.sort();
        files.dedup();
        Ok((files, diff))
    }

    /// Puts one file of the worktree back as it was at the base; a file the base does not
    /// have is deleted. Commits on the branch stay.
    pub fn undo_file(
        root: &Path,
        worktree: &ThreadWorktree,
        path: &str,
    ) -> Result<(), WorktreeError> {
        let dir = Self::thread_root(root, Some(worktree))?;
        let at_base = Self::git(
            &dir,
            &["ls-tree", "--name-only", &worktree.base, "--", path],
        )?;
        if at_base.trim().is_empty() {
            let untracked = Self::git(&dir, &["ls-files", "--others", "--", path])?;
            let args: &[&str] = if untracked.trim().is_empty() {
                &["rm", "-f", "-q", "--", path]
            } else {
                &["clean", "-f", "-q", "--", path]
            };
            Self::git(&dir, args)?;
        } else {
            Self::git(&dir, &["checkout", &worktree.base, "--", path])?;
        }
        Ok(())
    }

    /// The full commit id of `rev` in the checkout at `dir`; an error when it names no commit.
    pub fn resolve_commit(dir: &Path, rev: &str) -> Result<String, WorktreeError> {
        let spec = format!("{rev}^{{commit}}");
        Ok(
            Self::git(dir, &["rev-parse", "--verify", "--quiet", &spec])?
                .trim()
                .to_string(),
        )
    }

    /// Runs `scripts.archive` (trusted repos), then removes the worktree folder; the branch
    /// is kept. Refuses uncommitted changes unless `force`. A folder that is already gone
    /// is pruned. The worktree's port block is freed.
    pub fn remove(
        root: &Path,
        worktree: &ThreadWorktree,
        force: bool,
    ) -> Result<(), WorktreeError> {
        let root = &Self::owner(root, worktree);
        if Self::exists(root, worktree) && !force && Self::is_dirty(root, worktree)? {
            return Err(WorktreeError::Dirty {
                path: worktree.path.clone(),
            });
        }
        WorktreeScriptHelpers::archive(root, &worktree.path);
        Self::remove_folder(root, worktree, force)
    }

    /// Removes a new worktree and its branch that no thread owns (saving the thread failed).
    /// No archive script runs.
    pub fn discard(root: &Path, worktree: &ThreadWorktree) -> Result<(), WorktreeError> {
        Self::remove_folder(&Self::owner(root, worktree), worktree, true)?;
        Self::git(root, &["branch", "-D", &worktree.branch])?;
        Ok(())
    }

    fn remove_folder(
        root: &Path,
        worktree: &ThreadWorktree,
        force: bool,
    ) -> Result<(), WorktreeError> {
        if Self::exists(root, worktree) {
            let mut args = vec!["worktree", "remove"];
            if force {
                args.push("--force");
            }
            args.push(&worktree.path);
            Self::git(root, &args)?;
        } else {
            Self::prune(root)?;
        }
        if let Some(id) = Path::new(&worktree.path).file_name() {
            let id = id.to_string_lossy();
            WorktreeScriptHelpers::forget(root, &id);
            let _ = std::fs::remove_file(Self::spec_note_path(root, &id));
        }
        Ok(())
    }

    fn restore(root: &Path, worktree: &ThreadWorktree) -> Result<(), WorktreeError> {
        if let Some(id) = Path::new(&worktree.path).file_name() {
            WorktreeScriptHelpers::reset_setup(root, &id.to_string_lossy());
        }
        Self::prune(root)?;
        let reference = format!("refs/heads/{}", worktree.branch);
        if Self::rev_parse(root, &reference).is_err() {
            return Err(WorktreeError::BranchGone {
                branch: worktree.branch.clone(),
            });
        }
        Self::git(
            root,
            &["worktree", "add", "-q", &worktree.path, &worktree.branch],
        )?;
        Ok(())
    }

    fn prune(root: &Path) -> Result<(), WorktreeError> {
        Self::git(root, &["worktree", "prune"]).map(|_| ())
    }

    /// Keeps the worktrees out of `git status` of the main tree, even when the repo does
    /// not ignore `.connor-state/`.
    fn ignore_worktrees_dir(root: &Path) -> Result<(), WorktreeError> {
        let dir = root.join(WORKTREES_DIR);
        let io = |source: std::io::Error| WorktreeError::Io {
            path: dir.display().to_string(),
            source,
        };
        std::fs::create_dir_all(&dir).map_err(io)?;
        let ignore = dir.join(".gitignore");
        if !ignore.exists() {
            std::fs::write(&ignore, "*\n").map_err(io)?;
        }
        Ok(())
    }

    fn is_toplevel(root: &Path) -> bool {
        let Ok(top) = Self::git(root, &["rev-parse", "--show-toplevel"]) else {
            return false;
        };
        let top = PathBuf::from(top.trim()).canonicalize().ok();
        top.is_some() && top == root.canonicalize().ok()
    }

    pub(in crate::agent) fn rev_parse(
        root: &Path,
        reference: &str,
    ) -> Result<String, WorktreeError> {
        let spec = format!("{reference}^{{commit}}");
        Self::git(root, &["rev-parse", "--verify", "--quiet", &spec]).map(|s| s.trim().to_string())
    }

    /// Diff of an untracked file against nothing (`git diff --no-index` exits 1 on changes).
    fn new_file_diff(dir: &Path, file: &str) -> Result<String, WorktreeError> {
        let args = [
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-index",
            "--",
            "/dev/null",
            file,
        ];
        let out = Self::output(dir, &args)?;
        match out.status.code() {
            Some(0 | 1) => Ok(String::from_utf8_lossy(&out.stdout).into_owned()),
            _ => Err(Self::failed(dir, &args, &out)),
        }
    }

    pub(in crate::agent) fn git(dir: &Path, args: &[&str]) -> Result<String, WorktreeError> {
        let out = Self::output(dir, args)?;
        if !out.status.success() {
            return Err(Self::failed(dir, args, &out));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    pub(in crate::agent) fn output(
        dir: &Path,
        args: &[&str],
    ) -> Result<std::process::Output, WorktreeError> {
        Self::output_within(dir, args, GIT_TIMEOUT)
    }

    /// Runs git and kills it after `timeout`. The pipes are read on their own threads: a
    /// killed git can leave a child (a hook) that keeps them open.
    fn output_within(
        dir: &Path,
        args: &[&str],
        timeout: Duration,
    ) -> Result<std::process::Output, WorktreeError> {
        let failed = |reason: String| WorktreeError::Git {
            args: args.join(" "),
            dir: dir.display().to_string(),
            reason,
        };
        let mut command = crate::scope::GitHelpers::command(dir);
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command
            .args(["-c", "core.quotepath=false"])
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| failed(err.to_string()))?;
        let group = crate::scope::GroupKiller::track(Some(child.id()), dir);
        let stdout = Self::read_pipe(child.stdout.take());
        let stderr = Self::read_pipe(child.stderr.take());
        let deadline = Instant::now() + timeout;
        let status = loop {
            if let Some(status) = child.try_wait().map_err(|err| failed(err.to_string()))? {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(WorktreeError::Timeout {
                    args: args.join(" "),
                    dir: dir.display().to_string(),
                    secs: timeout.as_secs(),
                });
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        drop(group);
        Ok(std::process::Output {
            status,
            stdout: stdout.join().unwrap_or_default(),
            stderr: stderr.join().unwrap_or_default(),
        })
    }

    fn read_pipe<R: Read + Send + 'static>(pipe: Option<R>) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut bytes);
            }
            bytes
        })
    }

    pub(in crate::agent) fn failed(
        dir: &Path,
        args: &[&str],
        out: &std::process::Output,
    ) -> WorktreeError {
        WorktreeError::Git {
            args: args.join(" "),
            dir: dir.display().to_string(),
            reason: String::from_utf8_lossy(&out.stderr).trim().to_string(),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::scope::ScopeHelpers;

    /// A git repo with one commit: `a/f.txt`, `b/`. Local identity, no signing.
    pub(crate) fn git_repo(name: &str) -> crate::scope::TestRepo {
        let dir = crate::scope::TestRepo::new(&format!("worktree-{name}"));
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        std::fs::write(dir.join("a/f.txt"), "hello\n").unwrap();
        std::fs::write(dir.join("b/keep.txt"), "").unwrap();
        std::fs::write(
            dir.join(".connor.jsonc"),
            "{ \"title\": \"Root\", \"oneLiner\": \"r\" }",
        )
        .unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@t"],
            &["config", "user.name", "t"],
            &["config", "commit.gpgsign", "false"],
            &["add", "-A"],
            &["commit", "-qm", "base"],
        ] {
            git(&dir, args);
        }
        dir.canonical()
    }

    pub(crate) fn git(dir: &Path, args: &[&str]) -> String {
        WorktreeHelpers::git(dir, args).unwrap()
    }

    fn new_worktree(root: &Path, id: &str) -> (ThreadWorktree, PathBuf) {
        let worktree = WorktreeHelpers::create(NewWorktree {
            root,
            thread_id: id,
            from: None,
        })
        .unwrap()
        .unwrap();
        let dir = WorktreeHelpers::thread_root(root, Some(&worktree)).unwrap();
        (worktree, dir)
    }

    /// Checkouts of one repo share their threads, so a thread's worktree is found from each.
    #[test]
    fn a_worktree_made_from_a_linked_checkout_is_found_from_the_main_one() {
        let root = git_repo("owner");
        let linked = crate::scope::TestRepo::new("worktree-owner-linked").canonical();
        let path = linked.join("tree");
        git(
            &root,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "other",
                path.to_str().unwrap(),
            ],
        );
        let worktree = WorktreeHelpers::create(NewWorktree {
            root: &path,
            thread_id: "w1",
            from: None,
        })
        .unwrap()
        .unwrap();
        let there = path.join(&worktree.path).canonicalize().unwrap();
        assert_eq!(
            WorktreeHelpers::thread_root(&root, Some(&worktree)).unwrap(),
            there
        );
        assert!(!root.join(&worktree.path).exists(), "no second worktree");
        assert_eq!(
            crate::scope::UserState::dir(&WorktreeHelpers::main_root(&there)),
            crate::scope::UserState::dir(&root)
        );
        WorktreeHelpers::remove(&root, &worktree, false).unwrap();
        assert!(!there.exists());
    }

    #[test]
    fn a_new_worktree_gives_one_notice_for_uncommitted_specs_of_the_main_checkout() {
        let root = git_repo("spec-notice");
        // Changed, new and deleted spec files, in the root and below it; other files and
        // ignored spec files do not count.
        std::fs::write(root.join("b/.connor.md"), "# b\n").unwrap();
        std::fs::write(root.join("b/.connor.jsonc"), "{}").unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-qm", "b specs"]);
        std::fs::write(root.join(".connor.jsonc"), "{ \"title\": \"New\" }").unwrap();
        std::fs::write(root.join("a/.connor.md"), "# a\n").unwrap();
        std::fs::create_dir_all(root.join("new/deep")).unwrap();
        std::fs::write(root.join("new/deep/.connor.jsonc"), "{}").unwrap();
        std::fs::remove_file(root.join("b/.connor.md")).unwrap();
        std::fs::write(root.join("a/f.txt"), "changed\n").unwrap();
        std::fs::write(root.join("a/notes.connor.md"), "not a spec file\n").unwrap();
        assert_eq!(
            WorktreeHelpers::uncommitted_specs(&root).unwrap(),
            [
                ".connor.jsonc",
                "a/.connor.md",
                "b/.connor.md",
                "new/deep/.connor.jsonc"
            ]
        );
        let (worktree, dir) = new_worktree(&root, "t1");
        // The worktree has the committed specs only.
        assert!(!dir.join("a/.connor.md").exists());
        assert!(dir.join("b/.connor.md").exists());
        let notice = WorktreeHelpers::take_spec_notice(&dir).unwrap();
        assert!(notice.starts_with("Warning: the main checkout has uncommitted spec changes"));
        assert!(
            notice.contains(
                "`.connor.jsonc`, `a/.connor.md`, `b/.connor.md`, `new/deep/.connor.jsonc`."
            ),
            "{notice}"
        );
        assert!(notice.contains(&worktree.base[..12]), "{notice}");
        assert!(
            !notice.contains("f.txt") && !notice.contains("notes"),
            "{notice}"
        );
        // Once per worktree; never for the main checkout.
        assert_eq!(WorktreeHelpers::take_spec_notice(&dir), None);
        assert_eq!(WorktreeHelpers::take_spec_notice(&root), None);
        // The note is not a change of the main checkout.
        assert!(!git(&root, &["status", "--porcelain"]).contains(".connor-state"));
    }

    #[test]
    fn a_clean_main_checkout_gives_no_spec_notice_and_a_removed_worktree_no_note() {
        let root = git_repo("spec-clean");
        std::fs::write(root.join("a/f.txt"), "changed\n").unwrap();
        let (_, dir) = new_worktree(&root, "t1");
        assert!(!root.join(WORKTREES_DIR).join(SPEC_NOTES_DIR).exists());
        assert_eq!(WorktreeHelpers::take_spec_notice(&dir), None);
        // A worktree removed before its first run takes its note with it.
        std::fs::write(root.join("a/.connor.md"), "# a\n").unwrap();
        let (worktree, _) = new_worktree(&root, "t2");
        let note = WorktreeHelpers::spec_note_path(&root, "t2");
        assert!(note.is_file());
        WorktreeHelpers::remove(&root, &worktree, false).unwrap();
        assert!(!note.exists());
    }

    #[test]
    fn a_long_list_of_spec_files_is_cut_in_the_notice() {
        let note = SpecNote {
            base: "0123456789abcdef0123".to_string(),
            paths: (0..11).map(|n| format!("c{n:02}/.connor.md")).collect(),
        };
        let notice = WorktreeHelpers::spec_notice(&note);
        assert!(notice.contains("`c07/.connor.md` and 3 more. "), "{notice}");
        assert!(!notice.contains("c08"), "{notice}");
        assert!(notice.contains("commit 0123456789ab)"), "{notice}");
    }

    #[test]
    fn a_git_command_past_its_timeout_is_killed() {
        let root = git_repo("timeout");
        let started = Instant::now();
        let err = WorktreeHelpers::output_within(
            &root,
            &["-c", "alias.slow=!sleep 30", "slow"],
            Duration::from_millis(200),
        )
        .unwrap_err();
        assert!(matches!(err, WorktreeError::Timeout { .. }), "{err}");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn undo_puts_one_file_back_and_deletes_a_new_one() {
        let root = git_repo("undo-file");
        std::fs::write(root.join("f.txt"), "one\n").unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-qm", "f"]);
        let worktree = create(&root, "undo", None);
        let dir = root.join(&worktree.path);
        for name in ["f.txt", "new.txt", "committed.txt"] {
            std::fs::write(dir.join(name), "two\n").unwrap();
        }
        git(&dir, &["add", "committed.txt"]);
        git(&dir, &["commit", "-qm", "c"]);
        for name in ["f.txt", "new.txt", "committed.txt"] {
            WorktreeHelpers::undo_file(&root, &worktree, name).unwrap();
        }
        assert_eq!(std::fs::read_to_string(dir.join("f.txt")).unwrap(), "one\n");
        assert!(!dir.join("new.txt").exists() && !dir.join("committed.txt").exists());
        assert!(
            WorktreeHelpers::diff(&root, &worktree)
                .unwrap()
                .files
                .is_empty()
        );
    }

    #[test]
    fn discard_removes_the_worktree_and_its_branch() {
        let root = git_repo("discard");
        let worktree = create(&root, "t1", None);
        WorktreeHelpers::discard(&root, &worktree).unwrap();
        assert!(!WorktreeHelpers::exists(&root, &worktree));
        assert_eq!(git(&root, &["branch", "--list", "connor/t1"]), "");
    }

    fn create(root: &Path, id: &str, from: Option<&str>) -> ThreadWorktree {
        WorktreeHelpers::create(NewWorktree {
            root,
            thread_id: id,
            from,
        })
        .unwrap()
        .unwrap()
    }

    #[test]
    fn create_diff_and_remove() {
        let root = git_repo("flow");
        let wt = create(&root, "t1", None);
        let dir = root.join(&wt.path);
        assert_eq!(wt.branch, "connor/t1");
        assert_eq!(git(&dir, &["branch", "--show-current"]).trim(), "connor/t1");
        assert_eq!(
            git(&root, &["status", "--porcelain"]),
            "",
            "main tree clean"
        );

        std::fs::write(dir.join("a/f.txt"), "changed\n").unwrap();
        std::fs::write(dir.join("b/new.txt"), "new\n").unwrap();
        let diff = WorktreeHelpers::diff(&root, &wt).unwrap();
        assert_eq!(diff.files, ["a/f.txt", "b/new.txt"]);
        assert!(diff.diff.contains("+changed"), "{}", diff.diff);
        assert!(diff.diff.contains("+new"), "{}", diff.diff);
        assert!(!diff.truncated);
        assert_eq!(diff.uncommitted, 2);
        git(&dir, &["mv", "a/f.txt", "a/moved.txt"]);
        assert_eq!(
            WorktreeHelpers::uncommitted(&root, &wt).unwrap(),
            2,
            "a rename is one file"
        );

        assert!(matches!(
            WorktreeHelpers::remove(&root, &wt, false),
            Err(WorktreeError::Dirty { .. })
        ));
        assert!(dir.is_dir());
        WorktreeHelpers::remove(&root, &wt, true).unwrap();
        assert!(!dir.exists());
        assert!(
            WorktreeHelpers::rev_parse(&root, "refs/heads/connor/t1").is_ok(),
            "branch kept"
        );
    }

    #[test]
    fn missing_folder_is_pruned_and_restored_from_the_branch() {
        let root = git_repo("restore");
        let wt = create(&root, "t2", None);
        std::fs::remove_dir_all(root.join(&wt.path)).unwrap();
        let restored = WorktreeHelpers::thread_root(&root, Some(&wt)).unwrap();
        assert!(restored.join("a/f.txt").is_file());
        assert_eq!(
            git(&root, &["worktree", "list", "--porcelain"])
                .lines()
                .filter(|l| l.starts_with("worktree "))
                .count(),
            2
        );

        std::fs::remove_dir_all(root.join(&wt.path)).unwrap();
        WorktreeHelpers::remove(&root, &wt, false).unwrap();
        git(&root, &["branch", "-D", "connor/t2"]);
        assert!(matches!(
            WorktreeHelpers::thread_root(&root, Some(&wt)),
            Err(WorktreeError::BranchGone { .. })
        ));
    }

    #[test]
    fn fork_branches_from_the_source_branch_tip() {
        let root = git_repo("fork");
        let source = create(&root, "src", None);
        let src_dir = root.join(&source.path);
        std::fs::write(src_dir.join("a/f.txt"), "committed\n").unwrap();
        git(&src_dir, &["commit", "-qam", "work"]);
        std::fs::write(src_dir.join("a/f.txt"), "uncommitted\n").unwrap();
        let fork = create(&root, "dst", Some(&source.branch));
        assert_ne!(fork.base, source.base);
        let text = std::fs::read_to_string(root.join(&fork.path).join("a/f.txt")).unwrap();
        assert_eq!(
            text, "committed\n",
            "uncommitted changes are not carried over"
        );
        assert!(WorktreeHelpers::is_dirty(&root, &source).unwrap());
    }

    #[test]
    fn non_git_subfolder_and_unborn_head_fall_back() {
        let plain = crate::scope::TestRepo::new("worktree-plain");
        let none = |root: &Path| {
            WorktreeHelpers::create(NewWorktree {
                root,
                thread_id: "x",
                from: None,
            })
            .unwrap()
        };
        assert_eq!(none(&plain.canonicalize().unwrap()), None);
        let repo = git_repo("sub");
        assert_eq!(
            none(&repo.join("a")),
            None,
            "root must be the git top-level"
        );
        let empty = repo.join("b/empty");
        std::fs::create_dir_all(&empty).unwrap();
        git(&empty, &["init", "-q"]);
        assert_eq!(none(&empty), None, "no commit yet");
        assert_eq!(
            WorktreeHelpers::thread_root(&repo, None).unwrap(),
            repo.to_path_buf(),
            "threads without a worktree run in the main tree"
        );
    }

    #[test]
    fn folder_walks_skip_thread_worktrees() {
        let root = git_repo("walk");
        let wt = create(&root, "t3", None);
        assert!(root.join(&wt.path).join(".connor.jsonc").is_file());
        let folders = ScopeHelpers::walk_folders(&root).unwrap();
        assert_eq!(folders, [".", "a", "b"]);
    }
}
