//! Thread group (#265): help, new, orchestrate (#657), issue (#526), fork, rewind, clear, threads, quit.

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
        "The optional goal is re-sent every turn. The new thread gets its own worktree when worktrees are on.",
    ),
    CommandSpec::new(
        "orchestrate",
        CommandGroup::Thread,
        "Start a new lead thread in the current scope: it may start and follow threads",
    )
    .args(&[ArgSpec::optional("goal", ArgKind::Text)])
    .details(
        "A lead thread gets spawn_thread, list_threads, read_thread, wait_threads and prompt_thread (in `connor serve` and `connor tui`). Each thread it starts works on a component in its own worktree; its permission requests come to you (Fleet, notifications), never to the lead. Lead is set only when the thread is made: here, the Lead thread switch in New thread, or `connor thread new --orchestrate`. Fleet's Stop children cancels a lead's working threads (terminal: `s` twice on the lead in /fleet). In the terminal the threads run in the terminal's process: quitting stops them. Limits: 5 threads working at once, 10 starts or follow-ups per turn.",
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
        "Clear the visible transcript (history is kept)",
    )
    .details(
        "Only the view is cleared. The thread, its history and what the model sees do not change. Open the thread again to see all of it.",
    )
    .read_only(),
    CommandSpec::new(
        "threads",
        CommandGroup::Thread,
        "Open the thread list to pick a thread",
    )
    .aliases(&["resume"])
    .read_only(),
    CommandSpec::new(
        "quit",
        CommandGroup::Thread,
        "Quit (stops a run after its current step)",
    )
    .aliases(&["exit"])
    .tui_only()
    .read_only(),
];
