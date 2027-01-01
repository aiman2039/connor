//! The agent's plan (`propose_plan`): the question under it, and what its answers do.

use connor_backend::agent::ProposalHelpers;

use super::Controller;
use crate::tui::panel::Panel;
use crate::tui::system::external::{EditRequest, EditTarget};
use crate::tui::transcript::{Entry, PlanEntry};

/// What the agent gets when the user approves its plan.
const START: &str =
    "I approve the plan. Carry it out, and mark its steps as done in the to-do list.";

impl Controller {
    /// A run ended with a new plan: asks whether to start it. A draft, a request or a next
    /// run goes first; then only a line says how to start it.
    pub(in crate::tui::controller) fn offer_plan(&mut self) {
        if !self.app.status.plan || self.app.status.running || self.app.request.is_some() {
            return;
        }
        if self.app.input.text().is_empty() && self.app.choice.is_none() {
            self.app.choice = Some(Panel::plan(false).unasked());
        } else {
            self.app
                .transcript
                .notice("the plan is ready: /plan approve starts it".to_string());
        }
    }

    /// A thread opens in plan mode: its plan is still to approve.
    pub(in crate::tui::controller) fn show_saved_plan(&mut self) {
        let thread = self.open.as_ref().and_then(|o| o.run.thread());
        let plan = thread
            .filter(|t| t.plan && t.pending.is_none())
            .and_then(|t| t.proposal.clone());
        if let Some(plan) = plan {
            self.app.transcript.push(Entry::Plan(PlanEntry {
                plan,
                details: false,
            }));
            self.app
                .transcript
                .notice("/plan approve starts this plan".to_string());
        }
    }

    /// "Show details": the last plan with its files, and the question again.
    pub(in crate::tui::controller) fn plan_details(&mut self) {
        let entries = self.app.transcript.entries.iter_mut().rev();
        let plan = entries.into_iter().find_map(|entry| match entry {
            Entry::Plan(plan) => Some(plan),
            _ => None,
        });
        if let Some(plan) = plan {
            plan.details = true;
        }
        self.app.choice = Some(Panel::plan(true));
    }

    /// "Edit plan" and `/plan edit`: the plan as text in the in-app editor.
    pub(in crate::tui::controller) fn edit_plan(&mut self) -> Result<(), String> {
        self.not_running("edit the plan")?;
        self.edit = Some(EditRequest {
            target: EditTarget::Plan,
            text: self.plan_text()?,
        });
        Ok(())
    }

    pub(in crate::tui::controller) fn plan_text(&self) -> Result<String, String> {
        let plan = self.open_view()?.proposal.as_ref();
        plan.map(ProposalHelpers::user_text)
            .ok_or_else(|| "this thread has no plan to edit".to_string())
    }

    pub(super) fn save_plan(&mut self, text: &str) -> Result<(), String> {
        let plan = ProposalHelpers::parse_user(text)?;
        self.change_thread("edit the plan", |t| t.proposal = Some(plan.clone()))?;
        self.app.transcript.push(Entry::Plan(PlanEntry {
            plan,
            details: false,
        }));
        self.app.flash = Some("Plan saved. The agent gets this version".to_string());
        Ok(())
    }

    /// The editor closed: asks again whether to start the plan.
    pub(in crate::tui::controller) fn ask_plan(&mut self) {
        if self.app.status.plan && !self.app.status.running && self.app.request.is_none() {
            self.app.choice = Some(Panel::plan(false));
        }
    }

    /// Plan mode goes off, the steps become the to-do list, and the agent starts.
    pub(in crate::tui::controller) fn approve_plan(&mut self) -> Result<(), String> {
        self.not_running("approve the plan")?;
        let open = self.open.as_mut().ok_or("no thread is open")?;
        let thread = open.run.thread_mut().ok_or("a run is in progress")?;
        if !thread.plan {
            return Err("plan mode is off: send a message to start".to_string());
        }
        ProposalHelpers::approve(thread)?;
        open.saved = self
            .store
            .save(thread, open.saved)
            .map_err(|err| err.to_string())?;
        self.app.todos.clone_from(&thread.todos);
        self.app.status.plan = false;
        self.app
            .transcript
            .notice("plan approved: plan mode is off".to_string());
        self.send(START.to_string())
    }
}
