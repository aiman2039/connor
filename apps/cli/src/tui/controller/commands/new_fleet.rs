//! "+ New fleet": the user writes a goal and its workers in the in-app editor, or only the
//! goal, for the model to draft the workers. Nothing starts before the user confirms.
//!
//! A worker starts through the lead's `spawn_thread` call, so the limits of a lead apply.
//! One that waits for another (`after`) starts when that one is done and has committed its
//! work. After a restart nothing starts until the user says so in the lead's menu.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};

use connor_backend::agent::{
    AgentRunner, FleetPlan, LeadCall, ThreadStore, ThreadSummary, WorktreeHelpers,
};
use connor_backend::check::CheckHelpers;
use connor_backend::llm::{JsonAskInput, ModelClient, StructuredHelpers};

use super::Controller;
use crate::tui::host::TuiThreads;
use crate::tui::keys::View;
use crate::tui::panel::{Panel, PanelAct, PanelOption};
use crate::tui::state::Focus;
use crate::tui::swarm::worker::{LeadTotal, SwarmRow, WorkerState};
use crate::tui::system::external::{EditRequest, EditTarget};
use crate::tui::tree::TreeRow;

const DRAFT_SYSTEM: &str = "You split a goal into tasks for coding agents that work at the same time. Each works in one component of the repository and cannot change files outside it. Use as few workers as the goal needs. Give a worker `after` only when it needs the result of that worker. Two workers on the same component, or on one inside the other, must be ordered with `after`. Each task says what to do and how to check it.";

#[derive(Default)]
pub struct FleetJobs {
    /// What the user wrote, until its fleet starts.
    text: String,
    draft: Option<Receiver<Result<FleetPlan, String>>>,
    /// Leads whose waiting workers this process starts.
    active: BTreeSet<String>,
    pass: Option<Receiver<Vec<FleetPass>>>,
    /// Why each worker did not start yet, by lead.
    waiting: HashMap<String, Vec<String>>,
}

/// What one look at a lead's fleet did.
struct FleetPass {
    lead: String,
    started: Result<bool, String>,
    waiting: Vec<String>,
}

impl FleetJobs {
    pub fn busy(&self) -> bool {
        self.draft.is_some() || self.pass.is_some()
    }

    pub fn text(&self) -> String {
        self.text.clone()
    }

    pub fn stop(&mut self, lead: &str) {
        self.active.remove(lead);
    }
}

impl FleetPass {
    /// Starts at most one worker of `lead`.
    async fn run(root: &Path, threads: &TuiThreads, lead: &str) -> Self {
        let mut waiting = Vec::new();
        let started = Self::start(root, threads, lead, &mut waiting).await;
        Self {
            lead: lead.to_string(),
            started,
            waiting,
        }
    }

    async fn start(
        root: &Path,
        threads: &TuiThreads,
        lead: &str,
        waiting: &mut Vec<String>,
    ) -> Result<bool, String> {
        let store = ThreadStore::new(root);
        let Some(mut plan) = FleetPlan::load(&store, lead) else {
            return Ok(false);
        };
        let (header, thread, _) = store.load(lead).map_err(|err| err.to_string())?;
        let mut rows = store.summaries().map_err(|err| err.to_string())?;
        threads.mark(&mut rows);
        *waiting = plan.waiting(Some(root), &rows, lead);
        let Some(next) = plan.next(root, &rows, lead) else {
            return Ok(false);
        };
        let thread_root = WorktreeHelpers::thread_root(root, header.worktree.as_ref())
            .map_err(|err| err.to_string())?;
        LeadCall {
            host: threads,
            thread_root: &thread_root,
            lead_id: lead,
            scope: &thread.scope,
            plan: thread.plan,
            name: "spawn_thread",
            call_id: &next.call_id,
            input: &next.input,
            earlier_starts: 0,
        }
        .run()
        .await?;
        plan.mark_started(next.number);
        plan.save(&store, lead)?;
        Ok(true)
    }
}

impl Controller {
    /// "+ New fleet": the editor, with what the user wrote before if it did not start.
    pub(in crate::tui::controller) fn new_fleet(&mut self) -> Result<(), String> {
        if self.fleet.draft.is_some() {
            return Err("the model still drafts the workers".to_string());
        }
        if self.fleet.text.is_empty() {
            self.fleet.text = FleetPlan::TEMPLATE.to_string();
        }
        self.edit = Some(EditRequest {
            target: EditTarget::Fleet,
            text: self.fleet.text(),
        });
        Ok(())
    }

    /// Reads and checks the text. A fleet without workers is only a goal.
    fn checked_fleet(&self, text: &str) -> Result<FleetPlan, String> {
        let mut plan = FleetPlan::parse(text)?;
        if plan.goal.is_empty() || !plan.workers.is_empty() {
            plan.check(&self.root, &self.defaults.scope)?;
        }
        Ok(plan)
    }

    pub(super) fn save_fleet(&mut self, text: &str) -> Result<(), String> {
        self.checked_fleet(text)?;
        self.fleet.text = text.to_string();
        Ok(())
    }

    /// The editor closed: asks whether to start what it saved.
    pub(in crate::tui::controller) fn ask_fleet(&mut self) {
        if self.fleet.text == FleetPlan::TEMPLATE {
            return;
        }
        let plan = match self.checked_fleet(&self.fleet.text) {
            Ok(plan) => plan,
            Err(reason) => {
                self.app.flash = Some(reason);
                return;
            }
        };
        let edit = PanelOption::new("Edit it", PanelAct::EditFleet);
        let later =
            PanelOption::new("Not now", PanelAct::Close).detail("+ New fleet keeps the text");
        self.app.choice = Some(if plan.workers.is_empty() {
            Panel::menu(
                "Draft the workers?",
                vec![
                    plan.goal,
                    "The model proposes the workers. You check them before they start.".to_string(),
                ],
                vec![
                    PanelOption::new("Draft them", PanelAct::DraftFleet),
                    edit,
                    later,
                ],
            )
        } else {
            let mut body = vec![plan.goal.clone()];
            body.extend(plan.workers.iter().enumerate().map(|(at, worker)| {
                let task = worker.task.lines().next().unwrap_or_default();
                let after = worker
                    .after
                    .map_or_default(|after| format!(", after {after}"));
                let mode = if worker.plan_only { ", plan only" } else { "" };
                format!("{}. {}{after}{mode}: {task}", at + 1, worker.component)
            }));
            let start = match plan.workers.len() {
                1 => "Start 1 worker".to_string(),
                n => format!("Start {n} workers"),
            };
            Panel::menu(
                "Start this fleet?",
                body,
                vec![PanelOption::new(start, PanelAct::StartFleet), edit, later],
            )
        });
    }

    /// Asks the default model for the workers; they open in the editor.
    pub(in crate::tui::controller) fn draft_fleet(&mut self) -> Result<(), String> {
        self.not_quitting()?;
        let goal = self.checked_fleet(&self.fleet.text)?.goal;
        let ((provider, model, effort), _) = self.new_thread_model()?;
        let client = self.client_on(&provider, effort.as_deref())?;
        let (root, scope) = (self.root.clone(), self.defaults.scope.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        self.bridge.handle().spawn(async move {
            let _ = tx.send(Self::ask_workers(root, scope, goal, client, model).await);
        });
        self.fleet.draft = Some(rx);
        self.app.flash = Some("The model drafts the workers. Nothing starts yet".to_string());
        Ok(())
    }

    async fn ask_workers(
        root: PathBuf,
        scope: String,
        goal: String,
        client: Arc<ModelClient>,
        model: String,
    ) -> Result<FleetPlan, String> {
        let list = tokio::task::spawn_blocking(move || CheckHelpers::component_list(&root))
            .await
            .map_err(|err| err.to_string())?
            .map_err(|err| err.to_string())?;
        let components: Vec<String> = list
            .iter()
            .filter(|c| scope == "." || Path::new(&c.folder).starts_with(&scope))
            .map(|c| {
                format!(
                    "- {}: {}",
                    c.folder,
                    c.one_liner.as_deref().unwrap_or_default()
                )
            })
            .collect();
        let draft = StructuredHelpers::ask_json(&JsonAskInput {
            client: &client,
            model: &model,
            system: DRAFT_SYSTEM,
            user: &format!("Goal:\n{goal}\n\nComponents:\n{}", components.join("\n")),
            schema: &FleetPlan::draft_schema(),
            max_tokens: 0,
        })
        .await
        .map_err(|err| format!("the model did not draft the workers: {err}"))?;
        FleetPlan::from_draft(goal, &draft)
    }

    /// Makes the lead; its workers start when it is ready.
    pub(in crate::tui::controller) fn start_fleet(&mut self) -> Result<(), String> {
        self.not_quitting()?;
        if self.open.is_none() && self.app.status.plan {
            return Err("plan mode is on: turn it off to start a fleet".to_string());
        }
        let plan = self.checked_fleet(&self.fleet.text)?;
        self.new_thread(Some(&plan.goal))?;
        match &mut self.starting {
            Some(starting) => {
                starting.fleet = Some(plan);
                Ok(())
            }
            None => self.begin_fleet(&plan),
        }
    }

    /// The open thread is the new lead of `plan`.
    pub(in crate::tui::controller) fn begin_fleet(
        &mut self,
        plan: &FleetPlan,
    ) -> Result<(), String> {
        let lead = self
            .open
            .as_ref()
            .map(|open| open.header.id.clone())
            .ok_or("the lead did not open")?;
        plan.save(&self.store, &lead)?;
        self.fleet.text.clear();
        self.show_view(View::Threads);
        self.resume_fleet(&lead);
        self.app.select_thread(&lead);
        Ok(())
    }

    /// Starts the workers of `lead` as they become ready, until Connor ends.
    pub(in crate::tui::controller) fn resume_fleet(&mut self, lead: &str) {
        self.fleet.active.insert(lead.to_string());
        self.advance_fleets();
        self.refresh_threads();
    }

    pub(in crate::tui::controller) fn fleet_paused(&self, lead: &str) -> bool {
        !self.fleet.active.contains(lead)
            && FleetPlan::load(&self.store, lead).is_some_and(|plan| {
                let rows = self.store.summaries().unwrap_or_default();
                !plan.waiting(None, &rows, lead).is_empty()
            })
    }

    /// Workers of `lead` wait for one whose thread is deleted.
    pub(in crate::tui::controller) fn fleet_stuck(&self, lead: &str) -> bool {
        FleetPlan::load(&self.store, lead).is_some_and(|plan| {
            let rows = self.store.summaries().unwrap_or_default();
            !plan.stuck(&rows, lead).is_empty()
        })
    }

    /// The user's choice for the workers that wait for a deleted one: they start without
    /// it, or never.
    pub(in crate::tui::controller) fn end_fleet_wait(
        &mut self,
        lead: &str,
        start: bool,
    ) -> Result<(), String> {
        if start {
            self.not_quitting()?;
        }
        // The look that goes on writes the plan too.
        if self.fleet.pass.is_some() {
            return Err("Connor looks for workers to start: try again in a moment".to_string());
        }
        let mut plan = FleetPlan::load(&self.store, lead).ok_or("this lead has no fleet")?;
        let rows = self.store.summaries().map_err(|err| err.to_string())?;
        let stuck = plan.stuck(&rows, lead);
        if start {
            plan.start_without(&stuck);
        } else {
            plan.cancel_waiting(&stuck);
        }
        plan.save(&self.store, lead)?;
        self.fleet.waiting.remove(lead);
        if start {
            self.resume_fleet(lead);
        } else {
            self.refresh_threads();
            self.app.flash = Some("The workers that waited for it do not start".to_string());
        }
        Ok(())
    }

    /// Looks for workers that can start now, off this thread.
    pub(in crate::tui::controller) fn advance_fleets(&mut self) {
        if self.fleet.pass.is_some() || self.fleet.active.is_empty() || self.quit.asked() {
            return;
        }
        let leads: Vec<String> = self.fleet.active.iter().cloned().collect();
        let (root, threads) = (self.root.clone(), Arc::clone(&self.threads));
        let (tx, rx) = std::sync::mpsc::channel();
        self.bridge.handle().spawn(async move {
            let mut done = Vec::new();
            for lead in leads {
                done.push(FleetPass::run(&root, &threads, &lead).await);
            }
            let _ = tx.send(done);
        });
        self.fleet.pass = Some(rx);
    }

    /// Each tick: a finished draft and the workers that started.
    pub(in crate::tui::controller) fn poll_fleet(&mut self) {
        self.poll_draft();
        let Some(rx) = &self.fleet.pass else {
            return;
        };
        let done = match rx.try_recv() {
            Ok(done) => done,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Vec::new(),
        };
        self.fleet.pass = None;
        let mut again = false;
        for pass in done {
            let FleetPass {
                lead,
                started,
                waiting,
            } = pass;
            let active = self.fleet.active.contains(&lead);
            match started {
                Ok(true) if active => again = true,
                // The user stopped the fleet while this worker started.
                Ok(true) => {
                    self.threads.stop_children(&lead);
                }
                Ok(false) if waiting.is_empty() => self.fleet.stop(&lead),
                Ok(false) => {}
                Err(reason) => {
                    self.fleet.stop(&lead);
                    let text =
                        format!("A worker did not start: {reason}. / on the lead tries again");
                    self.app.transcript.notice(text.clone());
                    self.app.flash = Some(text);
                }
            }
            self.fleet.waiting.insert(lead, waiting);
        }
        if again {
            self.advance_fleets();
        }
        self.refresh_threads();
    }

    fn poll_draft(&mut self) {
        let Some(rx) = &self.fleet.draft else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("the draft stopped".to_string()),
        };
        self.fleet.draft = None;
        match result {
            Ok(plan) => {
                self.fleet.text = plan.render();
                // It takes no keys from what the user does now.
                if self.app.shown() == View::Threads && matches!(self.app.focus(), Focus::View) {
                    if let Err(reason) = self.new_fleet() {
                        self.app.flash = Some(reason);
                    }
                } else {
                    let text = "The workers are drafted: + New fleet in /fleet shows them";
                    self.app.transcript.notice(text.to_string());
                    self.app.flash = Some(text.to_string());
                }
            }
            Err(reason) => {
                self.app.transcript.notice(reason.clone());
                self.app.flash = Some(reason);
            }
        }
    }

    /// Puts the workers that did not start in the total of their lead.
    pub(in crate::tui::controller) fn add_waiting(
        &self,
        rows: &mut [TreeRow],
        threads: &[ThreadSummary],
    ) {
        for lead in threads.iter().filter(|t| t.header.orchestrate) {
            let id = &lead.header.id;
            let Some(plan) = FleetPlan::load(&self.store, id) else {
                continue;
            };
            let mut waiting = plan.waiting(None, threads, id);
            if waiting.is_empty() {
                continue;
            }
            // The last look also knows about uncommitted changes.
            if let Some(known) = self
                .fleet
                .waiting
                .get(id)
                .filter(|k| k.len() == waiting.len())
            {
                waiting.clone_from(known);
            }
            let Some(row) = rows.iter_mut().find(|row| row.id == *id) else {
                continue;
            };
            let swarm = row.swarm.get_or_insert_with(|| {
                SwarmRow::Lead(LeadTotal {
                    states: Vec::new(),
                    budget: AgentRunner::lead_budget(&self.root, threads, id),
                    waiting: Vec::new(),
                })
            });
            if let SwarmRow::Lead(total) = swarm {
                total
                    .states
                    .extend(waiting.iter().map(|_| WorkerState::Waiting));
                total.waiting = waiting;
            }
        }
    }
}
