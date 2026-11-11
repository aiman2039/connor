//! Thread group (#265): help, new, orchestrate (#657), wake (#780), issue (#526), fork, rewind, clear,
//! threads, quit.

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
        "A lead thread gets spawn_thread, list_threads, read_thread, wait_threads, prompt_thread, thread_options and stop_thread (in `connor serve` and `connor tui`). Each thread it starts works on a component in its own worktree; its permission requests come to you (Fleet, notifications), never to the lead. Lead is set only when the thread is made: here, the Lead thread switch in New thread, or `connor thread new --orchestrate`. Fleet's Stop children cancels a lead's working threads, and Stop lead and children the lead too (terminal: `s` or `S` twice on the lead in /fleet). In the terminal the threads run in the terminal's process: quitting stops them. Limits: 5 threads working at once, 10 starts or follow-ups per turn.",
    ),
    CommandSpec::new(
        "wake",
        CommandGroup::Thread,
        "Wake on child done: show it, or turn it on or off for this lead thread",
    )
    .args(&[ArgSpec::optional("on|off", ArgKind::Text)])
    .details(
        "Off by default; only you set it (here, or the Fleet card of the lead), never the agent. When it is on and a thread this lead started ends (done, error or stopped), Connor starts a lead run with a note that names the thread and how it ended; threads that end close together give one run. The lead holds no run open while it waits. No wake run starts while a request waits for your approval, while the lead has an interrupted wait, while another queued message waits before the note, or once the threads' cost cap is reached: the note then waits in the lead's queue for you. After a restart the switch stays, and a note kept over the restart waits for you. In the terminal the wake run starts when the lead is the open thread.",
    )
    .needs_thread(),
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
