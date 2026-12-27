//! `/fleet` (#661): every thread that needs the user or works, in one overlay: state,
//! goal, scope, provider and model, the pending request, the changed files, and the
//! actions. Enter opens the thread, `a` approves its request once, `d` denies it, `v`
//! opens it with its diff. A delegated or spawned child sits under its parent.
//!
//! Lead threads (#657): a blocked child that runs in this process is answered there, in
//! the background, also while the lead's run (its `wait_threads`) goes on. `s` twice on a
//! lead stops its children that run here ("Stop children"); `S` twice stops the lead too
//! ("Stop lead and children", #779); `r` resumes a lead's
//! interrupted wait.

use std::collections::{HashMap, HashSet};

use connor_backend::agent::{
    AgentRunner, Decision, ThreadRunStatus, ThreadSummary, WorktreeHelpers,
};

use super::Controller;
use crate::tui::bridge::Job;
use crate::tui::controller::run_state::CancelCause;
use crate::tui::lines::LineHelpers;
use crate::tui::panel::Panel;
use crate::tui::state::{Overlay, PickItem, PickKind, Picker};

pub(super) const FLEET_TITLE: &str = "Fleet · needs you";

/// What a row loads for itself: the request a blocked thread waits for, the files its
/// worktree changed (`None` = no worktree, or the diff failed).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct FleetDetail {
    pub pending: Option<String>,
    pub changed: Option<usize>,
}

impl Controller {
    pub(super) fn fleet_command(&mut self) -> Result<(), String> {
        let mut rows = self.store.summaries().unwrap_or_default();
        self.mark_running(&mut rows);
        let mut details = HashMap::new();
        let open = self.open.as_ref().map(|o| o.header.id.clone());
        let live_approval = self
            .live_ask
            .is_some()
            .then(|| self.app.request.as_ref().and_then(|r| r.approval.clone()))
            .flatten();
        for row in rows.iter().filter(|r| Self::on_board(r)) {
            let pending = (row.status == ThreadRunStatus::Blocked)
                .then(|| {
                    self.threads
                        .approval(&row.header.id)
                        .or_else(|| {
                            (open.as_deref() == Some(row.header.id.as_str()))
                                .then(|| live_approval.clone())
                                .flatten()
                        })
                        .map(|approval| Panel::one_line(&approval, ""))
                        .or_else(|| {
                            self.store
                                .load(&row.header.id)
                                .ok()
                                .and_then(|(_, thread, _)| thread.pending)
                                .map(|p| Panel::one_line(p.approval(), ""))
                        })
                })
                .flatten();
            let changed = row
                .header
                .worktree
                .as_ref()
                .filter(|w| WorktreeHelpers::exists(&self.root, w))
                .and_then(|w| WorktreeHelpers::diff(&self.root, w).ok())
                .map(|d| d.files.len());
            details.insert(row.header.id.clone(), FleetDetail { pending, changed });
        }
        self.app.overlay = Some(Self::fleet_view(&rows, &details, Self::now_ms()));
        Ok(())
    }

    /// A thread that is not idle, or a lead whose `wait_threads` was interrupted.
    fn on_board(row: &ThreadSummary) -> bool {
        !row.header.archived && (row.status != ThreadRunStatus::Idle || row.interrupted_wait)
    }

    /// The overlay: a header line, then per thread a state line and a detail line;
    /// blocked first, then error, done, working, newest first; delegated children under
    /// their parent when it is listed.
    pub(super) fn fleet_view(
        rows: &[ThreadSummary],
        details: &HashMap<String, FleetDetail>,
        now_ms: u64,
    ) -> Overlay {
        let mut shown: Vec<&ThreadSummary> = rows.iter().filter(|r| Self::on_board(r)).collect();
        shown.sort_by(|a, b| {
            (a.status.rank(), b.last_ms, &a.header.id).cmp(&(
                b.status.rank(),
                a.last_ms,
                &b.header.id,
            ))
        });
        if shown.is_empty() {
            return Overlay::new(
                FLEET_TITLE,
                vec!["No thread needs you or works now.".to_string()],
            );
        }
        let ids: HashSet<&str> = shown.iter().map(|r| r.header.id.as_str()).collect();
        let parent_of = |r: &ThreadSummary| {
            (r.header.origin.is_delegated() || r.header.origin.is_spawned())
                .then(|| r.header.origin.parent())
                .flatten()
                .filter(|p| ids.contains(p) && *p != r.header.id)
                .map(str::to_string)
        };
        let count = |s: ThreadRunStatus| shown.iter().filter(|r| r.status == s).count();
        let mut lines = vec![
            format!(
                "{} blocked · {} error · {} done · {} working — Enter opens · a approves once · d denies · v diff · s stops a lead's children · S the lead and its children · r resumes a wait",
                count(ThreadRunStatus::Blocked),
                count(ThreadRunStatus::Error),
                count(ThreadRunStatus::Done),
                count(ThreadRunStatus::Working),
            ),
            String::new(),
        ];
        let mut items = Vec::new();
        let mut push = |row: &ThreadSummary, depth: usize, lines: &mut Vec<String>| {
            items.push(PickItem {
                line: lines.len(),
                id: row.header.id.clone(),
            });
            let indent = "  ".repeat(depth + 1);
            let stalled = row
                .stalled_secs
                .map(|s| format!(" · stalled {}m", s / 60))
                .unwrap_or_default();
            let word = if row.interrupted_wait && row.status == ThreadRunStatus::Idle {
                "waiting"
            } else {
                Self::status_word(row.status)
            };
            lines.push(format!(
                "{indent}{:<8} {}{stalled}",
                word,
                LineHelpers::cut(row.label().unwrap_or("Empty thread"), 70),
            ));
            let detail = details.get(&row.header.id);
            let changed = match (
                row.header.worktree.is_some(),
                detail.and_then(|d| d.changed),
            ) {
                (false, _) => "no worktree".to_string(),
                (true, None) => "changes unknown".to_string(),
                (true, Some(0)) => "no changes".to_string(),
                (true, Some(1)) => "1 file changed".to_string(),
                (true, Some(n)) => format!("{n} files changed"),
            };
            lines.push(format!(
                "{indent}         {} · {} {} · {changed} · {} · id {}",
                row.scope.as_deref().unwrap_or("."),
                row.header.provider,
                row.header.model,
                Self::ago(now_ms, row.last_ms),
                row.header.id,
            ));
            if row.interrupted_wait {
                lines.push(format!(
                    "{indent}         interrupted wait — r resumes it (no model call until then)"
                ));
            }
            if let Some(pending) = detail.and_then(|d| d.pending.as_deref()) {
                let first = pending.lines().next().unwrap_or_default();
                lines.push(format!(
                    "{indent}         waits: {}",
                    LineHelpers::cut(first, 100)
                ));
            }
        };
        let mut ordered: Vec<(&ThreadSummary, usize)> = Vec::new();
        let mut seen = HashSet::new();
        for root in shown.iter().filter(|r| parent_of(r).is_none()) {
            let mut stack = vec![(*root, 0usize)];
            while let Some((row, depth)) = stack.pop() {
                if !seen.insert(row.header.id.as_str()) {
                    continue;
                }
                ordered.push((row, depth));
                let children: Vec<&ThreadSummary> = shown
                    .iter()
                    .copied()
                    .filter(|c| parent_of(c).as_deref() == Some(row.header.id.as_str()))
                    .collect();
                for child in children.into_iter().rev() {
                    stack.push((child, depth + 1));
                }
            }
        }
        for (row, depth) in ordered {
            push(row, depth, &mut lines);
        }
        Overlay {
            picker: Some(Picker {
                kind: PickKind::Fleet,
                items,
                selected: 0,
            }),
            ..Overlay::new(FLEET_TITLE, lines)
        }
    }

    fn status_word(status: ThreadRunStatus) -> &'static str {
        match status {
            ThreadRunStatus::Blocked => "blocked",
            ThreadRunStatus::Error => "error",
            ThreadRunStatus::Done => "done",
            ThreadRunStatus::Working => "working",
            ThreadRunStatus::Idle => "idle",
        }
    }

    fn ago(now_ms: u64, then_ms: u64) -> String {
        let minutes = now_ms.saturating_sub(then_ms) / 60_000;
        match minutes {
            0 => "just now".to_string(),
            m if m < 60 => format!("{m}m ago"),
            m if m < 60 * 24 => format!("{}h ago", m / 60),
            m => format!("{}d ago", m / (60 * 24)),
        }
    }

    /// Enter on a fleet row: open the thread.
    pub(in crate::tui::controller) fn fleet_open(&mut self, id: &str) -> Result<(), String> {
        self.app.overlay = None;
        if self.threads.is_running(id) {
            return Err(format!(
                "thread {id} runs in the background for its lead; open it when it stops (or s on its lead stops it)"
            ));
        }
        self.open_thread(id)
    }

    /// `a`, `d` on a fleet row: open the thread and answer its request; `v`: its diff.
    pub(in crate::tui::controller) fn fleet_key(
        &mut self,
        id: &str,
        key: char,
    ) -> Result<(), String> {
        let armed = self.stop_armed.take();
        let confirmed = armed.is_some_and(|(k, lead)| k == key && lead == id);
        match key {
            'a' => self.fleet_decide(id, Decision::AllowOnce),
            'd' => self.fleet_decide(id, Decision::Deny),
            's' => self.fleet_stop_children(id, confirmed),
            'S' => self.fleet_stop_tree(id, confirmed),
            'r' => self.fleet_resume_wait(id),
            'v' => {
                self.fleet_open(id)?;
                self.show_diff(None)
            }
            _ => Ok(()),
        }
    }

    fn fleet_decide(&mut self, id: &str, decision: Decision) -> Result<(), String> {
        let open = self.open.as_ref().map(|o| o.header.id.as_str());
        if open == Some(id) && self.live_ask.is_some() {
            self.decide(decision)?;
            self.fleet_command()?;
            self.app.flash = Some(format!(
                "thread {id}: {}",
                if decision == Decision::Deny {
                    "denied"
                } else {
                    "approved"
                }
            ));
            return Ok(());
        }
        let live_ask = self.threads.approval(id).is_some();
        let spawned = self.store.header(id).is_ok_and(|h| h.origin.is_spawned());
        if open != Some(id) && (spawned || live_ask) {
            // A lead's child goes on here in the background; the lead's run is not touched.
            self.threads.decide(id, decision)?;
            self.fleet_command()?;
            self.app.flash = Some(format!(
                "thread {id}: {} — it goes on in the background",
                if decision == Decision::Deny {
                    "denied"
                } else {
                    "approved"
                }
            ));
            return Ok(());
        }
        self.fleet_open(id)?;
        if self.app.request.is_none() {
            return Err(format!("thread {id} does not wait for a decision"));
        }
        self.decide(decision)
    }

    /// `s` on a lead: the first asks to confirm, the second stops its children that run
    /// here. Blocked children keep their requests; the lead runs on.
    fn fleet_stop_children(&mut self, lead: &str, confirmed: bool) -> Result<(), String> {
        let working = self.working_children(lead);
        if working == 0 {
            return Err(format!(
                "no thread that {lead} started works in this terminal"
            ));
        }
        if !confirmed {
            self.stop_armed = Some(('s', lead.to_string()));
            self.app.flash = Some(format!(
                "Stop {working} working thread(s) this lead started? The lead runs on. Press s again."
            ));
            return Ok(());
        }
        let stopped = self.threads.stop_children(lead);
        self.app.flash = Some(format!(
            "stopping {stopped} thread(s) after their current step"
        ));
        Ok(())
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

    /// `S` on a lead (#779): the first asks to confirm, the second stops the lead's run
    /// (as Esc does) and then its children that run here. Blocked children keep their
    /// requests.
    fn fleet_stop_tree(&mut self, lead: &str, confirmed: bool) -> Result<(), String> {
        let lead_runs =
            self.app.status.running && self.open.as_ref().is_some_and(|o| o.header.id == lead);
        let working = self.working_children(lead);
        if !lead_runs && working == 0 {
            return Err(format!(
                "neither {lead} nor a thread it started works in this terminal"
            ));
        }
        if !confirmed {
            self.stop_armed = Some(('S', lead.to_string()));
            self.app.flash = Some(format!(
                "Stop the lead and its {working} working thread(s)? Press S again."
            ));
            return Ok(());
        }
        // The lead first, so it starts no child meanwhile.
        if lead_runs {
            self.cancel_run(CancelCause::User);
        }
        let stopped = self.threads.stop_children(lead);
        self.app.flash = Some(format!(
            "stopping the lead and {stopped} thread(s) after their current step"
        ));
        Ok(())
    }

    /// `r` on a lead whose `wait_threads` was interrupted: opens it and waits again on the
    /// same threads until the saved deadline; then the model goes on.
    fn fleet_resume_wait(&mut self, id: &str) -> Result<(), String> {
        self.fleet_open(id)?;
        let parked = self
            .open
            .as_ref()
            .and_then(|o| o.run.thread())
            .is_some_and(|t| AgentRunner::parked_wait_of(t).is_some());
        if !parked {
            return Err(format!("thread {id} has no interrupted wait to resume"));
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
