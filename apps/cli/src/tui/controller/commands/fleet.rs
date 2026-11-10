//! `/fleet` (#661): every thread that needs the user or works, in one overlay: state,
//! goal, scope, provider and model, the pending request, the changed files, and the
//! actions. Enter opens the thread, `a` approves its request once, `d` denies it, `v`
//! opens it with its diff. A delegated child sits under its parent.

use std::collections::{HashMap, HashSet};

use connor_backend::agent::{Decision, ThreadRunStatus, ThreadSummary, WorktreeHelpers};

use super::Controller;
use crate::tui::lines::LineHelpers;
use crate::tui::render::Render;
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
        for row in rows.iter().filter(|r| Self::on_board(r)) {
            let pending = (row.status == ThreadRunStatus::Blocked)
                .then(|| self.store.load(&row.header.id).ok())
                .flatten()
                .and_then(|(_, thread, _)| thread.pending)
                .map(|p| Render::describe(p.approval()).0);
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

    fn on_board(row: &ThreadSummary) -> bool {
        !row.header.archived && row.status != ThreadRunStatus::Idle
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
            r.header
                .origin
                .is_delegated()
                .then(|| r.header.origin.parent())
                .flatten()
                .filter(|p| ids.contains(p) && *p != r.header.id)
                .map(str::to_string)
        };
        let count = |s: ThreadRunStatus| shown.iter().filter(|r| r.status == s).count();
        let mut lines = vec![
            format!(
                "{} blocked · {} error · {} done · {} working — Enter opens · a approves once · d denies · v diff",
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
            lines.push(format!(
                "{indent}{:<8} {}{stalled}",
                Self::status_word(row.status),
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
            if let Some(pending) = detail.and_then(|d| d.pending.as_deref()) {
                let first = pending.lines().next().unwrap_or_default();
                lines.push(format!(
                    "{indent}         waits: {}",
                    LineHelpers::cut(first, 100)
                ));
            }
        };
        for row in shown.iter().filter(|r| parent_of(r).is_none()) {
            push(row, 0, &mut lines);
            for child in shown
                .iter()
                .filter(|c| parent_of(c).as_deref() == Some(row.header.id.as_str()))
            {
                push(child, 1, &mut lines);
            }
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
        self.open_thread(id)
    }

    /// `a`, `d` on a fleet row: open the thread and answer its request; `v`: its diff.
    pub(in crate::tui::controller) fn fleet_key(
        &mut self,
        id: &str,
        key: char,
    ) -> Result<(), String> {
        match key {
            'a' => self.fleet_decide(id, Decision::AllowOnce),
            'd' => self.fleet_decide(id, Decision::Deny),
            'v' => {
                self.fleet_open(id)?;
                self.show_diff(None)
            }
            _ => Ok(()),
        }
    }

    fn fleet_decide(&mut self, id: &str, decision: Decision) -> Result<(), String> {
        self.fleet_open(id)?;
        if self.app.modal.is_none() {
            return Err(format!("thread {id} does not wait for a decision"));
        }
        self.decide(decision)
    }
}

#[cfg(test)]
#[path = "fleet_tests.rs"]
mod tests;
