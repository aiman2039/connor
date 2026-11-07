//! Thread group (#265): help, new, fork, clear, threads, quit.

use connor_backend::commands::ParsedCommand;

use super::Controller;
use crate::tui::keys::Focus;

impl Controller {
    pub(super) fn thread_command(&mut self, cmd: &ParsedCommand) -> Result<(), String> {
        match cmd.name() {
            "help" => self.show_help(cmd.arg(0))?,
            "new" => {
                self.new_thread(cmd.arg(0))?;
                self.app.focus = Focus::Input;
            }
            "fork" => {
                self.fork()?;
                self.app.focus = Focus::Input;
            }
            "clear" => self.app.transcript.clear_view(),
            "threads" => self.app.focus = Focus::Threads,
            "quit" => self.quit(),
            _ => return Err(Self::not_wired(cmd)),
        }
        Ok(())
    }
}
