//! Setup group (#263 P2): `/init`. Custom commands (`.connor/commands/*.md`) are not in
//! a table; [`super::CustomCommands`] loads them per scope.

use super::{ArgKind, ArgSpec, CommandGroup, CommandSpec};

pub(super) const COMMANDS: &[CommandSpec] = &[CommandSpec::new(
    "init",
    CommandGroup::Setup,
    "Draft or refresh the component's .connor.md from the code",
)
.args(&[ArgSpec::optional("component", ArgKind::Component), ArgSpec::optional("--refresh", ArgKind::Text)])
.details(
    "Use /init --auto --refresh in a root thread to preview repository changes with its model. It scans first and asks before it uses the model; add --component <folder>, --agent or --max-calls, and stop a run with /init --auto --stop. Plain /init works on the component that holds the thread's scope, or the named component folder, in the main tree. Without a `.connor.md` it writes one as `connor init` does: title, one line, and `uses` from the real dependencies; no model is asked. With a `.connor.md` it asks the thread's model for better prose (purpose paragraph, notes for agents). The ```connor block stays as it is, except that missing real `uses` are added. The proposal shows as a diff and is written only when you confirm. The first run can take a while (code index).",
)];
