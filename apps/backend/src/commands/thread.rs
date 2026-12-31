//! Thread group (#265): help, new, issue (#526), fork, rewind, clear, quit.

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
        "fork",
        CommandGroup::Thread,
        "Fork this thread after its last finished reply",
    )
    .details(
        "The fork keeps the full history. Its worktree branches from this thread's branch tip; uncommitted changes stay here.",
    )
    .needs_thread(),
    CommandSpec::new(
        "rewind",
        CommandGroup::Thread,
        "Pick an earlier reply and continue from it in a fork",
    )
    .details(
        "Lists the finished replies (newest first) with their first line. The pick starts a new thread with the history up to that reply and opens it; this thread stays as it is (Connor never rewrites a thread). Terminal: also Esc Esc on an empty input.",
    )
    .needs_thread(),
    CommandSpec::new(
        "clear",
        CommandGroup::Thread,
        "Clear the context the model sees and the view",
    )
    .details(
        "Drops the messages, the summary and the turn state the next call sends, and starts a new session for an agent CLI. The thread log keeps the old messages; the view is emptied too.",
    ),
    CommandSpec::new(
        "quit",
        CommandGroup::Thread,
        "Quit (stops a run after its current step)",
    )
    .aliases(&["exit"])
    .read_only(),
];
