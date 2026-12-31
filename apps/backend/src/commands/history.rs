//! History group (#267): compact, summary, handoff, context, copy, export.

use super::{ArgKind, ArgSpec, CommandGroup, CommandSpec};

pub(super) const COMMANDS: &[CommandSpec] = &[
    CommandSpec::new("trace", CommandGroup::History, "Inspect past calls, prompts and replies")
    .details("Use left and right to switch threads, up and down to select a call, Enter for details, / to search and f to filter. A CLI agent keeps its own system prompt private.").read_only(),
    CommandSpec::new(
        "compact",
        CommandGroup::History,
        "Summarize older turns now; optional focus for the summary",
    )
    .args(&[ArgSpec::optional("focus", ArgKind::Text)])
    .details(
        "Replaces the turns before your latest message with a summary (merged with any earlier one). The focus tells the summary what to keep in detail, e.g. `/compact keep the API decisions`. Uses the model once; shows the new summary.",
    )
    .needs_thread(),
    CommandSpec::new(
        "summary",
        CommandGroup::History,
        "Show the summary of earlier turns; `/summary edit` edits it",
    )
    .args(&[ArgSpec::optional("edit", ArgKind::Text)])
    .details(
        "The summary is sent with the system prompt. `/summary edit` opens it in Connor's own vim editor (`:w` saves, `:q` quits); empty text removes it. Editing waits for a run to end.",
    )
    .needs_thread()
    .read_only(),
    CommandSpec::new(
        "handoff",
        CommandGroup::History,
        "Continue in a fresh thread with the same scope, goal, model and summary",
    )
    .details(
        "Compacts first when the thread has history but no summary. The old thread is kept. The new worktree branches from this thread's branch tip; uncommitted changes stay here.",
    )
    .needs_thread(),
    CommandSpec::new(
        "context",
        CommandGroup::History,
        "Show and edit what goes with your messages, and the conversation",
    )
    .args(&[ArgSpec::optional("text", ArgKind::Text)])
    .details(
        "`/context` opens a list of what the agent reads besides your message: what goes with the next message only, with every message of this thread, and with every message of every thread (from `.connor.jsonc`); then the conversation and, for a model of Connor's own loop, Connor's instructions, rules and tools. \"+ Add text\" and \"+ Add a file\" add something there. Enter edits it, Space turns it off or on for this thread, x removes it. It works the same for Claude, Codex and OpenCode: they get it with your next message, and again only when it changes. Words after `/context` stay in the message box. Changes wait for a run to end.",
    )
    .read_only(),
    CommandSpec::new(
        "copy",
        CommandGroup::History,
        "Copy the latest reply (or the Nth latest) to the clipboard",
    )
    .args(&[ArgSpec::optional("N", ArgKind::Text)])
    .details(
        "`/copy` copies the last finished reply; `/copy 2` the one before. Uses OSC 52 (works over SSH when the terminal allows it) and `pbcopy`, `wl-copy` or `xclip` when found; it says which worked.",
    )
    .needs_thread()
    .read_only(),
    CommandSpec::new(
        "export",
        CommandGroup::History,
        "Write the thread as Markdown",
    )
    .args(&[
        ArgSpec::optional("file", ArgKind::Path),
        ArgSpec::optional("--force", ArgKind::Text),
    ])
    .details(
        "Goal, scope, model, the summary, then the messages; tool calls are collapsed with cut results. Writes `connor-thread-<id>.md` (or `file`) in the current folder and refuses to overwrite a file unless `--force`.",
    )
    .needs_thread()
    .read_only(),
];
