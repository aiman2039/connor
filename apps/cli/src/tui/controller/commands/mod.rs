//! Slash commands in the terminal UI. The catalog (`connor_backend::commands`) parses
//! them; this module runs them. Each command group has its own file with one
//! `<group>_command` method, so a group adds its commands without touching the others.

mod account;
mod cleanup;
mod connor;
mod context;
mod context_add;
mod context_edit;
mod fleet;
mod history;
mod init_run;
mod input;
mod inspect;
mod mode;
mod model;
mod model_lists;
mod new_fleet;
mod plan;
mod review;
mod run_actions;
mod setup;
mod share;
mod thread;
mod worktree;

pub(super) use account::SecretInput;
pub(super) use cleanup::CleanupJobs;
use connor_backend::commands::{CommandGroup, CommandHelpers, ParsedCommand, Surface};
pub(super) use inspect::McpRestart;
pub(super) use model::StatusLines;
pub(super) use model_lists::ModelLists;
pub(super) use new_fleet::FleetJobs;
pub(super) use review::ReviewJobs;
pub(super) use setup::InitState;

use super::Controller;
use crate::tui::help::HelpView;
use crate::tui::state::Overlay;

impl Controller {
    /// Runs a parsed command. Mutating commands wait for the run to end; read-only
    /// ones also run during a run.
    pub(super) fn run_command(&mut self, cmd: &ParsedCommand) -> Result<(), String> {
        self.command_allowed(cmd)?;
        match cmd.spec.group {
            CommandGroup::Thread => self.thread_command(cmd),
            CommandGroup::Model => self.model_command(cmd),
            CommandGroup::History => self.history_command(cmd),
            CommandGroup::Worktree => self.worktree_command(cmd),
            CommandGroup::Connor => self.connor_command(cmd),
            CommandGroup::Inspect => self.inspect_command(cmd),
            CommandGroup::Input => self.input_command(cmd),
            CommandGroup::Mode => self.mode_command(cmd),
            CommandGroup::Account => self.account_command(cmd),
            CommandGroup::Setup => self.setup_command(cmd),
            CommandGroup::Review => self.review_command(cmd),
        }
    }

    /// The help overlay: every command and key, or one command's details.
    pub(super) fn show_help(&mut self, command: Option<&str>) -> Result<(), String> {
        self.reload_custom();
        let overlay = match command {
            None => Overlay::new("Help", HelpView::all(Surface::Tui, &self.app.custom)),
            Some(name)
                if CommandHelpers::find(name).is_none() && self.app.custom.find(name).is_some() =>
            {
                let custom = self.app.custom.find(name).map_or_default(HelpView::custom);
                Overlay::new("Help", custom)
            }
            Some(name) => {
                let spec = CommandHelpers::find(name).ok_or_else(|| {
                    let hint = CommandHelpers::suggest(name, Surface::Tui)
                        .map_or_default(|s| format!("; did you mean `/{s}`?"));
                    format!("unknown command `/{}`{hint}", name.trim_start_matches('/'))
                })?;
                Overlay::new("Help", HelpView::one(spec))
            }
        };
        self.app.overlay = Some(overlay);
        Ok(())
    }

    fn command_allowed(&self, cmd: &ParsedCommand) -> Result<(), String> {
        let spec = cmd.spec;
        if self.app.status.running && !spec.read_only {
            return Err(format!(
                "a run is in progress; `/{}` waits for it (or press Esc to cancel it)",
                spec.name
            ));
        }
        if spec.asks_for_thread(cmd.arg(0)) && self.open.is_none() {
            return Err(format!("`/{}` needs an open thread", spec.name));
        }
        Ok(())
    }

    /// For a command in the catalog that this surface does not run yet.
    fn not_wired(cmd: &ParsedCommand) -> String {
        format!("`/{}` is not available in the terminal UI yet", cmd.name())
    }
}
