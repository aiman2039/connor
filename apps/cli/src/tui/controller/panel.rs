//! The choice panel: what opens it, and what each option does.

use connor_backend::agent::{Approval, Decision, QuestionAnswer, ToolHelpers};
use connor_backend::commands::{CommandHelpers, CommandLine, Surface};

use super::Controller;
use crate::tui::menu::MenuHelpers;
use crate::tui::panel::{AskFor, AskInput, Attention, Panel, PanelAct, RequestInput};
use crate::tui::sheet::{Sheet, SheetAsk, SheetKind, SheetRow};
use crate::tui::state::{Overlay, Popup};
use crate::tui::transcript::{Entry, ToolStatus};

impl Controller {
    /// Shows what the open thread waits for, or clears it. A draft in the input keeps the
    /// keys, so typing never answers a request.
    pub(super) fn set_request(&mut self, approval: Option<Approval>) {
        self.app.request = approval.map(|approval| {
            let diff = self.pending_edit(&approval);
            Panel::request(RequestInput {
                approval,
                scope: &self.scope(),
                diff: diff.as_deref(),
                focused: self.app.input.text().is_empty(),
            })
        });
    }

    /// The diff of the edit `approval` is about, from the call that waits.
    fn pending_edit(&self, approval: &Approval) -> Option<String> {
        let Approval::Write { .. } = approval else {
            return None;
        };
        let root = &self.open.as_ref()?.thread_root;
        let call = self
            .app
            .transcript
            .entries
            .iter()
            .rev()
            .find_map(|e| match e {
                Entry::Tool(t) if matches!(t.status, ToolStatus::Waiting | ToolStatus::Running) => {
                    Some(t)
                }
                _ => None,
            })?;
        let input = serde_json::from_str(&call.input).ok()?;
        ToolHelpers::preview_write(root, &call.name, &input)
    }

    pub(super) fn panel_move(&mut self, delta: isize) {
        if let Some(panel) = self.app.panel_mut() {
            panel.move_by(delta);
        }
    }

    /// A number key: picks that option.
    pub(super) fn panel_number(&mut self, number: usize) -> Result<(), String> {
        match self.app.panel_mut() {
            Some(panel) if number <= panel.options.len() => {
                panel.selected = number.saturating_sub(1);
                self.panel_pick()
            }
            _ => Ok(()),
        }
    }

    /// Enter: does what the selected option says.
    pub(super) fn panel_pick(&mut self) -> Result<(), String> {
        let Some(act) = self
            .app
            .panel_mut()
            .and_then(|p| p.options.get(p.selected).map(|o| o.act.clone()))
        else {
            return Ok(());
        };
        // A confirmation closes with any pick, and the window it belongs to closes with it;
        // a request closes when it is answered.
        if self.app.choice.take().is_some_and(|panel| panel.window) {
            self.app.overlay = None;
        }
        self.run_act(act)
    }

    /// Does what an option or a row of a window says.
    pub(super) fn run_act(&mut self, act: PanelAct) -> Result<(), String> {
        match act {
            PanelAct::Decide(decision) => self.decide(decision),
            PanelAct::Answer(choice) => self.answer(choice),
            PanelAct::Tell => {
                if let Some(request) = &mut self.app.request {
                    request.attention = Attention::Telling;
                }
                Ok(())
            }
            PanelAct::ShowEdit => {
                self.show_edit();
                Ok(())
            }
            PanelAct::Delete(id, force) => self.delete_thread(&id, force),
            PanelAct::Run(line) => self.run_line(&line),
            PanelAct::Ask(ask) => {
                self.ask(ask);
                Ok(())
            }
            PanelAct::Draft(line) => {
                self.draft_line(&line);
                Ok(())
            }
            PanelAct::ApprovePlan => self.approve_plan(),
            PanelAct::EditPlan => self.edit_plan(),
            PanelAct::EditFleet => self.new_fleet(),
            PanelAct::DraftFleet => self.draft_fleet(),
            PanelAct::StartFleet => self.start_fleet(),
            PanelAct::PlanDetails => {
                self.plan_details();
                Ok(())
            }
            PanelAct::ChangePlan => {
                self.app.flash = Some("Write what to change in the plan".to_string());
                Ok(())
            }
            PanelAct::WriteProposal => self.write_proposal(),
            PanelAct::WritePassed => self.write_passed(),
            PanelAct::RunInit(work) => {
                self.run_init_plan(work);
                Ok(())
            }
            PanelAct::InitRun(act) => self.init_run_act(act),
            PanelAct::PickInit => {
                self.pick_init_component();
                Ok(())
            }
            PanelAct::ApplyInit(folder) => self.apply_init_component(&folder),
            PanelAct::DropProposal => {
                self.drop_proposal();
                Ok(())
            }
            PanelAct::Thread(id, act) => self.thread_act(&id, act),
            PanelAct::AskUndo(path) => {
                self.ask_undo(path);
                Ok(())
            }
            PanelAct::UndoFile(path) => self.undo_file(&path),
            PanelAct::Close => Ok(()),
        }
    }

    /// Asks for the words a command needs, in a small list of its own over the view.
    pub(super) fn ask(&mut self, input: AskInput) {
        let under = self.app.overlay.take().map(Box::new);
        let details = Some(input.details).filter(|text| !text.is_empty());
        self.app.sheet = Some(Sheet {
            kind: SheetKind::Ask,
            title: input.title,
            subtitle: String::new(),
            rows: details.map(SheetRow::Text).into_iter().collect(),
            query: Some(String::new()),
            selected: 0,
            choice: None,
            ask: Some(SheetAsk {
                to: input.to,
                empty: input.empty,
                under,
            }),
        });
    }

    /// The menu's command needs more words: they are asked for here, not in the message.
    pub(super) fn ask_for(&mut self, line: &str) {
        let Some(spec) = MenuHelpers::spec(line) else {
            return;
        };
        let name = spec.args.first().map_or("text", |arg| arg.name);
        self.app.input.take();
        self.drop_line();
        self.app.popup = Popup::default();
        self.ask(AskInput {
            to: AskFor::Line(spec.name.to_string()),
            title: spec.summary.to_string(),
            empty: format!("Write the {name}"),
            details: spec.details.replace('`', ""),
        });
    }

    /// Enter in it: runs the command or sends the message. An error keeps what the user
    /// wrote.
    pub(super) fn run_ask(&mut self) -> Result<(), String> {
        let Some(sheet) = self.app.sheet.take() else {
            return Ok(());
        };
        let text = sheet.query.clone().unwrap_or_default();
        let to = sheet.ask.as_ref().map(|ask| ask.to.clone());
        let done = match to {
            _ if text.trim().is_empty() => Err("write it first, or Esc to go back".to_string()),
            Some(AskFor::Worker(id)) => self.message_worker(&id, text.trim()),
            Some(AskFor::InitRun(ask)) => {
                let done = self.init_run_words(ask, text.trim());
                if done.is_ok() {
                    // Back to the window of the run.
                    self.app.overlay = sheet.ask.clone().and_then(|ask| ask.under).map(|v| *v);
                }
                done
            }
            Some(AskFor::Line(line)) => {
                let line = format!("{line} {}", text.trim());
                self.remember(&format!("/{line}"));
                self.run_line(&line)
            }
            None => Ok(()),
        };
        if done.is_err() {
            self.app.sheet = Some(sheet);
        }
        done
    }

    /// Runs a command as if the user typed it, without the input and the history.
    pub(super) fn run_line(&mut self, line: &str) -> Result<(), String> {
        match CommandHelpers::parse(&format!("/{line}"), Surface::Tui) {
            Ok(CommandLine::Command(cmd)) => self.run_command(&cmd),
            Ok(CommandLine::Message(_)) => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    }

    /// Esc in a window: the one before it, else the view.
    pub(super) fn close_overlay(&mut self) {
        let back = self.app.overlay.take().and_then(|view| view.back);
        self.app.overlay = back.map(|view| *view);
    }

    /// Esc: a confirmation goes away; a request waits while the user does something else.
    pub(super) fn panel_close(&mut self) {
        if let Some(panel) = self.app.choice.take() {
            if panel
                .options
                .iter()
                .any(|o| matches!(o.act, PanelAct::ApplyInit(_)))
            {
                self.show_init_preview();
                return;
            }
            if panel.window {
                self.app.overlay = None;
                if panel
                    .options
                    .iter()
                    .any(|o| o.act == PanelAct::DropProposal)
                {
                    self.leave_proposal();
                }
            }
            return;
        }
        if let Some(request) = &mut self.app.request {
            request.attention = Attention::Later;
        }
    }

    /// Esc while a request waits: back to it.
    pub(super) fn panel_open(&mut self) {
        if let Some(request) = &mut self.app.request {
            request.focus();
        }
    }

    /// Picks the option that starts with `label` in the open panel (tests).
    #[cfg(test)]
    pub(super) fn choose(&mut self, label: &str) -> Result<(), String> {
        let panel = self.app.panel_mut().ok_or("no panel is open")?;
        let at = panel
            .options
            .iter()
            .position(|o| o.label.starts_with(label))
            .ok_or_else(|| format!("no `{label}` in {:?}", panel.options))?;
        panel.selected = at;
        self.dispatch(crate::tui::keys::Action::PanelPick);
        Ok(())
    }

    fn show_edit(&mut self) {
        let diff = self
            .app
            .request
            .as_ref()
            .and_then(|r| r.approval.clone())
            .and_then(|a| self.pending_edit(&a))
            .unwrap_or_default();
        let lines = diff.lines().map(str::to_string).collect();
        self.app.overlay = Some(Overlay {
            diff: true,
            ..Overlay::new("The whole edit", lines)
        });
    }

    /// The user's pick for the agent's question.
    fn answer(&mut self, choice: usize) -> Result<(), String> {
        if self.live_ask.is_none()
            && let Some(thread) = self.open.as_mut().and_then(|o| o.run.thread_mut())
        {
            thread.pending_answer = Some(QuestionAnswer { choice, note: None });
        }
        let decided = self.decide(Decision::AllowOnce);
        if decided.is_err()
            && let Some(thread) = self.open.as_mut().and_then(|o| o.run.thread_mut())
        {
            // The question waits again, without an answer.
            thread.pending_answer = None;
        }
        decided
    }

    /// "Tell Connor what to do instead": the message is queued, then the request is denied,
    /// so it is the next thing the agent reads (a CLI agent: after its turn). When the
    /// request cannot be denied, the message leaves the queue again: the user can resend it.
    pub(super) fn tell(&mut self, text: &str) -> Result<(), String> {
        if text.trim().is_empty() {
            return Ok(());
        }
        let queued = self.queue_message(text)?;
        let denied = self.decide(Decision::Deny);
        if denied.is_err() {
            self.unqueue(queued);
        }
        denied
    }
}
