//! History group (#267): compact, summary, handoff, context.

use super::{ArgKind, ArgSpec, CommandGroup, CommandSpec};

pub(super) const COMMANDS: &[CommandSpec] = &[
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
        "The summary is sent with the system prompt. `/summary edit` opens it in the editor (web: the History view; terminal: $VISUAL or $EDITOR) and saves it; empty text removes it. Editing waits for a run to end.",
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
        "Show the context view; `/context add <text>`, `/context clear`",
    )
    .args(&[ArgSpec::optional("add <text> | clear", ArgKind::Text)])
    .details(
        "`/context` shows what goes into the prompt (system prompt parts, wraps, hooks, summary, pending context). `/context add <text>` adds a `[context]` note to your next message (after any note already there); in the terminal, `/context add` with no text opens $EDITOR. `/context clear` removes the pending notes. Adding and clearing wait for a run to end.",
    )
    .read_only(),
];
