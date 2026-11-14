//! Attention: which threads need the user, and the order thread lists show them in
//! (blocked, error, done, working, idle).

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use serde::Serialize;

use super::store::{ThreadRunStatus, ThreadSummary};
use crate::agent::AgentEvent;
use crate::llm::RateLimit;

/// A run with no event (model piece, tool call or result, progress) for this long is
/// stalled. A constant on purpose: the warning cannot be turned off.
pub const STALL_AFTER: Duration = Duration::from_mins(2);
/// The same while a tool call runs (a build or a test can be quiet for minutes).
pub const STALL_AFTER_TOOL: Duration = Duration::from_mins(15);

/// When a run last showed progress, to tell a stalled run (a hung HTTP stream or CLI
/// subprocess) from a working one. It only warns: nothing stops the run.
#[derive(Clone, Copy, Debug)]
pub struct RunHeartbeat {
    last: Instant,
    /// Tool calls started and not answered yet.
    tools: usize,
}

impl RunHeartbeat {
    #[must_use]
    pub fn new(now: Instant) -> Self {
        Self {
            last: now,
            tools: 0,
        }
    }

    /// Time spent waiting for the user (a permission request) is not a stall.
    pub fn touch(&mut self, now: Instant) {
        self.last = now;
    }

    /// Any event is progress; a tool call keeps the longer limit until its result.
    pub fn note(&mut self, event: &AgentEvent, now: Instant) {
        self.last = now;
        match event {
            AgentEvent::ToolCall { .. } => self.tools += 1,
            AgentEvent::ToolResult { .. } => self.tools = self.tools.saturating_sub(1),
            _ => {}
        }
    }

    /// Whole seconds since the last event, once past the limit; `None` = not stalled.
    #[must_use]
    pub fn stalled_secs(&self, now: Instant) -> Option<u64> {
        let quiet = now.saturating_duration_since(self.last);
        let limit = if self.tools > 0 {
            STALL_AFTER_TOOL
        } else {
            STALL_AFTER
        };
        (quiet >= limit).then_some(quiet.as_secs())
    }
}

impl ThreadRunStatus {
    /// The place in thread lists: `0` = blocked first, `4` = idle last.
    #[must_use]
    pub fn rank(self) -> u8 {
        match self {
            Self::Blocked => 0,
            Self::Error => 1,
            Self::Done => 2,
            Self::Working => 3,
            Self::Idle => 4,
        }
    }
}

/// One thread's attention state (`GET /api/agent/attention`, `thread.attention_changed`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ThreadAttention {
    pub id: String,
    pub status: ThreadRunStatus,
    /// The title, else the goal, else the first message; `None` = an empty thread.
    pub label: Option<String>,
    /// The thread this one was forked or delegated from.
    pub parent: Option<String>,
    /// Last activity, in ms.
    pub last_ms: u64,
    /// The rate limit the last run stopped on, while it holds: when it resets.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub rate_limit: Option<RateLimit>,
    /// A `working` run with no event for this many seconds (see [`STALL_AFTER`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub stalled_secs: Option<u64>,
}

/// `GET /api/agent/attention`: the threads that are not idle, blocked first, and the
/// count per state. Archived threads are left out.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AttentionReport {
    pub threads: Vec<ThreadAttention>,
    pub blocked: usize,
    pub error: usize,
    pub done: usize,
    pub working: usize,
    /// The `working` threads that are stalled (counted in `working` too).
    pub stalled: usize,
}

pub struct AttentionHelpers;

impl AttentionHelpers {
    /// A blocked delegated child marks its parent blocked, and so on up: the parent's run
    /// waits for the same decision. Forks are separate runs and do not pass it on.
    pub fn roll_up(rows: &mut [ThreadSummary]) {
        let index: HashMap<String, usize> = rows
            .iter()
            .enumerate()
            .map(|(i, r)| (r.header.id.clone(), i))
            .collect();
        let blocked: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.status == ThreadRunStatus::Blocked)
            .map(|(i, _)| i)
            .collect();
        for start in blocked {
            let mut at = start;
            let mut visited = HashSet::from([at]);
            while rows[at].header.origin.is_delegated() {
                let Some(&parent) = rows[at].header.origin.parent().and_then(|p| index.get(p))
                else {
                    break;
                };
                if !visited.insert(parent) {
                    break;
                }
                rows[parent].status = ThreadRunStatus::Blocked;
                at = parent;
            }
        }
    }

    /// Each thread's best rank over itself and the threads below it (forks and delegated
    /// children), so a tree list can put a root first when anything under it waits.
    #[must_use]
    pub fn subtree_ranks(rows: &[ThreadSummary]) -> HashMap<&str, u8> {
        let parents: HashMap<&str, &str> = rows
            .iter()
            .filter_map(|r| Some((r.header.id.as_str(), r.header.origin.parent()?)))
            .collect();
        let mut ranks: HashMap<&str, u8> = rows
            .iter()
            .map(|r| (r.header.id.as_str(), r.status.rank()))
            .collect();
        for row in rows {
            let rank = row.status.rank();
            let mut at = row.header.id.as_str();
            let mut visited = HashSet::from([at]);
            while let Some(&parent) = parents.get(at) {
                if !visited.insert(parent) {
                    break;
                }
                if let Some(best) = ranks.get_mut(parent) {
                    *best = (*best).min(rank);
                }
                at = parent;
            }
        }
        ranks
    }

    /// The report of `rows` (with `working` already set): not idle, not archived, in
    /// attention order, newest first within a state.
    #[must_use]
    pub fn report(rows: &[ThreadSummary]) -> AttentionReport {
        let mut threads: Vec<ThreadAttention> = rows
            .iter()
            .filter(|r| !r.header.archived && r.status != ThreadRunStatus::Idle)
            .map(Self::attention)
            .collect();
        threads.sort_by(|a, b| {
            (a.status.rank(), b.last_ms, &a.id).cmp(&(b.status.rank(), a.last_ms, &b.id))
        });
        let count = |status| threads.iter().filter(|t| t.status == status).count();
        AttentionReport {
            blocked: count(ThreadRunStatus::Blocked),
            error: count(ThreadRunStatus::Error),
            done: count(ThreadRunStatus::Done),
            working: count(ThreadRunStatus::Working),
            stalled: threads.iter().filter(|t| t.stalled_secs.is_some()).count(),
            threads,
        }
    }

    /// One row's attention state.
    #[must_use]
    pub fn attention(row: &ThreadSummary) -> ThreadAttention {
        ThreadAttention {
            id: row.header.id.clone(),
            status: row.status,
            label: row.label().map(str::to_string),
            parent: row.header.origin.parent().map(str::to_string),
            last_ms: row.last_ms,
            rate_limit: row.rate_limit.clone(),
            stalled_secs: row.stalled_secs,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{ThreadHeader, ThreadOrigin};

    fn row(id: &str, origin: ThreadOrigin, status: ThreadRunStatus, last_ms: u64) -> ThreadSummary {
        ThreadSummary {
            header: ThreadHeader {
                id: id.into(),
                goal: format!("goal {id}"),
                title: None,
                provider: "anthropic".into(),
                model: "m".into(),
                effort: None,
                created_ms: 1,
                origin,
                worktree: None,
                archived: false,
                orchestrate: false,
                wake_on_child_done: false,
                prompted_by_call: None,
            },
            preview: None,
            last_reply: None,
            last_ms,
            scope: None,
            status,
            usage: Default::default(),
            cost: Default::default(),
            rate_limit: None,
            stalled_secs: None,
            interrupted_wait: false,
            scheduled: None,
        }
    }

    #[test]
    fn the_report_lists_threads_that_are_not_idle_blocked_first() {
        use ThreadRunStatus as S;
        let mut archived = row("x", ThreadOrigin::Root, S::Blocked, 9);
        archived.header.archived = true;
        let rows = [
            row("w", ThreadOrigin::Root, S::Working, 8),
            row("d1", ThreadOrigin::Root, S::Done, 1),
            row("i", ThreadOrigin::Root, S::Idle, 7),
            row("b", ThreadOrigin::Root, S::Blocked, 2),
            row("d2", ThreadOrigin::Root, S::Done, 5),
            row("e", ThreadOrigin::Root, S::Error, 3),
            archived,
        ];
        let report = AttentionHelpers::report(&rows);
        let order: Vec<&str> = report.threads.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(order, ["b", "e", "d2", "d1", "w"]);
        assert_eq!(
            (report.blocked, report.error, report.done, report.working),
            (1, 1, 2, 1)
        );
        assert_eq!(report.threads[0].label.as_deref(), Some("goal b"));
    }

    #[test]
    fn a_quiet_run_stalls_after_the_limit_and_longer_while_a_tool_runs() {
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let mut beat = RunHeartbeat::new(start);
        assert_eq!(beat.stalled_secs(at(119)), None);
        assert_eq!(beat.stalled_secs(at(120)), Some(120));
        beat.note(&AgentEvent::StreamReset, at(130));
        assert_eq!(beat.stalled_secs(at(200)), None, "an event is progress");
        let call = AgentEvent::ToolCall {
            id: "1".into(),
            name: "run_command".into(),
            input: serde_json::json!({}),
        };
        beat.note(&call, at(200));
        assert_eq!(beat.stalled_secs(at(200 + 600)), None, "a tool gets longer");
        assert_eq!(beat.stalled_secs(at(200 + 900)), Some(900));
        let result = AgentEvent::ToolResult {
            id: "1".into(),
            content: String::new(),
            is_error: false,
        };
        beat.note(&result, at(1000));
        assert_eq!(beat.stalled_secs(at(1120)), Some(120));
    }

    #[test]
    fn the_report_counts_stalled_runs_in_working_too() {
        let mut stalled = row("s", ThreadOrigin::Root, ThreadRunStatus::Working, 1);
        stalled.stalled_secs = Some(300);
        let rows = [
            stalled,
            row("w", ThreadOrigin::Root, ThreadRunStatus::Working, 2),
        ];
        let report = AttentionHelpers::report(&rows);
        assert_eq!((report.working, report.stalled), (2, 1));
        // A stalled run keeps the place of `working`: newest first.
        let order: Vec<&str> = report.threads.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(order, ["w", "s"]);
        assert_eq!(report.threads[1].stalled_secs, Some(300));
    }

    #[test]
    fn a_tree_root_takes_the_best_rank_below_it() {
        use ThreadRunStatus as S;
        let fork = |parent: &str| ThreadOrigin::Forked {
            parent: parent.into(),
        };
        let rows = [
            row("a", ThreadOrigin::Root, S::Idle, 1),
            row("a1", fork("a"), S::Working, 1),
            row("a1x", fork("a1"), S::Done, 1),
            row("b", ThreadOrigin::Root, S::Idle, 1),
            // A parent cycle ends.
            row("c1", fork("c2"), S::Idle, 1),
            row("c2", fork("c1"), S::Error, 1),
        ];
        let ranks = AttentionHelpers::subtree_ranks(&rows);
        assert_eq!(ranks["a"], S::Done.rank());
        assert_eq!(ranks["a1"], S::Done.rank());
        assert_eq!(ranks["b"], S::Idle.rank());
        assert_eq!(ranks["c1"], S::Error.rank());
    }
}
