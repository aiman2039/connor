//! Attention: which threads need the user, and the order thread lists show them in
//! (blocked, error, done, working, idle).

use std::collections::{HashMap, HashSet};

use serde::Serialize;

use super::store::{ThreadRunStatus, ThreadSummary};
use crate::llm::RateLimit;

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
            },
            preview: None,
            last_ms,
            scope: None,
            status,
            usage: Default::default(),
            cost: Default::default(),
            rate_limit: None,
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
