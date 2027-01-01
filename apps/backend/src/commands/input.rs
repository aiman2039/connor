//! Input group (#270): message queue and `$EDITOR`. Input history (↑ ↓, Ctrl+R) has
//! keys only, no command.
//!
//! Add commands to `COMMANDS` with `CommandSpec::new(name, CommandGroup::Input, summary)`.

use super::{ArgKind, ArgSpec, CommandGroup, CommandSpec};

pub(super) const COMMANDS: &[CommandSpec] = &[
    CommandSpec::new("memory", CommandGroup::Input, "Show or add repo memory")
        .args(&[ArgSpec::optional("list | add <text>", ArgKind::Text)])
        .details("Use /memory to show MEMORY.md or /memory add <text> to save a line for all threads."),
    CommandSpec::new(
        "queue",
        CommandGroup::Input,
        "Show the messages that wait for the run",
    )
    .args(&[ArgSpec::optional("add <text> | send | drop <n> | clear", ArgKind::Text)])
    .details(
        "A message sent during a run waits on the thread (kept with the thread log, so it survives a restart; a lead's `prompt_thread` adds to the same queue). The run reads your messages after its current step. An agent CLI (Claude, Codex) reads none inside a run. `/queue add <text>` keeps a message for after the run. When a run ends done, at the step limit or at a hook block, the first message that still waits starts the next run. A pause for a permission, a cancel or an error keeps the queue. After a restart nothing starts by itself: `/queue send` starts the first message, or a new message runs first and the queue follows it. `/queue drop <n>` drops one, `/queue clear` drops all.",
    )
    .read_only(),
    CommandSpec::new(
        "editor",
        CommandGroup::Input,
        "Edit the input in $VISUAL or $EDITOR (Ctrl+G)",
    )
    .details(
        "Opens the input in `$VISUAL`, else `$EDITOR`, else `vi`. Saving and quitting puts the text back in the input. A non-zero exit keeps the input as it was.",
    )
    .read_only(),
];
