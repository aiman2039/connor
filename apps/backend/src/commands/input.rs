//! Input group (#270): message queue and `$EDITOR`. Input history (↑ ↓, Ctrl+R) has
//! keys only, no command.
//!
//! Add commands to `COMMANDS` with `CommandSpec::new(name, CommandGroup::Input, summary)`.

use super::{ArgKind, ArgSpec, CommandGroup, CommandSpec};

pub(super) const COMMANDS: &[CommandSpec] = &[
    CommandSpec::new(
        "queue",
        CommandGroup::Input,
        "Show the messages queued for the end of the run",
    )
    .args(&[ArgSpec::optional("send | drop <n> | clear", ArgKind::Text)])
    .details(
        "A message sent during a run is queued on the thread (kept by the server, so it survives a reload or a restart; a lead and `connor thread prompt --queue` add to the same queue). When a run ends done, the first queued message starts the next run. A pause for a permission, a cancel, a hook block or an error keeps the queue. After a restart nothing starts by itself: `/queue send` starts the first message, or a new message runs first and the queue follows it. `/queue drop <n>` drops one, `/queue clear` drops all.",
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
    .tui_only()
    .read_only(),
];
