//! Thread group (#265): help, new, issue (#526), clear, archive, delete, quit.

use super::{ArgKind, ArgSpec, CommandGroup, CommandSpec};

pub(super) const COMMANDS: &[CommandSpec] = &[
    CommandSpec::new(
        "help",
        CommandGroup::Thread,
        "List commands, or show one command",
    )
    .args(&[ArgSpec::optional("command", ArgKind::Command)])
    .details("`/help` lists every command by group. `/help <command>` shows its usage and notes.")
    .read_only(),
    CommandSpec::new(
        "new",
        CommandGroup::Thread,
        "Start a new thread in the current scope",
    )
    .args(&[ArgSpec::optional("goal", ArgKind::Text)])
    .details(
        "The optional goal is re-sent every turn. The new thread gets its own worktree when worktrees are on. It may start other threads on components, each in its own worktree; `/fleet` shows them, and their permission requests come to you.",
    ),
    CommandSpec::new(
        "issue",
        CommandGroup::Thread,
        "Start a new thread from a GitHub issue or pull request",
    )
    .args(&[ArgSpec::required("issue", ArgKind::Text)])
    .details(
        "`/issue 123`, `/issue #123`, `/issue owner/repo#123` or a GitHub URL. Needs the `gh` CLI (signed in). The goal is `#123 <title>`; the issue text is attached to your next message as a `[context]` note. The worktree branch is `connor/123-<title>`. A pull request's worktree starts from its head commit, and pushes go to its branch.",
    ),
    CommandSpec::new(
        "clear",
        CommandGroup::Thread,
        "Clear the context the model sees and the view",
    )
    .details(
        "Drops the messages, the summary and the turn state the next call sends, and starts a new session for an agent CLI. The thread log keeps the old messages; the view is emptied too.",
    ),
    CommandSpec::new(
        "archive",
        CommandGroup::Thread,
        "Hide this thread from thread lists (`/archive off` shows it again)",
    )
    .args(&[ArgSpec::optional("off|show|hide", ArgKind::Text)])
    .details(
        "`/archive` hides the open thread from thread lists; its log, worktree and branch stay. `/archive off` shows it again. `/archive show` lists archived threads too (marked archived); `/archive hide` hides them again.",
    ),
    CommandSpec::new(
        "delete",
        CommandGroup::Thread,
        "Delete this thread and its worktree folder (asks first; the branch stays)",
    )
    .args(&[ArgSpec::optional("--force", ArgKind::Text)])
    .details(
        "Asks for a confirmation, then deletes the thread log and removes the thread's worktree folder. The branch `connor/<id>` is kept (merge it or delete it with git). Refused with uncommitted changes in the worktree unless `--force`, during a run, and for a delegated thread (it shares its parent's worktree: delete the parent, which deletes its delegated threads too, or archive it).",
    )
    .needs_thread(),
    CommandSpec::new(
        "quit",
        CommandGroup::Thread,
        "Quit (stops a run after its current step)",
    )
    .aliases(&["exit"])
    .read_only(),
];
