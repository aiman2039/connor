//! A fleet the user wrote: one goal and its workers, as Markdown.
//!
//! ```markdown
//! # Goal
//! Rate-limit the API
//!
//! ## Worker 1
//! component: apps/api
//! task: Add the limiter.
//!
//! ## Worker 2
//! component: apps/web
//! after: 1
//! mode: plan only
//! task: Show the limit.
//! ```
//!
//! The text after `task:` belongs to the task until the next worker. Worker `N` is started
//! as the lead's `spawn_thread` call `fleet-N`, so the thread list tells which workers
//! started, and a restart never starts one twice.

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::store::{ThreadOrigin, ThreadRunStatus, ThreadStore, ThreadSummary};
use crate::agent::run_phase::RunOutcome;
use crate::agent::tools::{ToolContext, ToolHelpers};
use crate::agent::worktree::WorktreeHelpers;
use crate::scope::AtomicFile;

/// Workers of one fleet: the lead's limit of starts per turn.
const MAX_WORKERS: usize = 10;
/// Threads of a lead that work or wait for the user at once.
const MAX_WORKING: usize = 5;
const FILE: &str = "fleet.json";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetWorker {
    pub component: String,
    pub task: String,
    /// The 1-based worker it waits for; it starts from that worker's last commit.
    #[serde(default)]
    pub after: Option<usize>,
    #[serde(default)]
    pub plan_only: bool,
    /// It started once: it never starts again, also when its thread is deleted.
    #[serde(default)]
    pub started: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetPlan {
    pub goal: String,
    pub workers: Vec<FleetWorker>,
}

/// A worker to start now: a `spawn_thread` call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FleetStart {
    /// The 1-based worker.
    pub number: usize,
    pub call_id: String,
    pub input: Value,
}

impl FleetPlan {
    pub const TEMPLATE: &'static str = "# Goal\n\n\n## Worker 1\ncomponent: \ntask: \n\n## Worker 2\ncomponent: \nafter: 1\ntask: \n";

    pub fn render(&self) -> String {
        let mut text = format!("# Goal\n{}\n", self.goal);
        for (at, worker) in self.workers.iter().enumerate() {
            text.push_str(&format!(
                "\n## Worker {}\ncomponent: {}\n",
                at + 1,
                worker.component
            ));
            if let Some(after) = worker.after {
                text.push_str(&format!("after: {after}\n"));
            }
            if worker.plan_only {
                text.push_str("mode: plan only\n");
            }
            text.push_str(&format!("task: {}\n", worker.task));
        }
        text
    }

    /// Reads the user's text. Workers without a component and a task are left out, so the
    /// empty template is a plan with a goal only.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut goal = String::new();
        let mut workers: Vec<(String, FleetWorker, Option<String>)> = Vec::new();
        let mut in_task = false;
        for (at, line) in text.lines().enumerate() {
            let place = at + 1;
            if let Some(name) = line.strip_prefix("## Worker") {
                let name = name.trim().to_string();
                if name.is_empty() || workers.iter().any(|(other, ..)| *other == name) {
                    return Err(format!("line {place}: give each worker its own number"));
                }
                workers.push((name, FleetWorker::default(), None));
                in_task = false;
                continue;
            }
            let Some((_, worker, after)) = workers.last_mut() else {
                if line.trim() != "# Goal" {
                    goal.push_str(line);
                    goal.push('\n');
                }
                continue;
            };
            if in_task {
                worker.task.push('\n');
                worker.task.push_str(line);
                continue;
            }
            if line.trim().is_empty() {
                continue;
            }
            let (key, value) = line
                .split_once(':')
                .map(|(key, value)| (key.trim(), value.trim()))
                .ok_or_else(|| {
                    format!("line {place}: write `component:`, `after:`, `mode:` or `task:`")
                })?;
            match key {
                "component" => worker.component = value.to_string(),
                "after" => {
                    *after = Some(value.to_string()).filter(|v| !v.is_empty() && v != "none");
                }
                "mode" if value == "plan only" => worker.plan_only = true,
                "mode" if value.is_empty() || value == "edit" => {}
                "mode" => {
                    return Err(format!("line {place}: `mode` is `edit` or `plan only`"));
                }
                "task" => {
                    worker.task = value.to_string();
                    in_task = true;
                }
                _ => return Err(format!("line {place}: unknown key `{key}`")),
            }
        }
        for (_, worker, _) in &mut workers {
            worker.task = worker.task.trim().to_string();
        }
        workers.retain(|(_, w, _)| !w.component.is_empty() || !w.task.is_empty());
        let names: HashMap<String, usize> = workers
            .iter()
            .enumerate()
            .map(|(at, (name, ..))| (name.clone(), at + 1))
            .collect();
        let workers = workers
            .into_iter()
            .map(|(name, mut worker, after)| {
                worker.after = after
                    .map(|after| {
                        names.get(&after).copied().ok_or_else(|| {
                            format!("worker {name}: `after` names one worker; there is no worker `{after}`")
                        })
                    })
                    .transpose()?;
                Ok(worker)
            })
            .collect::<Result<_, String>>()?;
        Ok(Self {
            goal: goal.trim().to_string(),
            workers,
        })
    }

    /// Every mistake that would stop a worker from starting. Component names come back
    /// as the repo writes them.
    pub fn check(&mut self, root: &Path, scope: &str) -> Result<(), String> {
        if self.goal.is_empty() {
            return Err("write the goal under `# Goal`".to_string());
        }
        if self.workers.is_empty() {
            return Err("the fleet has no workers".to_string());
        }
        if self.workers.len() > MAX_WORKERS {
            return Err(format!("a fleet has at most {MAX_WORKERS} workers"));
        }
        let root = &root.canonicalize().map_err(|err| err.to_string())?;
        for (at, worker) in self.workers.iter_mut().enumerate() {
            let number = at + 1;
            if worker.component.is_empty() || worker.task.is_empty() {
                return Err(format!("worker {number} needs a component and a task"));
            }
            let context = ToolContext {
                workspace_root: root,
                scope,
                thread_id: "",
                jobs: None,
            };
            worker.component = ToolHelpers::spawn_target(&context, &worker.component)
                .map_err(|err| format!("worker {number}: {err}"))?;
        }
        for number in 1..=self.workers.len() {
            if self.before(number).contains(&number) {
                return Err(format!("worker {number} waits for itself"));
            }
        }
        for (a, one) in self.workers.iter().enumerate() {
            for (b, two) in self.workers.iter().enumerate().skip(a + 1) {
                let (a, b) = (a + 1, b + 1);
                let ordered = self.before(a).contains(&b) || self.before(b).contains(&a);
                if !one.plan_only
                    && !two.plan_only
                    && !ordered
                    && Self::overlap(&one.component, &two.component)
                {
                    return Err(format!(
                        "workers {a} and {b} change the same component: add `after: {a}` to worker {b}"
                    ));
                }
            }
        }
        Ok(())
    }

    /// The workers `number` waits for, also through others.
    fn before(&self, number: usize) -> Vec<usize> {
        let mut found = Vec::new();
        let mut at = number;
        while let Some(after) = self.workers.get(at - 1).and_then(|w| w.after) {
            if found.contains(&after) {
                break;
            }
            found.push(after);
            at = after;
        }
        found
    }

    fn overlap(a: &str, b: &str) -> bool {
        a == "." || b == "." || Path::new(a).starts_with(b) || Path::new(b).starts_with(a)
    }

    pub fn load(store: &ThreadStore, lead: &str) -> Option<Self> {
        let bytes = std::fs::read(store.side_file(lead, FILE)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    pub fn save(&self, store: &ThreadStore, lead: &str) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(self).map_err(|err| err.to_string())?;
        AtomicFile::write(&store.side_file(lead, FILE), &bytes)
            .map_err(|err| format!("cannot save the fleet: {err}"))
    }

    pub fn mark_started(&mut self, number: usize) {
        if let Some(worker) = self.workers.get_mut(number - 1) {
            worker.started = true;
        }
    }

    fn call(number: usize) -> String {
        format!("fleet-{number}")
    }

    fn thread<'t>(
        rows: &'t [ThreadSummary],
        lead: &str,
        number: usize,
    ) -> Option<&'t ThreadSummary> {
        let id = Self::call(number);
        rows.iter().find(|row| {
            matches!(&row.header.origin, ThreadOrigin::Spawned { parent, call } if parent == lead && *call == id)
        })
    }

    /// Why worker `number` cannot start yet; `None` = it can.
    fn held(
        &self,
        root: Option<&Path>,
        rows: &[ThreadSummary],
        lead: &str,
        worker: &FleetWorker,
    ) -> Option<String> {
        let after = worker.after?;
        let name = format!(
            "worker {after} ({})",
            self.workers.get(after - 1).map_or("", |w| &w.component)
        );
        let Some(row) = Self::thread(rows, lead, after) else {
            return Some(if self.is_lost(rows, lead, after) {
                format!(
                    "{name} was deleted; the lead's / menu starts this one without it, or cancels it"
                )
            } else {
                format!("waits for {name}")
            });
        };
        match (row.status, row.ended) {
            (ThreadRunStatus::Working | ThreadRunStatus::Blocked, _) | (_, None) => {
                return Some(format!("waits for {name}"));
            }
            (_, Some(RunOutcome::Done)) => {}
            _ => return Some(format!("{name} did not finish; continue that worker")),
        }
        let dirty = root
            .zip(row.header.worktree.as_ref())
            .is_some_and(|(root, tree)| WorktreeHelpers::is_dirty(root, tree).unwrap_or(true));
        dirty.then(|| format!("{name} has uncommitted changes; ask it to commit them"))
    }

    /// Each worker that did not start, with the reason. `root`: also looks for uncommitted
    /// changes, which runs git.
    pub fn waiting(&self, root: Option<&Path>, rows: &[ThreadSummary], lead: &str) -> Vec<String> {
        self.pending(rows, lead)
            .map(|(_, worker)| {
                let why = self
                    .held(root, rows, lead, worker)
                    .unwrap_or_else(|| "ready to start".to_string());
                format!("{}: {why}", worker.component)
            })
            .collect()
    }

    /// Worker `number` started and its thread is deleted.
    fn is_lost(&self, rows: &[ThreadSummary], lead: &str, number: usize) -> bool {
        self.workers.get(number - 1).is_some_and(|w| w.started)
            && Self::thread(rows, lead, number).is_none()
    }

    /// The workers that wait for a deleted one: only the user can end that wait, with
    /// [`Self::start_without`] or [`Self::cancel_waiting`].
    pub fn stuck(&self, rows: &[ThreadSummary], lead: &str) -> Vec<usize> {
        self.pending(rows, lead)
            .filter(|(_, worker)| {
                worker
                    .after
                    .is_some_and(|after| self.is_lost(rows, lead, after))
            })
            .map(|(number, _)| number)
            .collect()
    }

    /// The workers `stuck` no longer wait: they start from the commit of the lead.
    pub fn start_without(&mut self, stuck: &[usize]) {
        for number in stuck {
            if let Some(worker) = self.workers.get_mut(number - 1) {
                worker.after = None;
            }
        }
    }

    /// The workers `stuck`, and the ones that wait for them, never start.
    pub fn cancel_waiting(&mut self, stuck: &[usize]) {
        let cancelled: Vec<usize> = (1..=self.workers.len())
            .filter(|number| {
                stuck.contains(number) || self.before(*number).iter().any(|n| stuck.contains(n))
            })
            .collect();
        for number in cancelled {
            self.mark_started(number);
        }
    }

    fn pending<'p>(
        &'p self,
        rows: &'p [ThreadSummary],
        lead: &'p str,
    ) -> impl Iterator<Item = (usize, &'p FleetWorker)> {
        self.workers
            .iter()
            .enumerate()
            .map(|(at, worker)| (at + 1, worker))
            .filter(move |(number, worker)| {
                !worker.started && Self::thread(rows, lead, *number).is_none()
            })
    }

    /// The next worker that can start now. `rows` has the live states and archived threads.
    pub fn next(&self, root: &Path, rows: &[ThreadSummary], lead: &str) -> Option<FleetStart> {
        let working = rows
            .iter()
            .filter(|row| {
                row.header.origin.is_spawned() && row.header.origin.parent() == Some(lead)
            })
            .filter(|row| {
                matches!(
                    row.status,
                    ThreadRunStatus::Working | ThreadRunStatus::Blocked
                )
            })
            .count();
        if working >= MAX_WORKING {
            return None;
        }
        let (number, worker) = self
            .pending(rows, lead)
            .find(|(_, worker)| self.held(Some(root), rows, lead, worker).is_none())?;
        let mut prompt = worker.task.clone();
        if !worker.plan_only && self.workers.iter().any(|w| w.after == Some(number)) {
            prompt.push_str(
                "\n\nAnother worker continues from your last commit. Commit your work before you finish.",
            );
        }
        let goal = worker.task.lines().next().unwrap_or_default();
        let mut input = json!({
            "component": worker.component,
            "goal": goal,
            "prompt": format!("The goal of the whole fleet: {}\n\nYour task: {prompt}", self.goal),
            "plan": worker.plan_only,
        });
        if let Some(from) = worker
            .after
            .and_then(|after| Self::thread(rows, lead, after))
            .filter(|row| row.header.worktree.is_some())
        {
            input["from"] = json!(from.header.id);
        }
        Some(FleetStart {
            number,
            call_id: Self::call(number),
            input,
        })
    }

    /// JSON Schema of the workers a model drafts.
    pub fn draft_schema() -> Value {
        json!({
            "type": "object",
            "required": ["workers"],
            "properties": { "workers": { "type": "array", "maxItems": MAX_WORKERS, "items": {
                "type": "object",
                "required": ["component", "task"],
                "properties": {
                    "component": { "type": "string" },
                    "task": { "type": "string" },
                    "after": { "type": ["integer", "null"], "description": "1-based number of the worker it waits for" },
                    "plan_only": { "type": "boolean" }
                }
            } } }
        })
    }

    pub fn from_draft(goal: String, draft: &Value) -> Result<Self, String> {
        let workers = serde_json::from_value(draft["workers"].clone())
            .map_err(|err| format!("the model's draft is not readable: {err}"))?;
        Ok(Self { goal, workers })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::store::ThreadHeader;

    const TEXT: &str = "# Goal\nShip it\n\n## Worker 1\ncomponent: a\ntask: Add it.\nWith: tests\n\n## Worker 7\ncomponent: b\nafter: 1\nmode: plan only\ntask: Use it.\n";

    fn repo() -> crate::scope::TestRepo {
        let dir = crate::scope::TestRepo::new("fleet");
        for name in ["a", "b"] {
            std::fs::create_dir_all(dir.join(name)).unwrap();
            std::fs::write(dir.join(name).join(".connor.jsonc"), "{}").unwrap();
        }
        dir
    }

    fn row(number: usize, status: ThreadRunStatus, ended: Option<RunOutcome>) -> ThreadSummary {
        ThreadSummary {
            status,
            rate_limit: None,
            stalled_secs: None,
            interrupted_wait: false,
            header: ThreadHeader {
                title: None,
                id: format!("t{number}"),
                goal: String::new(),
                provider: "anthropic".into(),
                model: "m".into(),
                effort: None,
                created_ms: 1,
                origin: ThreadOrigin::Spawned {
                    parent: "lead".into(),
                    call: FleetPlan::call(number),
                },
                worktree: None,
                archived: false,
                orchestrate: false,
                wake_on_child_done: false,
                prompted_by_call: None,
            },
            preview: None,
            last_reply: None,
            last_ms: 1,
            scope: None,
            usage: Default::default(),
            cost: Default::default(),
            speed: Default::default(),
            ended,
        }
    }

    #[test]
    fn a_fleet_comes_back_from_its_text() {
        let plan = FleetPlan::parse(TEXT).unwrap();
        assert_eq!(plan.goal, "Ship it");
        assert_eq!(plan.workers[0].task, "Add it.\nWith: tests");
        assert_eq!(plan.workers[1].after, Some(1));
        assert!(plan.workers[1].plan_only);
        assert_eq!(FleetPlan::parse(&plan.render()).unwrap(), plan);
        let empty = FleetPlan::parse(FleetPlan::TEMPLATE).unwrap();
        assert_eq!(empty, FleetPlan::default());
    }

    #[test]
    fn a_fleet_that_cannot_start_is_refused() {
        let dir = repo();
        let check = |text: &str| FleetPlan::parse(text)?.check(&dir, ".");
        check(TEXT).unwrap();
        let says = |text: &str, what: &str| {
            let err = check(text).unwrap_err();
            assert!(err.contains(what), "{err}");
        };
        says(&TEXT.replace("after: 1", "after: 3"), "no worker `3`");
        says(&TEXT.replace("after: 1", "after: 7"), "waits for itself");
        says(&TEXT.replace("component: b", "component: x"), "worker 2");
        let both = TEXT.replace("component: b", "component: a");
        check(&both).unwrap();
        let both = both.replace("after: 1\nmode: plan only\n", "");
        says(&both, "same component");
    }

    #[test]
    fn a_worker_starts_only_after_the_one_it_waits_for_is_done() {
        let dir = repo();
        let plan = FleetPlan::parse(TEXT).unwrap();
        let next = |rows: &[ThreadSummary]| plan.next(&dir, rows, "lead").map(|s| s.call_id);
        assert_eq!(next(&[]).as_deref(), Some("fleet-1"));
        let works = row(1, ThreadRunStatus::Working, None);
        assert_eq!(next(&[works]), None);
        let failed = row(1, ThreadRunStatus::Error, Some(RunOutcome::Failed));
        assert_eq!(next(std::slice::from_ref(&failed)), None);
        assert!(plan.waiting(Some(&dir), &[failed], "lead")[0].contains("did not finish"));
        let done = row(1, ThreadRunStatus::Done, Some(RunOutcome::Done));
        assert_eq!(
            next(std::slice::from_ref(&done)).as_deref(),
            Some("fleet-2")
        );
        let second = row(2, ThreadRunStatus::Working, None);
        assert_eq!(next(&[done, second]), None, "never twice");
        let mut plan = plan.clone();
        plan.mark_started(1);
        assert_eq!(
            plan.next(&dir, &[], "lead"),
            None,
            "a deleted worker stays gone"
        );
    }

    #[test]
    fn a_worker_that_waits_for_a_deleted_one_starts_without_it_or_is_cancelled() {
        let dir = repo();
        let text = format!("{TEXT}\n## Worker 8\ncomponent: a\nafter: 7\ntask: Check it.\n");
        let mut plan = FleetPlan::parse(&text).unwrap();
        assert!(plan.stuck(&[], "lead").is_empty(), "nothing started yet");
        plan.mark_started(1);
        let done = row(1, ThreadRunStatus::Done, Some(RunOutcome::Done));
        assert!(plan.stuck(&[done], "lead").is_empty());
        let waiting = plan.waiting(Some(&dir), &[], "lead");
        assert!(
            waiting[0].contains("worker 1 (a) was deleted"),
            "{waiting:?}"
        );
        let stuck = plan.stuck(&[], "lead");
        assert_eq!(stuck, [2]);
        let mut without = plan.clone();
        without.start_without(&stuck);
        assert_eq!(without.next(&dir, &[], "lead").unwrap().number, 2);
        plan.cancel_waiting(&stuck);
        assert!(plan.waiting(None, &[], "lead").is_empty());
        assert_eq!(plan.next(&dir, &[], "lead"), None);
    }
}
