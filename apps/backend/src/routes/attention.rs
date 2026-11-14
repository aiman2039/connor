//! The needs-you queue: `GET /api/agent/attention` and its event stream.
//!
//! The stream looks again when a run on this server starts or ends or a thread is seen,
//! and every [`ATTENTION_TICK`] for changes made by other processes (`connor tui`,
//! `connor chat`). A run that turns stalled (or goes on after a stall) is a change too,
//! found by the tick.

use std::collections::{BTreeMap, VecDeque};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::response::sse::{Event, Sse};
use axum::routing::get;
use axum::{Json, Router};
use futures_util::Stream;
use tokio::sync::watch;

use super::{RouteHelpers, SharedState};
use crate::agent::{
    AttentionHelpers, AttentionReport, ThreadAttention, ThreadRunStatus, ThreadStore, ThreadSummary,
};
use crate::config::NotifySettings;
use crate::error::BackendError;

/// The SSE event name of one thread's new attention state; the data is a `ThreadAttention`.
pub(super) const EVENT_ATTENTION_CHANGED: &str = "thread.attention_changed";
/// How often the stream looks again without a signal.
const ATTENTION_TICK: Duration = Duration::from_secs(5);

/// What a look keeps of a thread: its state, and whether its run is stalled.
type Look = (ThreadRunStatus, bool);

/// Follows the attention states of the threads: the event stream and the OS notifier.
pub(super) struct Watch {
    state: Arc<SharedState>,
    changes: watch::Receiver<u64>,
    /// The state of each thread at the last look.
    last: BTreeMap<String, Look>,
    /// Changes found and not sent yet.
    queue: VecDeque<ThreadAttention>,
}

impl Watch {
    /// Starts from the states of now: only later changes count.
    pub(super) fn new(state: Arc<SharedState>) -> Self {
        let changes = state.agent_runs.attention_changes();
        let last = RouteHelpers::attention_states(&state);
        Self {
            state,
            changes,
            last,
            queue: VecDeque::new(),
        }
    }

    /// The next thread whose state changed; waits until there is one.
    pub(super) async fn next(&mut self) -> ThreadAttention {
        loop {
            if let Some(change) = self.queue.pop_front() {
                return change;
            }
            // A timeout or a signal both mean: look again. A closed channel cannot happen
            // while the state holds the sender; the tick still bounds the wait.
            let _ = tokio::time::timeout(ATTENTION_TICK, self.changes.changed()).await;
            let rows = RouteHelpers::thread_rows(&self.state).unwrap_or_default();
            let (next, changed) = RouteHelpers::attention_diff(&self.last, &rows);
            self.last = next;
            self.queue.extend(changed);
        }
    }
}

impl RouteHelpers {
    pub(super) fn attention_routes() -> Router<Arc<SharedState>> {
        Router::new()
            .route("/agent/attention", get(Self::agent_attention))
            .route("/agent/attention/events", get(Self::agent_attention_events))
            .route("/agent/notify", get(Self::notify_settings))
    }

    /// `GET /api/agent/notify`: which notifications to send (`CONNOR_NOTIFY`).
    async fn notify_settings() -> Json<NotifySettings> {
        Json(NotifySettings::from_env())
    }

    /// Thread list rows, with `working` for the runs on this server.
    pub(super) fn thread_rows(state: &SharedState) -> Result<Vec<ThreadSummary>, BackendError> {
        let mut rows = ThreadStore::new(&state.workspace_root).summaries()?;
        for row in &mut rows {
            if state.agent_runs.is_running(&row.header.id) {
                // A CLI run waits inside the run for its permission request.
                row.status = match state.agent_runs.cli_asks.approval(&row.header.id) {
                    Some(_) => ThreadRunStatus::Blocked,
                    None => ThreadRunStatus::Working,
                };
                if row.status == ThreadRunStatus::Working {
                    row.stalled_secs = state.agent_runs.stalled_secs(&row.header.id);
                }
                // A live `wait_threads` saves its wait too; it is not interrupted.
                row.interrupted_wait = false;
            }
        }
        crate::agent::ScheduleStore::new(&state.workspace_root).mark_rows(&mut rows);
        Ok(rows)
    }

    /// `GET /api/agent/attention`: threads that are not idle, blocked first, with counts.
    async fn agent_attention(
        State(state): State<Arc<SharedState>>,
    ) -> Result<Json<AttentionReport>, BackendError> {
        Ok(Json(AttentionHelpers::report(&Self::thread_rows(&state)?)))
    }

    /// `GET /api/agent/attention/events`: an `open` comment at once, then one
    /// `thread.attention_changed` event each time a thread's state changes after the client
    /// connected. Archived threads are left out.
    pub(super) async fn agent_attention_events(
        State(state): State<Arc<SharedState>>,
    ) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
        let start = Watch::new(state);
        Self::sse(futures_util::stream::unfold(
            start,
            Self::next_attention_event,
        ))
    }

    async fn next_attention_event(mut watch: Watch) -> Option<(Result<Event, Infallible>, Watch)> {
        let change = watch.next().await;
        let data = serde_json::to_string(&change).unwrap_or_default();
        let event = Event::default().event(EVENT_ATTENTION_CHANGED).data(data);
        Some((Ok(event), watch))
    }

    fn attention_states(state: &SharedState) -> BTreeMap<String, Look> {
        let rows = Self::thread_rows(state).unwrap_or_default();
        Self::attention_diff(&BTreeMap::new(), &rows).0
    }

    /// The state of each listed thread, and the threads whose state (or stalled flag)
    /// differs from `last` (a thread new since `last` counts when it is not idle).
    fn attention_diff(
        last: &BTreeMap<String, Look>,
        rows: &[ThreadSummary],
    ) -> (BTreeMap<String, Look>, Vec<ThreadAttention>) {
        let mut next = BTreeMap::new();
        let mut changed = Vec::new();
        for row in rows.iter().filter(|r| !r.header.archived) {
            let now = (row.status, row.stalled_secs.is_some());
            let before = last
                .get(&row.header.id)
                .copied()
                .unwrap_or((ThreadRunStatus::Idle, false));
            if before != now {
                changed.push(AttentionHelpers::attention(row));
            }
            next.insert(row.header.id.clone(), now);
        }
        (next, changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{ThreadHeader, ThreadOrigin};

    fn row(id: &str, status: ThreadRunStatus) -> ThreadSummary {
        ThreadSummary {
            header: ThreadHeader {
                id: id.into(),
                goal: "g".into(),
                title: None,
                provider: "anthropic".into(),
                model: "m".into(),
                effort: None,
                created_ms: 1,
                origin: ThreadOrigin::Root,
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
    fn a_diff_names_each_thread_whose_state_changed() {
        use ThreadRunStatus as S;
        let last = BTreeMap::from([
            ("a".to_string(), (S::Working, false)),
            ("b".to_string(), (S::Idle, false)),
        ]);
        let mut archived = row("x", S::Blocked);
        archived.header.archived = true;
        let rows = [
            row("a", S::Blocked),
            row("b", S::Idle),
            row("c", S::Done),
            row("d", S::Idle),
            archived,
        ];
        let (next, changed) = RouteHelpers::attention_diff(&last, &rows);
        let ids: Vec<(&str, S)> = changed.iter().map(|c| (c.id.as_str(), c.status)).collect();
        assert_eq!(ids, [("a", S::Blocked), ("c", S::Done)]);
        assert_eq!(next.len(), 4, "archived threads are left out");
        let (_, again) = RouteHelpers::attention_diff(&next, &rows);
        assert!(again.is_empty(), "no change, no event");
    }

    #[test]
    fn a_run_that_stalls_is_a_change_but_its_growing_idle_time_is_not() {
        use ThreadRunStatus as S;
        let working = [row("a", S::Working)];
        let (last, _) = RouteHelpers::attention_diff(&BTreeMap::new(), &working);
        let mut stalled = row("a", S::Working);
        stalled.stalled_secs = Some(130);
        let (last, changed) = RouteHelpers::attention_diff(&last, &[stalled.clone()]);
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].stalled_secs, Some(130));
        stalled.stalled_secs = Some(135);
        let (last, again) = RouteHelpers::attention_diff(&last, &[stalled]);
        assert!(again.is_empty(), "still stalled: no new event");
        let (_, resumed) = RouteHelpers::attention_diff(&last, &working);
        assert_eq!(resumed[0].stalled_secs, None, "events came again");
    }
}
