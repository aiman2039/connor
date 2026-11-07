//! Worktree group (#268). Match each command name of the group to its action here.

use connor_backend::commands::ParsedCommand;

use super::Controller;

impl Controller {
    #[allow(clippy::unused_self, reason = "no commands in this group yet")]
    pub(super) fn worktree_command(&mut self, cmd: &ParsedCommand) -> Result<(), String> {
        Err(Self::not_wired(cmd))
    }
}
