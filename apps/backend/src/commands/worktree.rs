//! Worktree group (#268): diff, worktree, run (#522).

use super::{ArgKind, ArgSpec, CommandGroup, CommandSpec};

pub(super) const COMMANDS: &[CommandSpec] = &[
    CommandSpec::new(
        "diff",
        CommandGroup::Worktree,
        "Show what this thread changed in its worktree",
    )
    .args(&[ArgSpec::optional("path", ArgKind::Path)])
    .details(
        "The diff is against the commit the thread started from: commits on its branch, uncommitted edits and new files. `/diff <path>` shows only that file (or folder). During a run it shows the diff as of now.",
    )
    .needs_thread()
    .read_only(),
    CommandSpec::new(
        "worktree",
        CommandGroup::Worktree,
        "Show the thread's worktree, copy the merge command, or remove it",
    )
    .args(&[ArgSpec::optional("action", ArgKind::Text)])
    .details(
        "`/worktree` shows the path, branch, base commit, whether the folder exists, and how many files have uncommitted changes. `/worktree merge-command` gives `git merge connor/<id>` (Connor never merges). `/worktree remove` deletes the folder and keeps the branch; it refuses uncommitted changes unless you add `--force`, refuses during a run, and refuses for a delegated thread (remove it from the parent thread).",
    )
    .needs_thread()
    .read_only(),
    CommandSpec::new(
        "run",
        CommandGroup::Worktree,
        "List, start or stop the worktree's run actions (scripts.run)",
    )
    .args(&[ArgSpec::optional("action", ArgKind::Text)])
    .details(
        "Run actions are the named `scripts.run.<name>` commands in the root `.connor.jsonc` of the main checkout, such as a dev server. They run in the thread's worktree with `CONNOR_PORT` and the other worktree variables, only in a trusted repo. `/run` lists them with their state. `/run <name>` starts one, `/run <name> output` shows the end of its output, `/run <name> stop` sends SIGTERM to its process group and SIGKILL after 5 s. They also stop when the worktree is removed or Connor quits. The web UI shows them as buttons in the worktree row.",
    )
    .tui_only()
    .needs_thread()
    .read_only(),
];
