//! The thread list as a tree: forks and handoffs sit under their parent.

use std::collections::{HashMap, HashSet};

use connor_backend::agent::{AttentionHelpers, ThreadRunStatus, ThreadSummary};
use connor_backend::llm::RateLimit;

/// One visible row of the thread list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeRow {
    pub id: String,
    pub depth: usize,
    pub label: String,
    /// Shown dimmed after the label: the age, and a scope other than the open one.
    pub detail: String,
}

pub struct TreeHelpers;

impl TreeHelpers {
    /// Rows in display order: each root, then its children depth-first. Siblings come by
    /// attention (blocked, error, done, working, idle: the best state of the thread and
    /// those under it), then newest activity first. A thread whose parent is not in the
    /// list is a root. `scope` = the open thread's scope (rows in another scope name theirs).
    pub fn rows(threads: &[ThreadSummary], now_ms: u64, scope: &str) -> Vec<TreeRow> {
        let ids: HashSet<&str> = threads.iter().map(|t| t.header.id.as_str()).collect();
        let ranks = AttentionHelpers::subtree_ranks(threads);
        let mut children: HashMap<&str, Vec<&ThreadSummary>> = HashMap::new();
        let mut roots = Vec::new();
        for thread in threads {
            match thread.header.origin.parent().filter(|p| ids.contains(p)) {
                Some(parent) => children.entry(parent).or_default().push(thread),
                None => roots.push(thread),
            }
        }
        let rank = |t: &ThreadSummary| ranks.get(t.header.id.as_str()).copied();
        let newest = |a: &&ThreadSummary, b: &&ThreadSummary| {
            (rank(a), b.last_ms, &b.header.id).cmp(&(rank(b), a.last_ms, &a.header.id))
        };
        roots.sort_by(newest);
        for list in children.values_mut() {
            list.sort_by(newest);
        }
        // A parent cycle leaves threads unreachable from a root: they come last, as roots.
        let mut rest: Vec<&ThreadSummary> = threads.iter().rev().collect();
        let mut rows = Vec::with_capacity(threads.len());
        let mut stack: Vec<(&ThreadSummary, usize)> =
            roots.into_iter().rev().map(|t| (t, 0)).collect();
        let mut seen = HashSet::new();
        while let Some((thread, depth)) = stack.pop().or_else(|| rest.pop().map(|t| (t, 0))) {
            if !seen.insert(thread.header.id.as_str()) {
                continue;
            }
            rows.push(TreeRow {
                id: thread.header.id.clone(),
                depth,
                label: Self::label(thread),
                detail: Self::detail(thread, now_ms, scope),
            });
            if let Some(kids) = children.get(thread.header.id.as_str()) {
                stack.extend(kids.iter().rev().map(|k| (*k, depth + 1)));
            }
        }
        rows
    }

    /// The title (`/rename`), else the goal, else the first message, else "Empty thread".
    fn label(thread: &ThreadSummary) -> String {
        let label = thread.label().unwrap_or("Empty thread");
        if thread.header.archived {
            format!("{label} [archived]")
        } else {
            label.to_string()
        }
    }

    /// The status when it is not idle, a rate limit and its reset, `3h ago`, then the scope when it is not `scope`.
    fn detail(thread: &ThreadSummary, now_ms: u64, scope: &str) -> String {
        let status = match thread.status {
            ThreadRunStatus::Working => "working · ",
            ThreadRunStatus::Blocked => "blocked · ",
            ThreadRunStatus::Done => "done · ",
            ThreadRunStatus::Error => "error · ",
            ThreadRunStatus::Idle => "",
        };
        let limit = match &thread.rate_limit {
            Some(RateLimit {
                reset_ms: Some(reset),
                ..
            }) => format!(
                "rate limit, resets in {} · ",
                RateLimit::span(reset.saturating_sub(now_ms))
            ),
            Some(_) => "rate limit · ".to_string(),
            None => String::new(),
        };
        let stalled = thread
            .stalled_secs
            .map(|secs| format!("stalled {} · ", RateLimit::span(secs * 1000)))
            .unwrap_or_default();
        let status = format!("{status}{stalled}{limit}");
        let ago = Self::ago(now_ms, thread.last_ms);
        match thread.scope.as_deref().filter(|s| *s != scope) {
            Some(own) => format!("{status}{ago} · {own}"),
            None => format!("{status}{ago}"),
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
            scheduled: None,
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
        }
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
        let rows = TreeHelpers::rows(&threads, 8 * HOUR, ".");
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
            (rows[0].label.as_str(), rows[0].detail.as_str()),
            ("goal a", "1h ago")
        );
        assert_eq!(rows[5].label, "Named b", "the title wins over the goal");
        assert_eq!(
            rows[4].label, "fix the parser",
            "no goal = the first message"
        );
        assert_eq!(
            rows[4].detail, "2h ago · apps/web",
            "another scope is named"
        );
        assert_eq!(rows[6].label, "Empty thread [archived]", "never the raw id");
        assert_eq!(rows[6].detail, "7h ago");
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
            with("bad", None, HOUR, ThreadRunStatus::Error),
        ];
        let rows = TreeHelpers::rows(&threads, 10 * HOUR, ".");
        let order: Vec<&str> = rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(
            order,
            ["old", "ask", "bad", "fin", "run", "new"],
            "a blocked fork lifts its root"
        );
        assert_eq!(rows[2].detail, "error · 9h ago");
    }

    #[test]
    fn a_rate_limited_thread_shows_when_the_limit_resets() {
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
        let threads = [with(Some(10 * HOUR + 12 * 60_000))];
        let rows = TreeHelpers::rows(&threads, 10 * HOUR, ".");
        assert_eq!(
            rows[0].detail,
            "error · rate limit, resets in 12 min · 1h ago"
        );
        let rows = TreeHelpers::rows(&[with(None)], 10 * HOUR, ".");
        assert_eq!(rows[0].detail, "error · rate limit · 1h ago");
    }

    #[test]
    fn a_stalled_run_shows_how_long_it_has_been_quiet() {
        let stalled = ThreadSummary {
            status: ThreadRunStatus::Working,
            stalled_secs: Some(180),
            ..row("run", None, 9 * HOUR)
        };
        let rows = TreeHelpers::rows(&[stalled], 10 * HOUR, ".");
        assert_eq!(rows[0].detail, "working · stalled 3 min · 1h ago");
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
