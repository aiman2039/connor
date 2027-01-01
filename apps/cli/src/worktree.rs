//! `connor worktree list|clean` (#1013): what the repo's git worktrees are for and take on
//! disk, and the removal of those whose work is merged.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use connor_backend::agent::{AttachmentHelpers, Cleanup, Keep, TrackedWorktree};

use crate::chat::Out;
use crate::state::SessionData;
use crate::trust::TrustGate;
use crate::{EXIT_FAILURE, RootHelpers};

/// Ignored files the preview names, then it counts the rest.
const IGNORED_SHOWN: usize = 5;

#[derive(clap::Subcommand)]
pub(crate) enum WorktreeCommands {
    /// Every linked worktree: its branch, pull request, size, uncommitted changes and who
    /// uses it. Changes nothing.
    List {
        /// Repo root. Default: git top-level of the current directory.
        #[arg(long)]
        root: Option<PathBuf>,
    },
    /// Remove the worktrees whose branch is merged into the default branch at the same
    /// commit. Keeps one with uncommitted changes, a lock, an open thread or a process in
    /// it. Branches stay. Without `--yes` it only prints what it would do.
    Clean {
        /// Do it.
        #[arg(long)]
        yes: bool,
        /// Also the worktrees that Connor did not make.
        #[arg(long)]
        all: bool,
        /// Keep the worktrees and delete only their build folders (ignored folders with a
        /// `CACHEDIR.TAG`, such as `target/`), merged or not.
        #[arg(long)]
        builds: bool,
        /// Repo root. Default: git top-level of the current directory.
        #[arg(long)]
        root: Option<PathBuf>,
    },
}

impl WorktreeCommands {
    /// `--root`, whose settings the command reads.
    pub(crate) fn root(&self) -> Option<&Path> {
        match self {
            Self::List { root } | Self::Clean { root, .. } => root.as_deref(),
        }
    }
}

pub(crate) struct WorktreeCommand;

impl WorktreeCommand {
    pub(crate) fn execute(command: &WorktreeCommands) -> Result<ExitCode, String> {
        let (WorktreeCommands::List { root } | WorktreeCommands::Clean { root, .. }) = command;
        let root = RootHelpers::resolve(root.as_deref())?;
        SessionData::prepare(&root);
        match *command {
            WorktreeCommands::List { .. } => {
                Out::line(Self::table(&Cleanup::scan(&root)?).trim_end());
                Ok(ExitCode::SUCCESS)
            }
            WorktreeCommands::Clean {
                yes, all, builds, ..
            } => {
                if yes && !builds {
                    // The archive scripts run only in a trusted repo.
                    TrustGate::ensure(&root)?;
                }
                let plan = CleanPlan {
                    cleanup: &Cleanup::scan(&root)?,
                    all,
                    builds,
                };
                Out::line(plan.preview(yes).trim_end());
                let done = !yes || plan.run(&mut |line| Out::line(&line));
                // 2 when one could not be removed; the others still go.
                Ok(ExitCode::from(if done { 0 } else { EXIT_FAILURE }))
            }
        }
    }

    pub(crate) fn table(cleanup: &Cleanup) -> String {
        let mut rows: Vec<&TrackedWorktree> = cleanup.worktrees.iter().collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row.bytes));
        let mut text = Self::gh_warning(cleanup);
        if rows.is_empty() {
            return text + "(no worktrees)\n";
        }
        text.push_str(&format!(
            "{:>9} {:>9}  {:<26} {}\n",
            "size", "builds", "pull request", "branch, folder"
        ));
        for row in &rows {
            text.push_str(&format!(
                "{:>9} {:>9}  {:<26} {}  {}\n",
                Self::size(row.bytes),
                Self::size(row.build_bytes),
                row.pr.label(),
                Self::branch(row),
                Self::folder(&cleanup.main, row),
            ));
            let notes = Self::notes(row);
            if !notes.is_empty() {
                text.push_str(&format!("{:49}{}\n", "", notes.join("; ")));
            }
        }
        let sum = |bytes: fn(&TrackedWorktree) -> Option<u64>| {
            Self::size(Some(rows.iter().filter_map(|row| bytes(row)).sum()))
        };
        text + &format!(
            "{:>9} {:>9}  {} worktree(s)\n",
            sum(|row| row.bytes),
            sum(|row| row.build_bytes),
            rows.len()
        )
    }

    fn notes(row: &TrackedWorktree) -> Vec<String> {
        let mut notes = Vec::new();
        if row.missing {
            notes.push("the folder is gone".to_string());
        }
        if let Some(reason) = &row.checkout.locked {
            let dead = if row.dead_lock {
                " (that process is gone)"
            } else {
                ""
            };
            notes.push(format!("locked: {reason}{dead}"));
        }
        if let Some(who) = &row.in_use {
            notes.push(format!("in use: {who}"));
        }
        if row.uncommitted > 0 {
            notes.push(format!("{} uncommitted file(s)", row.uncommitted));
        }
        if row.keep(true) == Some(Keep::Unreadable) {
            notes.push(Keep::Unreadable.label().to_string());
        }
        notes
    }

    fn gh_warning(cleanup: &Cleanup) -> String {
        cleanup.gh_error.as_ref().map_or_default(|err| {
            format!("warning: no pull request is known, so nothing counts as merged: {err}\n")
        })
    }

    fn branch(row: &TrackedWorktree) -> &str {
        row.checkout.branch.as_deref().unwrap_or("(detached)")
    }

    fn folder(main: &Path, row: &TrackedWorktree) -> String {
        let path = &row.checkout.path;
        path.strip_prefix(main)
            .unwrap_or(path)
            .display()
            .to_string()
    }

    fn size(bytes: Option<u64>) -> String {
        bytes.map_or_else(|| "?".to_string(), AttachmentHelpers::human_size)
    }
}

/// One `connor worktree clean`, or `/worktree clean` in the terminal UI.
pub(crate) struct CleanPlan<'a> {
    pub(crate) cleanup: &'a Cleanup,
    pub(crate) all: bool,
    pub(crate) builds: bool,
}

impl CleanPlan<'_> {
    fn keep(&self, row: &TrackedWorktree) -> Option<Keep> {
        if self.builds {
            row.keep_builds(self.all)
        } else {
            row.keep(self.all)
        }
    }

    fn bytes(&self, row: &TrackedWorktree) -> Option<u64> {
        if self.builds {
            row.build_bytes
        } else {
            row.bytes
        }
    }

    /// The worktrees it changes, biggest first.
    pub(crate) fn chosen(&self) -> Vec<&TrackedWorktree> {
        let mut rows: Vec<&TrackedWorktree> = self
            .cleanup
            .worktrees
            .iter()
            .filter(|row| self.keep(row).is_none() && !(self.builds && row.builds.is_empty()))
            .collect();
        rows.sort_by_key(|row| std::cmp::Reverse(self.bytes(row)));
        rows
    }

    fn preview(&self, yes: bool) -> String {
        let mut text = self.text(yes);
        if !yes && !self.chosen().is_empty() {
            text.push_str("Nothing was removed. Add --yes to do it.");
            if !self.builds {
                text.push_str(" Branches stay.");
            }
            text.push('\n');
        }
        text
    }

    /// What it removes (`yes`: now) and how many it keeps, and why.
    pub(crate) fn text(&self, yes: bool) -> String {
        let rows = self.chosen();
        let mut text = if self.builds {
            String::new()
        } else {
            WorktreeCommand::gh_warning(self.cleanup)
        };
        let total = rows.iter().filter_map(|row| self.bytes(row)).sum();
        let what = if self.builds {
            "the build folders of "
        } else {
            ""
        };
        text.push_str(&format!(
            "{} {what}{} worktree(s), up to {}:\n",
            if yes { "Removing" } else { "Would remove" },
            rows.len(),
            WorktreeCommand::size(Some(total)),
        ));
        for row in &rows {
            let state = if row.missing {
                "folder is gone".to_string()
            } else {
                row.pr.label()
            };
            text.push_str(&format!(
                "{:>9}  {state}  {}  {}\n",
                WorktreeCommand::size(self.bytes(row)),
                WorktreeCommand::branch(row),
                WorktreeCommand::folder(&self.cleanup.main, row),
            ));
            if self.builds {
                continue;
            }
            if !row.ignored.is_empty() {
                let shown = row.ignored.len().min(IGNORED_SHOWN);
                let more = match row.ignored.len() - shown {
                    0 => String::new(),
                    more => format!(" and {more} more"),
                };
                text.push_str(&format!(
                    "{:11}deletes ignored files: {}{more}\n",
                    "",
                    row.ignored[..shown].join(", ")
                ));
            }
            if let Some(branch) = &row.lost_branch {
                text.push_str(&format!(
                    "{:11}its thread cannot open again: the branch `{branch}` is gone\n",
                    ""
                ));
            }
        }
        let mut kept: BTreeMap<Keep, usize> = BTreeMap::new();
        for why in self
            .cleanup
            .worktrees
            .iter()
            .filter_map(|row| self.keep(row))
        {
            *kept.entry(why).or_default() += 1;
        }
        for (why, count) in kept {
            text.push_str(&format!("Keeps {count}: {}\n", why.label()));
        }
        text
    }

    /// Removes them and tells `say` about each; `false` when one could not be removed.
    pub(crate) fn run(&self, say: &mut dyn FnMut(String)) -> bool {
        let mut all = true;
        for row in self.chosen() {
            let done = if self.builds {
                self.cleanup.remove_builds(row, self.all)
            } else {
                self.cleanup.remove(row, self.all)
            };
            let folder = WorktreeCommand::folder(&self.cleanup.main, row);
            match done {
                Ok(()) => say(format!("removed  {folder}")),
                Err(err) => {
                    say(format!("kept     {folder}: {err}"));
                    all = false;
                }
            }
        }
        all
    }
}
