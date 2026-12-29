//! History group (#267): compact, summary, handoff, context, copy, export.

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
        "Show and edit what the model reads: the conversation, and what Connor adds",
    )
    .args(&[ArgSpec::optional("add <text> | clear | pin <path> | unpin <path> | on <part> | off <part> | edit", ArgKind::Text)])
    .details(
        "`/context` lists what the model reads: the conversation now (its summary, and every message, reply, tool call and result), and what Connor adds to it: the text around each message, the parts of the system prompt, pinned files, and notes that wait for your next message. Enter opens a text in Connor's own vim editor (`:w` saves, `:q` goes back to the list), or shows it when it cannot change. Space turns a part off or on for this thread. `/context off <part>` and `/context on <part>` do the same by name. `/context pin <path>` adds a file to the system prompt (at most 8, 16 KB each), `/context unpin <path>` removes it. `/context edit` opens the `.connor.jsonc` that holds the prefixes and suffixes in Connor's own vim editor (`:w` saves, `:q` quits, `:wq` does both). `/context add <text>` adds a `[context]` note to your next message (after any note already there); in the terminal, `/context add` with no text opens the waiting notes in the editor. `/context clear` removes the pending notes. Adding and clearing wait for a run to end.",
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
