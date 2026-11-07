//! Input group (#270). Match each command name of the group to its action here.

use connor_backend::commands::ParsedCommand;

use super::Controller;

impl Controller {
    pub(super) fn input_command(&mut self, cmd: &ParsedCommand) -> Result<(), String> {
        match cmd.name() {
            "queue" => self.queue_command(cmd.arg(0)),
            "editor" => {
                self.external_editor();
                Ok(())
            }
            _ => Err(Self::not_wired(cmd)),
        }
    }
}
