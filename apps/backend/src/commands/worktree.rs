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
        "Show, apply or remove the thread's worktree; list or clean up all worktrees",
    )
    .args(&[ArgSpec::optional("action", ArgKind::Text)])
    .details(
        "`/worktree list` shows every worktree of the repo: pull request, size, uncommitted changes and who uses it. `/worktree clean` shows the worktrees whose work is merged and removes them after you confirm; the branches stay. `--all` includes the ones Connor did not make, `--builds` deletes only the build folders. These two need no open thread, and without one `/worktree` is `/worktree list`. `/worktree` shows the path, branch, base commit, whether the folder exists, and how many files have uncommitted changes. `/worktree merge-command` gives `git merge connor/<id>`. `/worktree apply [ff|merge|cherry-pick]` previews applying the branch's commits to the branch of the main checkout (method, commits, files, predicted conflicts) and writes nothing; `/worktree apply confirm [--remove]` applies that preview, only when the branch and the main checkout did not change since, and with `--remove` removes the worktree folder after (the branch stays). It is refused during a run, for a delegated thread, and when the main checkout has uncommitted changes, a merge or rebase in progress, or no branch checked out; a conflict aborts it and leaves the main checkout as it was. Connor never applies by itself. `/worktree remove` deletes the folder and keeps the branch; it refuses uncommitted changes unless you add `--force`, refuses during a run, and refuses for a delegated thread (remove it from the parent thread).",
    )
    .needs_thread_but(&["", "list", "clean"])
    .read_only(),
    CommandSpec::new(
        "run",
        CommandGroup::Worktree,
        "List, start or stop the worktree's run actions (scripts.run)",
    )
    .args(&[ArgSpec::optional("action", ArgKind::Text)])
    .details(
        "Run actions are the named `scripts.run.<name>` commands in the root `.connor.jsonc` of the main checkout, such as a dev server. They run in the thread's worktree with `CONNOR_PORT` and the other worktree variables, only in a trusted repo. `/run` lists them with their state (without a thread: the ones of the main checkout). `/run <name>` starts one, `/run <name> output` shows the end of its output, `/run <name> stop` sends SIGTERM to its process group and SIGKILL after 5 s. They also stop when the worktree is removed or Connor quits.",
    )
    .needs_thread_but(&[""])
    .read_only(),
];
