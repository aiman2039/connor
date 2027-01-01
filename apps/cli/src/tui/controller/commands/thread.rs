//! Thread group (#265): help, new, clear, quit; and the wake of a lead (#780).

use connor_backend::agent::{AgentThread, CliStates, ForkHelpers, LeadWake};
use connor_backend::commands::ParsedCommand;
use connor_backend::llm::ContentBlock;

use super::Controller;

/// A finished reply and its text.
pub(in crate::tui::controller) struct Reply {
    pub text: String,
}

impl Controller {
    pub(super) fn thread_command(&mut self, cmd: &ParsedCommand) -> Result<(), String> {
        match cmd.name() {
            "help" => self.show_help(cmd.arg(0))?,
            "new" => self.new_thread(cmd.arg(0))?,
            "issue" => self.new_thread_from_issue(cmd.arg(0).unwrap_or_default())?,
            "clear" => self.clear_context()?,
            "archive" => self.archive(cmd.arg(0).unwrap_or_default())?,
            "delete" => self.delete_command(cmd.arg(0).unwrap_or_default())?,
            "quit" => self.quit(),
            _ => return Err(Self::not_wired(cmd)),
        }
        Ok(())
    }

    /// `/clear`: drops the context the model sees (messages, summary, CLI session) and
    /// empties the view. The thread log keeps the old messages.
    fn clear_context(&mut self) -> Result<(), String> {
        let open = self.open.as_ref().ok_or("open a thread first")?;
        let id = open.header.id.clone();
        let provider = open.header.provider.clone();
        self.change_thread("clear the context", AgentThread::clear_context)?;
        if CliStates::instance_of(&provider).is_some() {
            CliStates::new(&self.root)
                .clear_session(&id)
                .map_err(|err| err.to_string())?;
        }
        let tokens = crate::tui::transcript::TokenUse::of(self.open_view()?);
        self.app.transcript.tokens = tokens;
        self.app.transcript.clear_view();
        Ok(())
    }

    /// "Continue it when its threads end" in the lead's menu: wake on child done (#780).
    pub(in crate::tui::controller) fn set_wake(
        &mut self,
        id: &str,
        on: bool,
    ) -> Result<(), String> {
        let header = LeadWake::set(&self.store, id, on).map_err(|err| err.to_string())?;
        let open = self.open.as_mut().filter(|open| open.header.id == id);
        let is_open = open.is_some();
        if let Some(open) = open {
            open.header = header;
        }
        self.app.flash = Some(
            match (on, is_open) {
                (true, true) => "It continues when one of its threads ends",
                (true, false) => "It continues when one of its threads ends, while it is open",
                (false, _) => "It waits for you when its threads end",
            }
            .to_string(),
        );
        if on && is_open {
            // A note that already waits starts now when nothing else waits for the user.
            self.user_acted();
            self.wake_lead(id);
        }
        Ok(())
    }

    /// The open lead's wake (#780), once a child of it ended here at least
    /// `LeadWake::SETTLE` ago: its wake note starts as a run when the lead is idle and
    /// `LeadWake::ready`. A lead that is not open keeps the note in its queue.
    pub(in crate::tui::controller) fn maybe_wake(&mut self) {
        let Some(id) = self.open.as_ref().map(|o| o.header.id.clone()) else {
            return;
        };
        if self.quit.asked()
            || self.app.status.running
            || self.starting.is_some()
            || !self.threads.wake_due(&id)
        {
            return;
        }
        self.threads.woke(&id);
        self.wake_lead(&id);
    }

    pub(super) fn wake_lead(&mut self, id: &str) {
        if self.quit.asked() || self.app.status.running || self.app.request.is_some() {
            return;
        }
        let Ok(mut rows) = self.store.summaries() else {
            return;
        };
        self.threads.mark(&mut rows);
        if self.wakes_spent() {
            self.reload_queue();
            return;
        }
        if LeadWake::ready(&self.store, id).unwrap_or(false)
            && let Err(reason) = self.send_first_queued()
        {
            self.app.transcript.notice(reason);
        }
    }

    /// The finished replies of `thread`, oldest first (the agent's last text of each
    /// turn that called no tools).
    pub(in crate::tui::controller) fn finished_replies(thread: &AgentThread) -> Vec<Reply> {
        ForkHelpers::fork_points(thread)
            .into_iter()
            .map(|keep| {
                let text = thread.messages[keep - 1]
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        ContentBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                Reply { text }
            })
            .collect()
    }
}
