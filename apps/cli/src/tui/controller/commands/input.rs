//! Input group (#270). Match each command name of the group to its action here.

use connor_backend::agent::MemoryHelpers;
use connor_backend::commands::ParsedCommand;

use super::Controller;
use crate::tui::state::Overlay;

impl Controller {
    pub(super) fn input_command(&mut self, cmd: &ParsedCommand) -> Result<(), String> {
        match cmd.name() {
            "memory" => self.memory_command(cmd.arg(0)),
            "queue" => self.queue_command(cmd.arg(0)),
            "editor" => {
                self.external_editor();
                Ok(())
            }
            _ => Err(Self::not_wired(cmd)),
        }
    }

    fn memory_command(&mut self, arg: Option<&str>) -> Result<(), String> {
        match arg.unwrap_or_default().trim() {
            "" | "list" => {
                let text = MemoryHelpers::read(&self.root)?
                    .unwrap_or_else(|| "No memory yet. Use /memory add <text>.".to_string());
                let lines = text.lines().map(str::to_owned).collect();
                self.app.overlay = Some(Overlay::new("Repo memory", lines));
            }
            other => {
                let text = other
                    .strip_prefix("add ")
                    .ok_or("Use /memory [list | add <text>]")?;
                MemoryHelpers::add(&self.root, text)?;
                self.app.transcript.notice("Saved to MEMORY.md".to_string());
            }
        }
        Ok(())
    }
}
