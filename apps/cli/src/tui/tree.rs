//! The thread list as a tree: forks and handoffs sit under their parent, threads that
//! need the user come first.

use std::collections::{HashMap, HashSet};

use connor_backend::agent::{LeadBudget, ThreadRunStatus, ThreadSummary};
use connor_backend::llm::RateLimit;

use super::swarm::worker::{LeadTotal, SwarmRow, Worker, WorkerState};

/// Where a thread is listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ThreadGroup {
    /// Waits for the user, or failed.
    Needs,
    Working,
    Recent,
}

impl ThreadGroup {
    pub fn title(self) -> &'static str {
        match self {
            Self::Needs => "Needs you",
            Self::Working => "Working",
            Self::Recent => "Recent",
        }
    }
}

/// One visible row of the thread list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeRow {
    pub id: String,
    pub depth: usize,
    pub label: String,
    /// The best group of the thread and those under it.
    pub group: ThreadGroup,
    /// The thread itself needs the user.
    pub waits: bool,
    /// What it waits for or does; empty = nothing to say.
    pub reason: String,
    /// `3h ago`.
    pub age: String,
    /// Shown dimmed: the scope, when it is not the whole repo.
    pub place: String,
    /// A lead with workers, or one of its workers.
    pub swarm: Option<SwarmRow>,
}

/// Input for [`TreeHelpers::rows`].
pub struct TreeInput<'a> {
    pub threads: &'a [ThreadSummary],
    pub now_ms: u64,
    /// What a blocked thread waits for, by thread id ("Wants to edit b/x.txt").
    pub waits: &'a HashMap<String, String>,
    /// What the threads of a lead used, by lead; a lead without an entry shows no total.
    pub budgets: &'a HashMap<String, LeadBudget>,
}

pub struct TreeHelpers;

impl TreeHelpers {
    /// Rows in display order: each root, then its children depth-first. Roots come by
    /// group (needs the user, works, the rest), then newest first; siblings too. A thread
    /// whose parent is not in the list is a root. The workers of a lead come before its other
    /// children and keep their places (see [`Worker::place`]).
    pub fn rows(input: &TreeInput<'_>) -> Vec<TreeRow> {
        let threads = input.threads;
        let ids: HashSet<&str> = threads.iter().map(|t| t.header.id.as_str()).collect();
        let mut children: HashMap<&str, Vec<&ThreadSummary>> = HashMap::new();
        let mut roots = Vec::new();
        let mut parents: HashMap<&str, &str> = HashMap::new();
        for thread in threads {
            match thread.header.origin.parent().filter(|p| ids.contains(p)) {
                Some(parent) => {
                    parents.insert(thread.header.id.as_str(), parent);
                    children.entry(parent).or_default().push(thread);
                }
                None => roots.push(thread),
            }
        }
        // A thread lifts everything above it.
        let mut groups: HashMap<&str, ThreadGroup> = HashMap::new();
        for thread in threads {
            let own = Self::group(thread);
            let mut at = Some(thread.header.id.as_str());
            let mut steps = 0;
            while let Some(id) = at.filter(|_| steps <= threads.len()) {
                let group = groups.entry(id).or_insert(own);
                *group = own.min(*group);
                at = parents.get(id).copied();
                steps += 1;
            }
        }
        let group = |t: &ThreadSummary| {
            groups
                .get(t.header.id.as_str())
                .copied()
                .unwrap_or(ThreadGroup::Recent)
        };
        let newest = |a: &&ThreadSummary, b: &&ThreadSummary| {
            (group(a), b.last_ms, &b.header.id).cmp(&(group(b), a.last_ms, &a.header.id))
        };
        roots.sort_by(newest);
        for list in children.values_mut() {
            list.sort_by(|a, b| {
                let workers = (a.header.origin.is_spawned(), b.header.origin.is_spawned());
                match workers {
                    (true, true) => Worker::place(a).cmp(&Worker::place(b)),
                    (false, false) => newest(a, b),
                    _ => workers.1.cmp(&workers.0),
                }
            });
        }
        // A parent cycle leaves threads unreachable from a root: they come last, as roots.
        let mut rest: Vec<&ThreadSummary> = threads.iter().rev().collect();
        let mut rows: Vec<TreeRow> = Vec::with_capacity(threads.len());
        let mut stack: Vec<(&ThreadSummary, usize)> =
            roots.into_iter().rev().map(|t| (t, 0)).collect();
        let mut seen = HashSet::new();
        // Rows below a root are listed with it.
        let mut root_group = ThreadGroup::Recent;
        while let Some((thread, depth)) = stack.pop().or_else(|| rest.pop().map(|t| (t, 0))) {
            if !seen.insert(thread.header.id.as_str()) {
                continue;
            }
            if depth == 0 {
                root_group = group(thread);
            }
            let waits = Self::group(thread) == ThreadGroup::Needs;
            let reason = Self::reason(thread, input);
            let kids = children.get(thread.header.id.as_str());
            let swarm = Self::swarm(thread, &reason, depth, kids, input);
            rows.push(TreeRow {
                id: thread.header.id.clone(),
                depth,
                label: Self::label(thread),
                group: root_group,
                waits,
                reason,
                swarm,
                age: Self::ago(input.now_ms, thread.last_ms),
                place: thread
                    .scope
                    .clone()
                    .filter(|s| s != ".")
                    .unwrap_or_default(),
            });
            if let Some(kids) = kids {
                stack.extend(kids.iter().rev().map(|k| (*k, depth + 1)));
            }
        }
        Self::same_columns(&mut rows);
        rows
    }

    /// The workers of one lead get one width for their component names.
    fn same_columns(rows: &mut [TreeRow]) {
        for group in rows.chunk_by_mut(|_, next| next.depth > 0) {
            let workers = group.iter().filter_map(|row| row.swarm.as_ref()?.worker());
            let names = workers.map(|w| w.names).max().unwrap_or(0);
            for row in group {
                if let Some(SwarmRow::Worker(worker)) = &mut row.swarm {
                    worker.names = names;
                }
            }
        }
    }

    fn swarm(
        thread: &ThreadSummary,
        reason: &str,
        depth: usize,
        kids: Option<&Vec<&ThreadSummary>>,
        input: &TreeInput<'_>,
    ) -> Option<SwarmRow> {
        if thread.header.origin.is_spawned() && depth > 0 {
            let mut worker = Worker::of(thread, reason);
            worker.age = Self::ago(input.now_ms, thread.last_ms);
            return Some(SwarmRow::Worker(worker));
        }
        let states: Vec<_> = kids?
            .iter()
            .filter(|kid| kid.header.origin.is_spawned())
            .map(|kid| WorkerState::of(kid))
            .collect();
        let budget = input.budgets.get(&thread.header.id).cloned()?;
        (!states.is_empty()).then_some(SwarmRow::Lead(LeadTotal {
            states,
            budget,
            waiting: Vec::new(),
        }))
    }

    fn group(thread: &ThreadSummary) -> ThreadGroup {
        match thread.status {
            _ if thread.interrupted_wait => ThreadGroup::Needs,
            ThreadRunStatus::Blocked | ThreadRunStatus::Error => ThreadGroup::Needs,
            ThreadRunStatus::Working => ThreadGroup::Working,
            ThreadRunStatus::Done | ThreadRunStatus::Idle => ThreadGroup::Recent,
        }
    }

    /// The title (`/rename`), else the goal, else the first message, else "Empty thread";
    /// without `code` marks and with a capital first letter.
    fn label(thread: &ThreadSummary) -> String {
        let label = Self::name(thread.label().unwrap_or("Empty thread"));
        if thread.header.archived {
            format!("{label} [archived]")
        } else {
            label
        }
    }

    pub fn name(text: &str) -> String {
        let line = text.trim().lines().next().unwrap_or_default();
        let line = line.replace('`', "");
        let mut chars = line.chars();
        chars
            .next()
            .map_or_default(|first| first.to_uppercase().chain(chars).collect())
    }

    fn reason(thread: &ThreadSummary, input: &TreeInput<'_>) -> String {
        match (&thread.rate_limit, thread.status) {
            _ if thread.interrupted_wait => {
                "Stopped while it waited for its threads. / resumes it".to_string()
            }
            (
                Some(RateLimit {
                    reset_ms: Some(reset),
                    ..
                }),
                ThreadRunStatus::Error,
            ) => format!(
                "Rate limit, resets in {}",
                RateLimit::span(reset.saturating_sub(input.now_ms))
            ),
            (Some(_), ThreadRunStatus::Error) => "Rate limit".to_string(),
            (_, ThreadRunStatus::Error) => "Stopped by an error".to_string(),
            (_, ThreadRunStatus::Blocked) => input
                .waits
                .get(&thread.header.id)
                .cloned()
                .unwrap_or_else(|| "Waits for your answer".to_string()),
            (_, ThreadRunStatus::Working) => thread.stalled_secs.map_or_else(String::new, |secs| {
                format!("Quiet for {}", RateLimit::span(secs * 1000))
            }),
            (_, ThreadRunStatus::Done) => "Finished since you last looked".to_string(),
            (_, ThreadRunStatus::Idle) => String::new(),
        }
    }

    /// How long ago `then_ms` was: `just now`, `5m ago`, `3h ago`, `2d ago`, `4mo ago`,
    /// `1y ago`.
    pub fn ago(now_ms: u64, then_ms: u64) -> String {
        let minutes = now_ms.saturating_sub(then_ms) / 60_000;
        let hours = minutes / 60;
        let days = hours / 24;
        if minutes == 0 {
            "just now".to_string()
        } else if hours == 0 {
            format!("{minutes}m ago")
        } else if days == 0 {
            format!("{hours}h ago")
        } else if days < 30 {
            format!("{days}d ago")
        } else if days < 365 {
            format!("{}mo ago", days / 30)
        } else {
            format!("{}y ago", days / 365)
        }
    }
}

#[cfg(test)]
mod tests {
    use connor_backend::agent::ThreadHeader;

    use super::*;

    const HOUR: u64 = 3_600_000;

    fn row(id: &str, parent: Option<&str>, last_ms: u64) -> ThreadSummary {
        ThreadSummary {
            status: ThreadRunStatus::Idle,
            rate_limit: None,
            stalled_secs: None,
            interrupted_wait: false,
            header: ThreadHeader {
                title: None,
                id: id.into(),
                goal: if id.starts_with('c') {
                    String::new()
                } else {
                    format!("goal {id}")
                },
                provider: "anthropic".into(),
                model: "m".into(),
                effort: None,
                created_ms: 1,
                origin: connor_backend::agent::ThreadOrigin::from_fields(
                    parent.map(str::to_string),
                    None,
                ),
                worktree: None,
                archived: false,
                orchestrate: false,
                wake_on_child_done: false,
                prompted_by_call: None,
            },
            preview: None,
            last_reply: None,
            last_ms,
            scope: Some(".".into()),
            usage: Default::default(),
            cost: Default::default(),
            speed: Default::default(),
            ended: None,
        }
    }

    fn rows(threads: &[ThreadSummary], now_ms: u64) -> Vec<TreeRow> {
        TreeHelpers::rows(&TreeInput {
            threads,
            now_ms,
            waits: &HashMap::new(),
            budgets: &HashMap::new(),
        })
    }

    #[test]
    fn children_follow_their_parent_newest_first_and_orphans_are_roots() {
        let mut named = row("b", None, 2 * HOUR);
        named.header.title = Some("Named b".into());
        let mut chatted = row("c", Some("gone"), 6 * HOUR);
        chatted.preview = Some("fix the parser".into());
        chatted.scope = Some("apps/web".into());
        let mut empty = row("c2", None, HOUR);
        empty.header.archived = true;
        let threads = [
            row("a", None, 7 * HOUR),
            named,
            row("a2", Some("a"), 5 * HOUR),
            row("a1", Some("a"), 3 * HOUR),
            row("a1x", Some("a1"), 4 * HOUR),
            chatted,
            empty,
        ];
        let rows = rows(&threads, 8 * HOUR);
        let order: Vec<(&str, usize)> = rows.iter().map(|r| (r.id.as_str(), r.depth)).collect();
        assert_eq!(
            order,
            [
                ("a", 0),
                ("a2", 1),
                ("a1", 1),
                ("a1x", 2),
                ("c", 0),
                ("b", 0),
                ("c2", 0)
            ]
        );
        assert_eq!(
            (rows[0].label.as_str(), rows[0].age.as_str()),
            ("Goal a", "1h ago")
        );
        assert_eq!(rows[5].label, "Named b", "the title wins over the goal");
        assert_eq!(
            rows[4].label, "Fix the parser",
            "no goal = the first message"
        );
        assert_eq!(
            (rows[4].place.as_str(), rows[0].place.as_str()),
            ("apps/web", "")
        );
        assert_eq!(rows[6].label, "Empty thread [archived]", "never the raw id");
        assert!(rows.iter().all(|r| r.reason.is_empty() && !r.waits));
    }

    #[test]
    fn threads_that_need_the_user_come_first() {
        let with = |id: &str, parent: Option<&str>, last_ms, status| ThreadSummary {
            status,
            ..row(id, parent, last_ms)
        };
        let threads = [
            with("new", None, 9 * HOUR, ThreadRunStatus::Idle),
            with("run", None, 8 * HOUR, ThreadRunStatus::Working),
            with("fin", None, 2 * HOUR, ThreadRunStatus::Done),
            with("old", None, HOUR, ThreadRunStatus::Idle),
            with("ask", Some("old"), HOUR, ThreadRunStatus::Blocked),
            with("bad", None, 2 * HOUR, ThreadRunStatus::Error),
        ];
        let waits = HashMap::from([("ask".to_string(), "Wants to run ls".to_string())]);
        let rows = TreeHelpers::rows(&TreeInput {
            threads: &threads,
            now_ms: 10 * HOUR,
            waits: &waits,
            budgets: &HashMap::new(),
        });
        let got: Vec<(&str, ThreadGroup, &str)> = rows
            .iter()
            .map(|r| (r.id.as_str(), r.group, r.reason.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("bad", ThreadGroup::Needs, "Stopped by an error"),
                ("old", ThreadGroup::Needs, ""),
                ("ask", ThreadGroup::Needs, "Wants to run ls"),
                ("run", ThreadGroup::Working, ""),
                ("new", ThreadGroup::Recent, ""),
                ("fin", ThreadGroup::Recent, "Finished since you last looked"),
            ],
            "a blocked fork lifts its root"
        );
        assert!(!rows[1].waits && rows[2].waits);
    }

    #[test]
    fn a_rate_limited_or_quiet_thread_says_so() {
        let limit = |reset_ms| RateLimit {
            status: Some(429),
            reset_ms,
            at_ms: 9 * HOUR,
            message: "slow down".into(),
        };
        let with = |reset_ms| ThreadSummary {
            status: ThreadRunStatus::Error,
            rate_limit: Some(limit(reset_ms)),
            ..row("bad", None, 9 * HOUR)
        };
        let reason = |thread| rows(&[thread], 10 * HOUR)[0].reason.clone();
        assert_eq!(
            reason(with(Some(10 * HOUR + 12 * 60_000))),
            "Rate limit, resets in 12 min"
        );
        assert_eq!(reason(with(None)), "Rate limit");
        let stalled = ThreadSummary {
            status: ThreadRunStatus::Working,
            stalled_secs: Some(180),
            ..row("run", None, 9 * HOUR)
        };
        assert_eq!(reason(stalled), "Quiet for 3 min");
        let parked = ThreadSummary {
            interrupted_wait: true,
            ..row("lead", None, 9 * HOUR)
        };
        assert!(rows(&[parked], 10 * HOUR)[0].waits);
    }

    #[test]
    fn ages_read_as_relative_time() {
        let now = 1_000 * 24 * HOUR;
        let ago = |ms| TreeHelpers::ago(now, now - ms);
        assert_eq!(ago(10_000), "just now");
        assert_eq!(ago(5 * 60_000), "5m ago");
        assert_eq!(ago(3 * HOUR), "3h ago");
        assert_eq!(ago(50 * HOUR), "2d ago");
        assert_eq!(ago(100 * 24 * HOUR), "3mo ago");
        assert_eq!(ago(400 * 24 * HOUR), "1y ago");
        assert_eq!(
            TreeHelpers::ago(0, 5),
            "just now",
            "clock skew is not negative"
        );
    }
}
