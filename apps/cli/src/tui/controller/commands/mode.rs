//! Mode group (#263 P1): `/plan` (Shift+Tab) and `!cmd` lines.

use connor_backend::commands::{ParsedCommand, ShellLine};

use super::Controller;
use crate::tui::bridge::Job;
use crate::tui::transcript::Entry;

impl Controller {
    pub(super) fn mode_command(&mut self, cmd: &ParsedCommand) -> Result<(), String> {
        match cmd.name() {
            "plan" => {
                let on = match cmd.arg(0).map(str::trim) {
                    None | Some("") => None,
                    Some("on") => Some(true),
                    Some("off") => Some(false),
                    Some("approve") => return self.approve_plan(),
                    Some("edit") => return self.edit_plan(),
                    Some(other) => {
                        return Err(format!("`/plan {other}`: use /plan [on|off|edit|approve]"));
                    }
                };
                self.set_plan(on)
            }
            _ => Err(Self::not_wired(cmd)),
        }
    }

    /// Shift+Tab: plan mode on or off.
    pub(in crate::tui::controller) fn toggle_plan(&mut self) -> Result<(), String> {
        self.set_plan(None)
    }

    /// Enter on a line that starts with `!`. Errors go to the footer and keep the input.
    pub(in crate::tui::controller) fn submit_shell(
        &mut self,
        line: Result<ShellLine, String>,
    ) -> Result<(), String> {
        match line {
            Err(reason) => {
                self.app.flash = Some(reason);
                Ok(())
            }
            Ok(ShellLine::Message(text)) => {
                let typed = self.app.input.take();
                let sent = self.send(text);
                if sent.is_ok() {
                    self.remember(&typed);
                }
                sent
            }
            Ok(ShellLine::Command(argv)) => {
                let typed = self.app.input.take();
                self.remember(&typed);
                if let Err(reason) = self.shell(argv) {
                    self.app.input.restore(typed);
                    self.app.flash = Some(reason);
                }
                Ok(())
            }
        }
    }

    /// Runs `argv` through the agent's command gate; the output becomes a `[command]`
    /// note for the next message. An approval opens the permission prompt.
    fn shell(&mut self, argv: Vec<String>) -> Result<(), String> {
        if self.app.status.running {
            return Err("a run is in progress; `!` commands wait for it (Esc cancels it)".into());
        }
        self.not_starting()?;
        if self.open.is_none() {
            self.new_thread(None)?;
            // Its worktree may be made in the background.
            self.not_starting()?;
        }
        self.app
            .transcript
            .push(Entry::User(format!("! {}", argv.join(" "))));
        self.start(Job::Command(argv))
    }

    /// `None` toggles. Without an open thread it sets the mode of the next new thread.
    fn set_plan(&mut self, on: Option<bool>) -> Result<(), String> {
        self.not_running("change plan mode")?;
        let on = on.unwrap_or(!self.app.status.plan);
        if let Some(open) = &mut self.open {
            let thread = open.run.thread_mut().ok_or("a run is in progress")?;
            thread.set_plan(on)?;
            open.saved = self
                .store
                .save(thread, open.saved)
                .map_err(|err| err.to_string())?;
        }
        self.app.status.plan = on;
        self.app.transcript.notice(if on {
            "plan mode on: the agent reads and proposes; writes and other commands are refused (Shift+Tab or /plan off)".to_string()
        } else {
            "plan mode off: the agent may change files again".to_string()
        });
        Ok(())
    }
}

#[cfg(test)]
#[path = "mode_test.rs"]
mod tests;
