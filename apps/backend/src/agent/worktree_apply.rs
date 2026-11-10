//! "Apply to main checkout" (#648): brings a thread branch into the branch of the main
//! checkout by fast-forward, merge or cherry-pick. Only on the user's explicit confirm:
//! [`WorktreeHelpers::apply_preview`] says what will happen (commits, files, predicted
//! conflicts, blockers) and writes nothing; [`WorktreeHelpers::apply`] does it only for the
//! same branch tip and main HEAD as the preview. Refused when the main checkout is dirty,
//! has a merge, cherry-pick or rebase in progress, has no branch checked out, or a run is
//! in progress on the thread. A conflict aborts the operation, so the main checkout stays
//! as it was. Connor never applies a branch by itself.

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::worktree::{ThreadWorktree, WorktreeError, WorktreeHelpers};

/// The paths a blocker names before it counts the rest.
const SHOWN_PATHS: usize = 8;
/// Files whose presence in the git folder means an operation is in progress.
const IN_PROGRESS: [(&str, &str); 5] = [
    ("MERGE_HEAD", "a merge"),
    ("CHERRY_PICK_HEAD", "a cherry-pick"),
    ("REVERT_HEAD", "a revert"),
    ("rebase-merge", "a rebase"),
    ("rebase-apply", "a rebase or `git am`"),
];

/// How the thread branch comes into the main checkout's branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "kebab-case")]
pub enum ApplyMethod {
    /// Move the main branch to the thread branch tip; only when it has no other commits.
    FastForward,
    /// A merge commit of both.
    Merge,
    /// Copy the thread's commits onto the main branch; not for branches with merge commits.
    CherryPick,
}

impl ApplyMethod {
    pub fn label(self) -> &'static str {
        match self {
            Self::FastForward => "fast-forward",
            Self::Merge => "merge",
            Self::CherryPick => "cherry-pick",
        }
    }

    /// `ff`, `fast-forward`, `merge`, `cherry-pick`, `pick`.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "ff" | "fast-forward" => Some(Self::FastForward),
            "merge" => Some(Self::Merge),
            "cherry-pick" | "pick" => Some(Self::CherryPick),
            _ => None,
        }
    }
}

/// One commit the apply brings in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ApplyCommit {
    pub id: String,
    /// The first line of the message.
    pub summary: String,
}

/// What "Apply to main checkout" will do now. Nothing is written to make it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ApplyPreview {
    /// The thread branch, `connor/<id>`.
    pub branch: String,
    /// The commit of the thread branch that would be applied; the confirm repeats it.
    pub tip: String,
    /// The branch checked out in the main checkout; `None` = detached HEAD.
    pub target_branch: Option<String>,
    /// The main checkout's HEAD commit; the confirm repeats it.
    pub target: String,
    /// The method asked for, else the default (fast-forward when it can, else merge).
    pub method: ApplyMethod,
    /// The methods that can apply this branch now.
    pub methods: Vec<ApplyMethod>,
    /// Commits on the thread branch that the main branch does not have, oldest first.
    pub commits: Vec<ApplyCommit>,
    /// Files those commits change, repo-relative, sorted.
    pub files: Vec<String>,
    /// Files predicted to conflict (merge only); empty when none or not known.
    pub conflicts: Vec<String>,
    /// `false` when conflicts could not be predicted (cherry-pick); a conflict then aborts.
    pub conflicts_known: bool,
    /// Uncommitted files in the thread's worktree: they are not applied.
    pub uncommitted: usize,
    /// Why the apply is refused now; empty = it can be confirmed.
    pub blockers: Vec<String>,
    /// One line: what will happen.
    pub summary: String,
}

/// What a confirmed apply did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ApplyOutcome {
    pub method: ApplyMethod,
    /// The main branch that got the commits.
    pub target_branch: String,
    /// The main checkout's new HEAD.
    pub head: String,
    /// Commits brought in.
    pub commits: usize,
    /// The worktree folder was removed (asked for, and it had no uncommitted changes).
    pub removed: bool,
    /// One line for the user.
    pub notice: String,
}

/// A preview of applying `worktree` to the main checkout at `root`.
pub struct ApplyAsk<'a> {
    pub root: &'a Path,
    pub worktree: &'a ThreadWorktree,
    /// `None` = the default method.
    pub method: Option<ApplyMethod>,
    /// A run is in progress on the thread.
    pub running: bool,
}

/// The user's confirm of a preview.
pub struct ApplyConfirm<'a> {
    pub root: &'a Path,
    pub worktree: &'a ThreadWorktree,
    pub method: ApplyMethod,
    /// [`ApplyPreview::tip`] of the preview the user confirmed.
    pub tip: &'a str,
    /// [`ApplyPreview::target`] of the preview the user confirmed.
    pub target: &'a str,
    pub running: bool,
    /// Remove the worktree folder after a successful apply (the branch stays).
    pub remove_worktree: bool,
}

impl WorktreeHelpers {
    /// What applying the thread branch to the main checkout will do. Writes nothing.
    pub fn apply_preview(ask: ApplyAsk<'_>) -> Result<ApplyPreview, WorktreeError> {
        let ApplyAsk {
            root,
            worktree,
            method,
            running,
        } = ask;
        let reference = format!("refs/heads/{}", worktree.branch);
        let tip = Self::rev_parse(root, &reference).map_err(|_| WorktreeError::BranchGone {
            branch: worktree.branch.clone(),
        })?;
        let target = Self::rev_parse(root, "HEAD")?;
        let target_branch = Self::git(root, &["branch", "--show-current"])?
            .trim()
            .to_string();
        let target_branch = (!target_branch.is_empty()).then_some(target_branch);
        let range = format!("{target}..{tip}");
        let commits = Self::range_commits(root, &range)?;
        let files: Vec<String> = if commits.is_empty() {
            Vec::new()
        } else {
            let span = format!("{target}...{tip}");
            Self::git(root, &["diff", "--name-only", "-z", &span, "--"])?
                .split('\0')
                .filter(|f| !f.is_empty())
                .map(str::to_string)
                .collect()
        };
        let mut methods = Vec::new();
        if !commits.is_empty() {
            if Self::is_ancestor(root, &target, &tip)? {
                methods.push(ApplyMethod::FastForward);
            }
            methods.push(ApplyMethod::Merge);
            let merges = Self::git(root, &["rev-list", "--merges", "--count", &range])?;
            if merges.trim() == "0" {
                methods.push(ApplyMethod::CherryPick);
            }
        }
        let method =
            method.unwrap_or_else(|| methods.first().copied().unwrap_or(ApplyMethod::FastForward));
        let (conflicts, conflicts_known) = match method {
            ApplyMethod::FastForward => (Vec::new(), true),
            ApplyMethod::Merge if !commits.is_empty() => Self::merge_conflicts(root, &target, &tip),
            ApplyMethod::Merge => (Vec::new(), true),
            ApplyMethod::CherryPick => (Vec::new(), false),
        };
        let mut blockers = Vec::new();
        if running {
            blockers.push(
                "a run is in progress on this thread; wait for it to end or stop it".to_string(),
            );
        }
        if commits.is_empty() {
            blockers.push(format!(
                "nothing to apply: the main checkout already has every commit of `{}` (uncommitted changes in the worktree are never applied; commit them first)",
                worktree.branch
            ));
        } else if !methods.contains(&method) {
            blockers.push(Self::method_blocker(method));
        }
        if target_branch.is_none() {
            blockers.push(
                "the main checkout has no branch checked out (detached HEAD); check out a branch first"
                    .to_string(),
            );
        }
        blockers.extend(Self::main_checkout_blockers(root)?);
        let uncommitted = Self::uncommitted(root, worktree)?;
        let summary = Self::apply_summary(ApplySummary {
            method,
            target_branch: target_branch.as_deref(),
            commits: commits.len(),
            files: files.len(),
            conflicts: &conflicts,
        });
        Ok(ApplyPreview {
            branch: worktree.branch.clone(),
            tip,
            target_branch,
            target,
            method,
            methods,
            commits,
            files,
            conflicts,
            conflicts_known,
            uncommitted,
            blockers,
            summary,
        })
    }

    /// Applies the thread branch as the user confirmed it. Refused when the preview's
    /// blockers hold, or when the branch tip or the main HEAD moved since the preview. A
    /// failed merge or cherry-pick is aborted: the main checkout keeps its HEAD and files.
    pub fn apply(confirm: ApplyConfirm<'_>) -> Result<ApplyOutcome, WorktreeError> {
        let ApplyConfirm {
            root,
            worktree,
            method,
            tip,
            target,
            running,
            remove_worktree,
        } = confirm;
        let preview = Self::apply_preview(ApplyAsk {
            root,
            worktree,
            method: Some(method),
            running,
        })?;
        if !preview.blockers.is_empty() {
            return Err(WorktreeError::ApplyRefused {
                reason: preview.blockers.join("; "),
            });
        }
        if preview.tip != tip || preview.target != target {
            return Err(WorktreeError::ApplyRefused {
                reason: format!(
                    "`{}` or the main checkout changed since the preview; preview again",
                    worktree.branch
                ),
            });
        }
        let target_branch = preview.target_branch.clone().unwrap_or_default();
        let range = format!("{target}..{tip}");
        let message = format!("Merge branch '{}'", worktree.branch);
        let args: Vec<&str> = match method {
            ApplyMethod::FastForward => vec!["merge", "--ff-only", tip],
            ApplyMethod::Merge => vec!["merge", "--no-ff", "--no-edit", "-m", &message, tip],
            ApplyMethod::CherryPick => vec!["cherry-pick", &range],
        };
        if let Err(err) = Self::git(root, &args) {
            return Err(Self::abort_apply(root, method, target, &err));
        }
        let head = Self::rev_parse(root, "HEAD")?;
        let removed = remove_worktree
            && Self::exists(root, worktree)
            && Self::remove(root, worktree, false).is_ok();
        let mut notice = format!(
            "Applied `{}` to `{target_branch}` by {} ({} commit(s)); `{target_branch}` is now at {}.",
            worktree.branch,
            method.label(),
            preview.commits.len(),
            Self::short(&head),
        );
        if removed {
            notice.push_str(" The worktree folder was removed; the branch is kept.");
        } else if remove_worktree && Self::exists(root, worktree) {
            notice.push_str(
                " The worktree folder was kept: it has uncommitted changes (or could not be removed).",
            );
        }
        Ok(ApplyOutcome {
            method,
            target_branch,
            head,
            commits: preview.commits.len(),
            removed,
            notice,
        })
    }

    /// Aborts a failed apply and checks that the main checkout is back at `target`.
    fn abort_apply(
        root: &Path,
        method: ApplyMethod,
        target: &str,
        err: &WorktreeError,
    ) -> WorktreeError {
        let conflicts: Vec<String> = Self::git(root, &["diff", "--name-only", "--diff-filter=U"])
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect();
        let abort: &[&str] = match method {
            ApplyMethod::CherryPick => &["cherry-pick", "--abort"],
            _ => &["merge", "--abort"],
        };
        if Self::in_progress(root).is_some() {
            let _ = Self::git(root, abort);
        }
        let restored = Self::rev_parse(root, "HEAD").is_ok_and(|head| head == target)
            && Self::in_progress(root).is_none();
        let what = if conflicts.is_empty() {
            format!("git failed: {err}")
        } else {
            format!("conflicts in {}", Self::name_paths(&conflicts))
        };
        let state = if restored {
            "it was aborted and the main checkout is unchanged".to_string()
        } else {
            format!(
                "the abort did not restore the main checkout; run `git {}` there and check `git status`",
                abort.join(" ")
            )
        };
        WorktreeError::ApplyFailed {
            reason: format!("{} failed with {what}; {state}", method.label()),
        }
    }

    /// Why the main checkout cannot take an apply now: uncommitted changes (untracked files
    /// outside `.connor-state/` count) or an operation in progress.
    fn main_checkout_blockers(root: &Path) -> Result<Vec<String>, WorktreeError> {
        let mut blockers = Vec::new();
        if let Some(what) = Self::in_progress(root) {
            blockers.push(format!(
                "the main checkout has {what} in progress; finish or abort it first"
            ));
        }
        let status = Self::git(
            root,
            &[
                "status",
                "--porcelain",
                "-z",
                "--",
                ".",
                ":(exclude).connor-state",
            ],
        )?;
        let dirty = Self::status_paths(&status);
        if !dirty.is_empty() {
            blockers.push(format!(
                "the main checkout has uncommitted changes: {}; commit or stash them first",
                Self::name_paths(&dirty)
            ));
        }
        Ok(blockers)
    }

    /// The operation in progress in the checkout at `root`, if any.
    fn in_progress(root: &Path) -> Option<&'static str> {
        IN_PROGRESS.iter().find_map(|(file, what)| {
            let path = Self::git(root, &["rev-parse", "--git-path", file]).ok()?;
            root.join(path.trim()).exists().then_some(*what)
        })
    }

    /// Commits in `range`, oldest first.
    fn range_commits(root: &Path, range: &str) -> Result<Vec<ApplyCommit>, WorktreeError> {
        let log = Self::git(root, &["log", "--reverse", "--format=%H%x00%s%x00", range])?;
        let fields: Vec<&str> = log.split('\0').map(str::trim).collect();
        Ok(fields
            .chunks(2)
            .filter(|pair| pair.len() == 2 && !pair[0].is_empty())
            .map(|pair| ApplyCommit {
                id: pair[0].to_string(),
                summary: pair[1].to_string(),
            })
            .collect())
    }

    fn is_ancestor(root: &Path, older: &str, newer: &str) -> Result<bool, WorktreeError> {
        let args = ["merge-base", "--is-ancestor", older, newer];
        let out = Self::output(root, &args)?;
        match out.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(Self::failed(root, &args, &out)),
        }
    }

    /// Files a merge of `tip` into `target` would conflict on (`git merge-tree`, writes only
    /// objects). `(_, false)` when git cannot tell.
    fn merge_conflicts(root: &Path, target: &str, tip: &str) -> (Vec<String>, bool) {
        let args = [
            "merge-tree",
            "--write-tree",
            "--name-only",
            "--no-messages",
            target,
            tip,
        ];
        match Self::output(root, &args) {
            Ok(out) if out.status.code() == Some(0) => (Vec::new(), true),
            Ok(out) if out.status.code() == Some(1) => {
                let text = String::from_utf8_lossy(&out.stdout);
                let files = text
                    .lines()
                    .skip(1)
                    .filter(|l| !l.is_empty())
                    .map(str::to_string)
                    .collect();
                (files, true)
            }
            _ => (Vec::new(), false),
        }
    }

    fn method_blocker(method: ApplyMethod) -> String {
        match method {
            ApplyMethod::FastForward => {
                "fast-forward is not possible: the main branch has commits the thread branch does not have; use merge or cherry-pick".to_string()
            }
            ApplyMethod::CherryPick => {
                "cherry-pick is not possible: the thread branch has merge commits; use merge".to_string()
            }
            ApplyMethod::Merge => "merge is not possible".to_string(),
        }
    }

    fn apply_summary(input: ApplySummary<'_>) -> String {
        let ApplySummary {
            method,
            target_branch,
            commits,
            files,
            conflicts,
        } = input;
        let into = target_branch.map_or_else(|| "HEAD".to_string(), |b| format!("`{b}`"));
        let what = match method {
            ApplyMethod::FastForward => format!("Fast-forward {into}"),
            ApplyMethod::Merge => format!("Merge into {into} with a merge commit"),
            ApplyMethod::CherryPick => format!("Cherry-pick onto {into}"),
        };
        let mut text = format!("{what}: {commits} commit(s), {files} file(s).");
        if !conflicts.is_empty() {
            text.push_str(&format!(
                " Expected conflicts in {}: the apply would abort.",
                Self::name_paths(conflicts)
            ));
        }
        text
    }

    fn name_paths(paths: &[String]) -> String {
        let shown: Vec<String> = paths
            .iter()
            .take(SHOWN_PATHS)
            .map(|p| format!("`{p}`"))
            .collect();
        match paths.len().saturating_sub(SHOWN_PATHS) {
            0 => shown.join(", "),
            more => format!("{} and {more} more", shown.join(", ")),
        }
    }

    fn short(commit: &str) -> String {
        commit.chars().take(10).collect()
    }
}

struct ApplySummary<'a> {
    method: ApplyMethod,
    target_branch: Option<&'a str>,
    commits: usize,
    files: usize,
    conflicts: &'a [String],
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::super::worktree::NewWorktree;
    use super::super::worktree::tests::{git, git_repo};
    use super::*;

    fn thread(root: &Path, id: &str) -> (ThreadWorktree, PathBuf) {
        let worktree = WorktreeHelpers::create(NewWorktree {
            root,
            thread_id: id,
            from: None,
        })
        .unwrap()
        .unwrap();
        let dir = root.join(&worktree.path);
        (worktree, dir)
    }

    fn commit(dir: &Path, file: &str, text: &str) {
        if let Some(parent) = Path::new(file).parent() {
            std::fs::create_dir_all(dir.join(parent)).unwrap();
        }
        std::fs::write(dir.join(file), text).unwrap();
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-qm", &format!("edit {file}")]);
    }

    fn preview(
        root: &Path,
        worktree: &ThreadWorktree,
        method: Option<ApplyMethod>,
        running: bool,
    ) -> ApplyPreview {
        WorktreeHelpers::apply_preview(ApplyAsk {
            root,
            worktree,
            method,
            running,
        })
        .unwrap()
    }

    fn confirm(
        root: &Path,
        worktree: &ThreadWorktree,
        preview: &ApplyPreview,
        remove_worktree: bool,
    ) -> Result<ApplyOutcome, WorktreeError> {
        WorktreeHelpers::apply(ApplyConfirm {
            root,
            worktree,
            method: preview.method,
            tip: &preview.tip,
            target: &preview.target,
            running: false,
            remove_worktree,
        })
    }

    fn head(root: &Path) -> String {
        git(root, &["rev-parse", "HEAD"]).trim().to_string()
    }

    #[test]
    fn apply_previews_then_fast_forwards_and_removes_the_worktree_on_confirm() {
        let root = git_repo("apply-ff");
        let (worktree, dir) = thread(&root, "t1");
        commit(&dir, "a/f.txt", "thread\n");
        commit(&dir, "b/new.txt", "new\n");
        let before = head(&root);

        let shown = preview(&root, &worktree, None, false);
        assert_eq!(shown.method, ApplyMethod::FastForward);
        assert_eq!(
            shown.methods,
            [
                ApplyMethod::FastForward,
                ApplyMethod::Merge,
                ApplyMethod::CherryPick
            ]
        );
        assert_eq!(shown.target_branch.as_deref(), Some("main"));
        assert_eq!(shown.target, before);
        let summaries: Vec<&str> = shown.commits.iter().map(|c| c.summary.as_str()).collect();
        assert_eq!(summaries, ["edit a/f.txt", "edit b/new.txt"]);
        assert_eq!(shown.files, ["a/f.txt", "b/new.txt"]);
        assert!(shown.blockers.is_empty(), "{:?}", shown.blockers);
        assert!(
            shown
                .summary
                .starts_with("Fast-forward `main`: 2 commit(s), 2 file(s).")
        );
        // The preview writes nothing.
        assert_eq!(head(&root), before);

        let done = confirm(&root, &worktree, &shown, true).unwrap();
        assert_eq!(head(&root), shown.tip);
        assert_eq!(done.commits, 2);
        assert!(done.removed);
        assert!(!dir.exists());
        assert!(git(&root, &["branch", "--list", "connor/t1"]).contains("connor/t1"));
        assert_eq!(
            std::fs::read_to_string(root.join("a/f.txt")).unwrap(),
            "thread\n"
        );
    }

    #[test]
    fn apply_merges_or_cherry_picks_when_main_moved_on() {
        let root = git_repo("apply-merge");
        let (worktree, dir) = thread(&root, "t1");
        commit(&dir, "b/new.txt", "new\n");
        commit(&root, "a/other.txt", "main\n");

        let shown = preview(&root, &worktree, None, false);
        assert_eq!(shown.method, ApplyMethod::Merge);
        assert_eq!(shown.methods, [ApplyMethod::Merge, ApplyMethod::CherryPick]);
        assert!(shown.conflicts_known && shown.conflicts.is_empty());
        let ff = preview(&root, &worktree, Some(ApplyMethod::FastForward), false);
        assert!(
            ff.blockers[0].starts_with("fast-forward is not possible"),
            "{:?}",
            ff.blockers
        );
        assert!(matches!(
            confirm(&root, &worktree, &ff, false),
            Err(WorktreeError::ApplyRefused { .. })
        ));

        let pick = preview(&root, &worktree, Some(ApplyMethod::CherryPick), false);
        assert!(!pick.conflicts_known);
        let done = confirm(&root, &worktree, &pick, false).unwrap();
        assert!(!done.removed && dir.is_dir());
        assert_eq!(git(&root, &["rev-list", "--count", "HEAD"]).trim(), "3");
        assert!(root.join("b/new.txt").is_file());

        // A second commit on the thread branch, then a merge commit.
        commit(&dir, "b/more.txt", "more\n");
        let shown = preview(&root, &worktree, Some(ApplyMethod::Merge), false);
        confirm(&root, &worktree, &shown, false).unwrap();
        let parents = git(&root, &["rev-list", "--parents", "-n", "1", "HEAD"]);
        assert_eq!(parents.split_whitespace().count(), 3, "a merge commit");
        assert!(git(&root, &["log", "-1", "--format=%s"]).contains("Merge branch 'connor/t1'"));
    }

    #[test]
    fn apply_is_refused_when_the_main_checkout_is_dirty() {
        let root = git_repo("apply-dirty");
        let (worktree, dir) = thread(&root, "t1");
        commit(&dir, "b/new.txt", "new\n");
        // `.connor-state/` files (thread logs) do not count.
        std::fs::create_dir_all(root.join(".connor-state/threads")).unwrap();
        std::fs::write(root.join(".connor-state/threads/x.jsonl"), "{}").unwrap();
        assert!(preview(&root, &worktree, None, false).blockers.is_empty());

        for (file, kind) in [("a/f.txt", "changed"), ("a/untracked.txt", "untracked")] {
            std::fs::write(root.join(file), "dirty\n").unwrap();
            let shown = preview(&root, &worktree, None, false);
            assert_eq!(shown.blockers.len(), 1, "{kind}: {:?}", shown.blockers);
            assert!(
                shown.blockers[0].contains("uncommitted changes")
                    && shown.blockers[0].contains(file),
                "{kind}: {:?}",
                shown.blockers
            );
            let before = head(&root);
            let err = confirm(&root, &worktree, &shown, false).unwrap_err();
            assert!(matches!(err, WorktreeError::ApplyRefused { .. }), "{err}");
            assert_eq!(head(&root), before);
            git(&root, &["checkout", "--", "."]);
            let _ = std::fs::remove_file(root.join("a/untracked.txt"));
        }
    }

    #[test]
    fn apply_is_refused_during_a_run_and_for_a_stale_preview() {
        let root = git_repo("apply-run");
        let (worktree, dir) = thread(&root, "t1");
        commit(&dir, "b/new.txt", "new\n");
        let before = head(&root);

        let shown = preview(&root, &worktree, None, true);
        assert!(shown.blockers[0].contains("a run is in progress"));
        let err = WorktreeHelpers::apply(ApplyConfirm {
            root: &root,
            worktree: &worktree,
            method: shown.method,
            tip: &shown.tip,
            target: &shown.target,
            running: true,
            remove_worktree: false,
        })
        .unwrap_err();
        assert!(err.to_string().contains("a run is in progress"), "{err}");

        // The branch moved after the preview: the user confirmed something else.
        let shown = preview(&root, &worktree, None, false);
        commit(&dir, "b/later.txt", "later\n");
        let err = confirm(&root, &worktree, &shown, false).unwrap_err();
        assert!(
            err.to_string().contains("changed since the preview"),
            "{err}"
        );
        assert_eq!(head(&root), before);
    }

    #[test]
    fn apply_is_refused_with_nothing_to_apply_a_detached_head_or_a_merge_in_progress() {
        let root = git_repo("apply-other");
        let (worktree, dir) = thread(&root, "t1");
        let shown = preview(&root, &worktree, None, false);
        assert!(shown.blockers[0].starts_with("nothing to apply"));
        assert!(shown.methods.is_empty());

        commit(&dir, "b/new.txt", "new\n");
        let main = head(&root);
        git(&root, &["checkout", "-q", "--detach"]);
        let shown = preview(&root, &worktree, None, false);
        assert!(
            shown.blockers[0].contains("detached HEAD"),
            "{:?}",
            shown.blockers
        );
        git(&root, &["checkout", "-q", "main"]);

        std::fs::write(root.join(".git/MERGE_HEAD"), format!("{main}\n")).unwrap();
        let shown = preview(&root, &worktree, None, false);
        assert!(
            shown.blockers[0].contains("a merge in progress"),
            "{:?}",
            shown.blockers
        );
        assert!(confirm(&root, &worktree, &shown, false).is_err());
    }

    #[test]
    fn a_conflict_aborts_and_leaves_the_main_checkout_untouched() {
        let root = git_repo("apply-conflict");
        let (worktree, dir) = thread(&root, "t1");
        commit(&dir, "a/f.txt", "thread\n");
        commit(&root, "a/f.txt", "main\n");
        let before = head(&root);

        let merge = preview(&root, &worktree, None, false);
        assert_eq!(merge.method, ApplyMethod::Merge);
        assert_eq!(merge.conflicts, ["a/f.txt"]);
        assert!(merge.summary.contains("Expected conflicts in `a/f.txt`"));
        // The prediction does not refuse: a confirm tries, and aborts.
        assert!(merge.blockers.is_empty());
        for method in [ApplyMethod::Merge, ApplyMethod::CherryPick] {
            let shown = preview(&root, &worktree, Some(method), false);
            let err = confirm(&root, &worktree, &shown, false).unwrap_err();
            let text = err.to_string();
            assert!(matches!(err, WorktreeError::ApplyFailed { .. }), "{text}");
            assert!(text.contains("conflicts in `a/f.txt`"), "{text}");
            assert!(text.contains("the main checkout is unchanged"), "{text}");
            assert_eq!(head(&root), before);
            assert_eq!(git(&root, &["status", "--porcelain"]), "");
            assert_eq!(
                std::fs::read_to_string(root.join("a/f.txt")).unwrap(),
                "main\n"
            );
            assert_eq!(WorktreeHelpers::in_progress(&root), None);
        }
    }
}
