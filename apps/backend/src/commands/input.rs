//! Input group (#270): message queue and `$EDITOR`. Input history (↑ ↓, Ctrl+R) has
//! keys only, no command.
//!
//! Add commands to `COMMANDS` with `CommandSpec::new(name, CommandGroup::Input, summary)`.

use super::{ArgKind, ArgSpec, CommandGroup, CommandSpec};

pub(super) const COMMANDS: &[CommandSpec] = &[
    CommandSpec::new(
        "queue",
        CommandGroup::Input,
        "Show the message queued for the end of the run",
    )
    .args(&[ArgSpec::optional("clear", ArgKind::Text)])
    .details(
        "A message sent during a run is queued and sent when the run ends. A second message is added to the queued one (one message, blank line between). A run that pauses for a permission keeps the queue until the run ends. A cancelled or failed run puts the queued text back in the input. `/queue clear` drops it.",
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
