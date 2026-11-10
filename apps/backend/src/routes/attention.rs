//! The needs-you queue: `GET /api/agent/attention` and its event stream.
//!
//! The stream looks again when a run on this server starts or ends or a thread is seen,
//! and every [`ATTENTION_TICK`] for changes made by other processes (`connor tui`,
//! `connor chat`).

use std::collections::{BTreeMap, VecDeque};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::get;
use axum::{Json, Router};
use futures_util::Stream;
use tokio::sync::watch;

use super::{RouteHelpers, SharedState};
use crate::agent::{
    AttentionHelpers, AttentionReport, ThreadAttention, ThreadRunStatus, ThreadStore, ThreadSummary,
};
use crate::error::BackendError;

/// The SSE event name of one thread's new attention state; the data is a `ThreadAttention`.
pub(super) const EVENT_ATTENTION_CHANGED: &str = "thread.attention_changed";
/// How often the stream looks again without a signal.
const ATTENTION_TICK: Duration = Duration::from_secs(5);

/// What the attention stream holds between events.
struct Watch {
    state: Arc<SharedState>,
    changes: watch::Receiver<u64>,
    /// The state of each thread at the last look.
    last: BTreeMap<String, ThreadRunStatus>,
    /// Changes found and not sent yet.
    queue: VecDeque<ThreadAttention>,
}

impl RouteHelpers {
    pub(super) fn attention_routes() -> Router<Arc<SharedState>> {
        Router::new()
            .route("/agent/attention", get(Self::agent_attention))
            .route("/agent/attention/events", get(Self::agent_attention_events))
    }

    /// Thread list rows, with `working` for the runs on this server.
    pub(super) fn thread_rows(state: &SharedState) -> Result<Vec<ThreadSummary>, BackendError> {
        let mut rows = ThreadStore::new(&state.workspace_root).summaries()?;
        for row in &mut rows {
            if state.agent_runs.is_running(&row.header.id) {
                row.status = ThreadRunStatus::Working;
            }
        }
        Ok(rows)
    }

    /// `GET /api/agent/attention`: threads that are not idle, blocked first, with counts.
    async fn agent_attention(
        State(state): State<Arc<SharedState>>,
    ) -> Result<Json<AttentionReport>, BackendError> {
        Ok(Json(AttentionHelpers::report(&Self::thread_rows(&state)?)))
    }

    /// `GET /api/agent/attention/events`: one `thread.attention_changed` event each time a
    /// thread's state changes after the client connected. Archived threads are left out.
    pub(super) async fn agent_attention_events(
        State(state): State<Arc<SharedState>>,
    ) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
        let changes = state.agent_runs.attention_changes();
        let last = Self::attention_states(&state);
        let start = Watch {
            state,
            changes,
            last,
            queue: VecDeque::new(),
        };
        let stream = futures_util::stream::unfold(start, Self::next_attention_event);
        Sse::new(stream).keep_alive(KeepAlive::default())
    }

    async fn next_attention_event(mut watch: Watch) -> Option<(Result<Event, Infallible>, Watch)> {
        loop {
            if let Some(change) = watch.queue.pop_front() {
                let data = serde_json::to_string(&change).unwrap_or_default();
                let event = Event::default().event(EVENT_ATTENTION_CHANGED).data(data);
                return Some((Ok(event), watch));
            }
            // A timeout or a signal both mean: look again. A closed channel cannot happen
            // while the state holds the sender; the tick still bounds the wait.
            let _ = tokio::time::timeout(ATTENTION_TICK, watch.changes.changed()).await;
            let rows = Self::thread_rows(&watch.state).unwrap_or_default();
            let (next, changed) = Self::attention_diff(&watch.last, &rows);
            watch.last = next;
            watch.queue.extend(changed);
        }
    }

    fn attention_states(state: &SharedState) -> BTreeMap<String, ThreadRunStatus> {
        let rows = Self::thread_rows(state).unwrap_or_default();
        Self::attention_diff(&BTreeMap::new(), &rows).0
    }

    /// The state of each listed thread, and the threads whose state differs from `last`
    /// (a thread new since `last` counts when it is not idle).
    fn attention_diff(
        last: &BTreeMap<String, ThreadRunStatus>,
        rows: &[ThreadSummary],
    ) -> (BTreeMap<String, ThreadRunStatus>, Vec<ThreadAttention>) {
        let mut next = BTreeMap::new();
        let mut changed = Vec::new();
        for row in rows.iter().filter(|r| !r.header.archived) {
            let before = last.get(&row.header.id).copied();
            if before.unwrap_or(ThreadRunStatus::Idle) != row.status {
                changed.push(AttentionHelpers::attention(row));
            }
            next.insert(row.header.id.clone(), row.status);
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
            },
            preview: None,
            last_ms: 1,
            scope: None,
            status,
        }
    }

    #[test]
    fn a_diff_names_each_thread_whose_state_changed() {
        use ThreadRunStatus as S;
        let last = BTreeMap::from([("a".to_string(), S::Working), ("b".to_string(), S::Idle)]);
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
}
