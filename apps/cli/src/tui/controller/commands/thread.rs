//! Thread group (#265): help, new, orchestrate (#657), wake (#780), fork, rewind, clear, threads,
//! quit.

use connor_backend::agent::{AgentThread, CliStates, ForkHelpers, LeadWake};
use connor_backend::commands::ParsedCommand;
use connor_backend::llm::ContentBlock;

use super::Controller;
use crate::tui::state::{Overlay, PickItem, PickKind};
use crate::tui::view::lines::LineHelpers;

/// Characters of a reply's first line in the rewind picker.
const REWIND_LINE: usize = 100;

/// A finished reply: where a fork after it cuts, and its text.
pub(in crate::tui::controller) struct Reply {
    pub keep: usize,
    pub text: String,
}

impl Controller {
    pub(super) fn thread_command(&mut self, cmd: &ParsedCommand) -> Result<(), String> {
        match cmd.name() {
            "help" => self.show_help(cmd.arg(0))?,
            "new" => self.new_thread(cmd.arg(0))?,
            "orchestrate" => {
                // Every root thread is a lead now; the command keeps its notice.
                self.new_thread(cmd.arg(0))?;
                self.app.transcript.notice(
                    "Lead thread: it may start threads on components (spawn_thread), each in its own worktree, running in this process. Their permission requests come to you in Threads (Tab); quitting stops them.".to_string(),
                );
            }
            "wake" => self.wake_command(cmd.arg(0))?,
            "issue" => self.new_thread_from_issue(cmd.arg(0).unwrap_or_default())?,
            "fork" => self.fork()?,
            "rewind" => self.show_rewind()?,
            "clear" => self.clear_context()?,
            "threads" => self.fleet_command(),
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

    /// `/wake`: shows wake on child done of the open lead; `/wake on|off` sets it (#780).
    pub(in crate::tui::controller) fn wake_command(
        &mut self,
        arg: Option<&str>,
    ) -> Result<(), String> {
        let open = self.open.as_ref().ok_or("open a lead thread first")?;
        let on = match arg.map(str::trim) {
            None | Some("") => {
                let state = if open.header.wake_on_child_done {
                    "on"
                } else {
                    "off"
                };
                self.app.transcript.notice(format!(
                    "wake on child done is {state}: /wake on starts a run of this lead when one of its threads ends (done, error or stopped)"
                ));
                return Ok(());
            }
            Some("on") => true,
            Some("off") => false,
            Some(other) => return Err(format!("`/wake {other}`: usage: /wake [on|off]")),
        };
        let header =
            LeadWake::set(&self.store, &open.header.id, on).map_err(|err| err.to_string())?;
        let id = header.id.clone();
        if let Some(open) = self.open.as_mut() {
            open.header = header;
        }
        self.app.flash = Some(if on {
            "wake on child done on: a thread of this lead that ends starts a lead run with a note"
                .to_string()
        } else {
            "wake on child done off".to_string()
        });
        if on {
            // A note that already waits starts now when nothing else waits for the user.
            self.wake_lead(&id);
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

    fn wake_lead(&mut self, id: &str) {
        if self.quit.asked() || self.app.status.running || self.app.request.is_some() {
            return;
        }
        let Ok(mut rows) = self.store.summaries() else {
            return;
        };
        self.threads.mark(&mut rows);
        if LeadWake::ready(&self.store, id, &rows).unwrap_or(false)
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
                Reply { keep, text }
            })
            .collect()
    }

    /// `/rewind`, Esc Esc: pick a finished reply (newest first) to fork from.
    pub(in crate::tui::controller) fn show_rewind(&mut self) -> Result<(), String> {
        self.not_running("rewind")?;
        let open = self.open.as_ref().ok_or("open a thread to rewind it")?;
        let thread = open.run.thread().ok_or("a run is in progress")?;
        let replies = Self::finished_replies(thread);
        if replies.is_empty() {
            return Err("nothing to rewind to: the thread has no finished reply yet".to_string());
        }
        let mut lines = vec![
            "Goes on from the reply in a new thread. This thread stays as it is.".to_string(),
            String::new(),
        ];
        let mut items = Vec::new();
        for (n, reply) in replies.iter().rev().enumerate() {
            items.push(PickItem::new(lines.len(), reply.keep.to_string()));
            let first = reply
                .text
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("(no text)");
            lines.push(format!(
                "{:>2}. {}",
                n + 1,
                LineHelpers::cut(first.trim(), REWIND_LINE)
            ));
        }
        let view = Overlay::new("Go back to an earlier reply", lines);
        self.app.overlay = Some(view.with_picks(PickKind::Rewind, items));
        Ok(())
    }

    /// Enter in the rewind picker: fork at the picked reply and open the fork.
    pub(in crate::tui::controller) fn rewind_to(&mut self, keep: &str) -> Result<(), String> {
        let keep: usize = keep
            .parse()
            .map_err(|_| format!("not a reply position: {keep}"))?;
        self.app.overlay = None;
        self.fork_at(Some(keep))?;
        Ok(())
    }
}
