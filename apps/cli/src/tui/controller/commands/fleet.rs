//! `/threads` and `/fleet` (#661): the Threads view, and what can be done with a thread of
//! the list: open it, answer its request, see its changes, rename, archive or delete it.
//!
//! Lead threads (#657): a blocked child that runs in this process is answered there, in
//! the background, also while the lead's run (its `wait_threads`) goes on. A lead's menu
//! stops its children that run here, or the lead too (#779), after a question; it also
//! resumes a lead's interrupted wait.

use connor_backend::agent::{
    AgentRunner, Approval, Decision, QueueOutcome, ThreadHost as _, WorktreeHelpers,
};

use super::Controller;
use crate::tui::bridge::Job;
use crate::tui::controller::run_state::CancelCause;
use crate::tui::keys::View;
use crate::tui::panel::{AskInput, Panel, PanelAct, PanelOption, ThreadAct};
use crate::tui::state::Overlay;
use crate::tui::swarm::worker::SwarmRow;
use crate::tui::tree::TreeRow;

impl Controller {
    pub(super) fn fleet_command(&mut self) {
        self.app.overlay = None;
        self.show_view(View::Threads);
        // The open lead's workers first: the one that needs the user is the top one.
        let open = self.open.as_ref().map(|o| &o.header);
        let lead = open.map(|h| {
            h.origin
                .parent()
                .filter(|_| h.origin.is_spawned())
                .unwrap_or(&h.id)
        });
        let rows = &self.app.threads;
        let first = lead
            .and_then(|lead| rows.iter().position(|r| r.id == lead))
            .and_then(|at| rows.get(at + 1))
            .filter(|row| matches!(row.swarm, Some(SwarmRow::Worker(_))));
        if let Some(id) = first.map(|row| row.id.clone()) {
            self.app.select_thread(&id);
        }
    }

    /// `/fleet send <thread or component> <message>`: a message to a thread that is not open
    /// here.
    pub(super) fn fleet_send(&mut self, rest: &str) -> Result<(), String> {
        self.not_quitting()?;
        let (to, text) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        let text = text.trim();
        if text.is_empty() {
            return Err("write the message after the thread".to_string());
        }
        let is = |row: &&TreeRow| {
            let worker = row.swarm.as_ref().and_then(SwarmRow::worker);
            row.id == to || worker.is_some_and(|w| w.component == to)
        };
        let found: Vec<&TreeRow> = self.app.threads.iter().filter(is).collect();
        let row = match found[..] {
            [row] => row.clone(),
            [] => return Err(format!("no thread `{to}`; `/fleet` lists them")),
            _ => {
                return Err(format!(
                    "{} threads work in `{to}`: press / on one in `/fleet`",
                    found.len()
                ));
            }
        };
        if self.is_open(&row.id) {
            return Err("this thread is open here: write the message in the chat".to_string());
        }
        let Some(SwarmRow::Worker(worker)) = &row.swarm else {
            return Err("open this thread to write to it".to_string());
        };
        let reads = match self.threads.message(&row.id, text)? {
            QueueOutcome::Started => "it starts a run",
            QueueOutcome::Queued { .. } => worker.reads(),
        };
        // Written from the list: back to it.
        if self
            .held
            .as_ref()
            .is_some_and(|(view, _)| *view == View::Threads)
        {
            self.app.view = View::Threads;
        }
        self.refresh_threads();
        self.app.flash = Some(format!("Sent to {}: {reads}", worker.component));
        Ok(())
    }

    /// Asks for a message to the worker `id`.
    fn ask_message(&mut self, id: &str) -> Result<(), String> {
        if self.is_open(id) {
            return self.go_to_thread(id);
        }
        let component = |row: &TreeRow| {
            let worker = row.swarm.as_ref().and_then(SwarmRow::worker);
            worker.map(|w| w.component.clone())
        };
        let rows = &self.app.threads;
        let name = rows.iter().find(|r| r.id == id).and_then(component);
        // The component reads better than an id, when only this thread has it.
        let to = name
            .filter(|name| !name.contains(char::is_whitespace))
            .filter(|name| {
                let same = rows.iter().filter(|r| component(r).as_ref() == Some(name));
                same.count() == 1
            })
            .unwrap_or_else(|| id.to_string());
        let who = rows.iter().find(|r| r.id == id).and_then(component);
        self.ask(AskInput {
            line: format!("fleet send {to}"),
            title: format!(
                "Message to {}",
                who.unwrap_or_else(|| "this thread".to_string())
            ),
            empty: "Write the message".to_string(),
            details: "It reads it after its step.".to_string(),
        });
        Ok(())
    }

    /// The changes of a thread that runs in the background, over the list.
    fn show_worker_changes(&mut self, id: &str) -> Result<(), String> {
        let header = self.store.header(id).map_err(|err| err.to_string())?;
        let worktree = header.worktree.ok_or("this thread has no worktree")?;
        let diff = WorktreeHelpers::diff(&self.root, &worktree).map_err(|err| err.to_string())?;
        let mut lines: Vec<String> = diff.diff.lines().map(str::to_string).collect();
        if lines.is_empty() {
            lines.push("No changes yet.".to_string());
        }
        if diff.truncated {
            lines.push("The rest is not shown: the changes are too large.".to_string());
        }
        self.app.overlay = Some(Overlay {
            diff: true,
            ..Overlay::new("Its changes now", lines)
        });
        Ok(())
    }

    /// Asks before it stops one worker.
    fn ask_stop_one(&mut self, id: &str) {
        self.app.choice = Some(Panel::confirm(
            "Stop this thread?".to_string(),
            vec!["It stops after its current step. What it did stays.".to_string()],
            vec![
                PanelOption::new("Keep it working", PanelAct::Close),
                PanelOption::new("Stop it", PanelAct::Thread(id.to_string(), ThreadAct::Stop)),
            ],
        ));
    }

    fn fleet_stop(&mut self, id: &str) -> Result<(), String> {
        if !self.threads.cancel(id) {
            return Err("this thread does not work here any more".to_string());
        }
        self.app.flash = Some("Stopping it after its current step".to_string());
        Ok(())
    }

    /// `/` in the thread list: what can be done with the selected thread.
    pub(in crate::tui::controller) fn thread_menu(&mut self) {
        let Some(id) = self.app.selected_thread() else {
            return;
        };
        let Some(row) = self.app.threads.iter().find(|r| r.id == id).cloned() else {
            return;
        };
        let header = self.store.header(&id).ok();
        let option = |label: &str, act| PanelOption::new(label, PanelAct::Thread(id.clone(), act));
        // Its run in the background holds it.
        let runs = self.threads.is_running(&id);
        let mut options = Vec::new();
        if !runs {
            options.push(option("Open it", ThreadAct::Open));
        }
        // First, so Enter by accident answers no request.
        let swarm = self.app.swarm_row(&row);
        if let Some(worker) = swarm.as_ref().and_then(SwarmRow::worker) {
            options.push(option("Send it a message", ThreadAct::Message).detail(worker.reads()));
        }
        match self.waiting_request(&id) {
            None | Some(Approval::Question { .. }) => {}
            Some(Approval::TurnGate { .. }) => {
                options.push(option("Send it back to fix it", ThreadAct::Deny));
                options.push(option("Finish anyway", ThreadAct::Allow));
            }
            Some(_) => {
                options.push(option("Allow it once", ThreadAct::Allow));
                options.push(option("Don't allow it", ThreadAct::Deny));
            }
        }
        if runs {
            options.push(option("Stop it", ThreadAct::AskStop));
        }
        if self.parked(&id) {
            options.push(option(
                "Go on waiting for its threads",
                ThreadAct::ResumeWait,
            ));
        }
        let children = self.working_children(&id);
        if children > 0 {
            options.push(option(
                "Stop the threads it started",
                ThreadAct::AskStopChildren,
            ));
            if self.lead_runs(&id) {
                options.push(option(
                    "Stop it and the threads it started",
                    ThreadAct::AskStopTree,
                ));
            }
        }
        if header.as_ref().is_some_and(|h| h.worktree.is_some()) {
            options.push(option("See its changes", ThreadAct::Changes));
        }
        if !runs {
            options.push(option("Rename it", ThreadAct::Rename));
        }
        options.push(if header.is_some_and(|h| h.archived) {
            option("Show it in the list again", ThreadAct::Unarchive)
        } else {
            option("Hide it from the list", ThreadAct::Archive)
        });
        if !runs {
            options.push(option("Delete it", ThreadAct::Delete));
        }
        let mut body: Vec<String> = Some(row.reason)
            .filter(|r| !r.is_empty())
            .into_iter()
            .collect();
        for line in swarm.map_or_default(|swarm| swarm.details()) {
            if !body.contains(&line) {
                body.push(line);
            }
        }
        self.app.choice = Some(Panel::menu(row.label, body, options));
    }

    /// What the thread waits for the user to decide.
    fn waiting_request(&self, id: &str) -> Option<Approval> {
        if self.is_open(id) {
            return self.app.request.as_ref().and_then(|r| r.approval.clone());
        }
        self.threads.approval(id).or_else(|| {
            let (_, thread, _) = self.store.load(id).ok()?;
            Some(thread.pending?.approval().clone())
        })
    }

    /// A lead that stopped inside `wait_threads`.
    fn parked(&self, id: &str) -> bool {
        !self.lead_runs(id)
            && self
                .store
                .load(id)
                .is_ok_and(|(_, thread, _)| AgentRunner::parked_wait_of(&thread).is_some())
    }

    fn is_open(&self, id: &str) -> bool {
        self.open.as_ref().is_some_and(|o| o.header.id == id)
    }

    fn lead_runs(&self, id: &str) -> bool {
        self.app.status.running && self.is_open(id)
    }

    /// Does what the thread's menu says.
    pub(in crate::tui::controller) fn thread_act(
        &mut self,
        id: &str,
        act: ThreadAct,
    ) -> Result<(), String> {
        match act {
            ThreadAct::Open => self.go_to_thread(id),
            ThreadAct::Allow => self.fleet_decide(id, Decision::AllowOnce),
            ThreadAct::Deny => self.fleet_decide(id, Decision::Deny),
            ThreadAct::ResumeWait => self.fleet_resume_wait(id),
            ThreadAct::AskStopChildren => self.ask_stop(id, false),
            ThreadAct::AskStopTree => self.ask_stop(id, true),
            ThreadAct::StopChildren => {
                self.fleet_stop_children(id);
                Ok(())
            }
            ThreadAct::StopTree => {
                self.fleet_stop_tree(id);
                Ok(())
            }
            ThreadAct::AskStop => {
                self.ask_stop_one(id);
                Ok(())
            }
            ThreadAct::Stop => self.fleet_stop(id),
            ThreadAct::Message => self.ask_message(id),
            ThreadAct::Changes if self.threads.is_running(id) => self.show_worker_changes(id),
            ThreadAct::Changes => {
                self.go_to_thread(id)?;
                self.show_view(View::Changes);
                Ok(())
            }
            ThreadAct::Rename => {
                self.go_to_thread(id)?;
                self.ask_for("rename");
                Ok(())
            }
            ThreadAct::Archive => self.set_archived(id, true),
            ThreadAct::Unarchive => self.set_archived(id, false),
            // The question says what is lost, so nothing more is asked for.
            ThreadAct::Delete => self.ask_delete(id, true),
        }
    }

    fn fleet_decide(&mut self, id: &str, decision: Decision) -> Result<(), String> {
        let done = if decision == Decision::Deny {
            "Denied"
        } else {
            "Allowed"
        };
        let open = self.is_open(id);
        if open && self.live_ask.is_some() {
            self.decide(decision)?;
            self.app.flash = Some(done.to_string());
            return Ok(());
        }
        let live_ask = self.threads.approval(id).is_some();
        let spawned = self.store.header(id).is_ok_and(|h| h.origin.is_spawned());
        if !open && (spawned || live_ask) {
            self.not_quitting()?;
            // A lead's child goes on here in the background; the lead's run is not touched.
            self.threads.decide(id, decision)?;
            self.refresh_threads();
            self.app.flash = Some(format!("{done}. The thread goes on in the background"));
            return Ok(());
        }
        self.go_to_thread(id)?;
        if self.app.request.is_none() {
            return Err("this thread does not wait for a decision".to_string());
        }
        self.decide(decision)
    }

    /// Asks before it stops what the lead started, and the lead too when `tree`.
    fn ask_stop(&mut self, lead: &str, tree: bool) -> Result<(), String> {
        let working = self.working_children(lead);
        if working == 0 && !(tree && self.lead_runs(lead)) {
            return Err("nothing works here for this thread any more".to_string());
        }
        let threads = if working == 1 {
            "1 thread".to_string()
        } else {
            format!("{working} threads")
        };
        let (title, body, act) = if tree {
            (
                format!("Stop this lead and {threads} it started?"),
                "They stop after their current step. What they did stays.",
                ThreadAct::StopTree,
            )
        } else {
            (
                format!("Stop {threads} this lead started?"),
                "They stop after their current step and the lead goes on.",
                ThreadAct::StopChildren,
            )
        };
        self.app.choice = Some(Panel::confirm(
            title,
            vec![body.to_string()],
            vec![
                PanelOption::new("Keep them working", PanelAct::Close),
                PanelOption::new("Stop them", PanelAct::Thread(lead.to_string(), act)),
            ],
        ));
        Ok(())
    }

    /// Stops the children of `lead` that run here. Blocked children keep their requests;
    /// the lead runs on.
    fn fleet_stop_children(&mut self, lead: &str) {
        let stopped = self.threads.stop_children(lead);
        self.app.flash = Some(format!(
            "Stopping {stopped} thread(s) after their current step"
        ));
    }

    /// The children of `lead` that run in this terminal.
    fn working_children(&self, lead: &str) -> usize {
        self.store
            .summaries()
            .unwrap_or_default()
            .iter()
            .filter(|r| {
                (r.header.origin.is_spawned() || r.header.origin.is_delegated())
                    && r.header.origin.parent() == Some(lead)
                    && self.threads.is_running(&r.header.id)
                    && self.threads.approval(&r.header.id).is_none()
            })
            .count()
    }

    /// Stops the lead's run (as Esc does) and then its children that run here (#779).
    fn fleet_stop_tree(&mut self, lead: &str) {
        // The lead first, so it starts no child meanwhile.
        if self.lead_runs(lead) {
            self.cancel_run(CancelCause::User);
        }
        let stopped = self.threads.stop_children(lead);
        self.app.flash = Some(format!(
            "Stopping the lead and {stopped} thread(s) after their current step"
        ));
    }

    /// A lead whose `wait_threads` was interrupted: opens it and waits again on the same
    /// threads until the saved deadline; then the model goes on.
    fn fleet_resume_wait(&mut self, id: &str) -> Result<(), String> {
        self.go_to_thread(id)?;
        let parked = self
            .open
            .as_ref()
            .and_then(|o| o.run.thread())
            .is_some_and(|t| AgentRunner::parked_wait_of(t).is_some());
        if !parked {
            return Err("this thread has no interrupted wait to resume".to_string());
        }
        self.start(Job::ResumeWait)
    }
}

#[cfg(test)]
#[path = "fleet_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "lead_tests.rs"]
mod lead_tests;
