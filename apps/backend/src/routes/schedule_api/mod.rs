//! Scheduled runs on `connor serve` (#784): the schedule routes and the timer that starts
//! due runs. Only this server runs schedules; `connor schedule` and the TUI only edit the
//! file. Each due run is a new thread (goal = the schedule's name, first message = its
//! prompt) that shows in Fleet with the "scheduled" mark.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path as AxumPath, State};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;

use super::agent::{AgentInput, NewAgentThread, RequestedModel};
use super::{RouteHelpers, SharedState};
use crate::agent::{
    AgentRunner, CliStates, Schedule, ScheduleClock, ScheduleError, ScheduleInput, ScheduleStore,
    TickInput,
};
use crate::error::BackendError;

/// How often the server looks for due schedules. A due time is missed only when it is
/// later than `LATE_LIMIT_MS` (2 min), so a 30 s tick never misses one while it runs.
const SCHEDULE_TICK: Duration = Duration::from_secs(30);

/// `POST /api/schedules/{id}/pause`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PauseScheduleBody {
    /// `true` pauses, `false` resumes (the next time counts from now).
    pub paused: bool,
}

impl RouteHelpers {
    pub(super) fn schedule_routes() -> Router<Arc<SharedState>> {
        Router::new()
            .route(
                "/schedules",
                get(Self::list_schedules).post(Self::add_schedule),
            )
            .route(
                "/schedules/{id}",
                put(Self::edit_schedule).delete(Self::delete_schedule),
            )
            .route("/schedules/{id}/pause", post(Self::pause_schedule))
    }

    /// Looks for due schedules every [`SCHEDULE_TICK`] while the server runs. The first
    /// look is at once: a due time missed while the server was down is skipped there.
    pub(super) fn spawn_schedules(state: &Arc<SharedState>) {
        let state = Arc::clone(state);
        tokio::spawn(async move {
            let mut ticks = tokio::time::interval(SCHEDULE_TICK);
            ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticks.tick().await;
                if let Err(err) = Self::schedule_tick(&state, &ScheduleClock::system()).await {
                    tracing::warn!("schedules: {err}");
                }
            }
        });
    }

    /// One look at `clock`: decides the due schedules under the file lock, then starts
    /// each one's thread. Returns the threads started.
    pub(super) async fn schedule_tick(
        state: &Arc<SharedState>,
        clock: &ScheduleClock,
    ) -> Result<Vec<String>, BackendError> {
        let root = Self::canonical_root(state)?;
        let store = ScheduleStore::new(&root);
        let rows = Self::thread_rows(state)?;
        let cost_cap = AgentRunner::cost_cap();
        let due = store
            .update(|book| {
                Ok(book.tick(TickInput {
                    clock,
                    rows: &rows,
                    cost_cap,
                }))
            })
            .map_err(Self::schedule_error)?;
        let mut started = Vec::new();
        for schedule in due {
            let saved = match Self::start_scheduled(state, &schedule).await {
                Ok(thread) => {
                    let saved = store.record_start(&schedule.id, &thread, clock.now_ms);
                    started.push(thread);
                    saved
                }
                Err(err) => {
                    tracing::warn!("schedule `{}` did not start: {err}", schedule.name);
                    store.record_failure(&schedule.id, &err.to_string(), clock.now_ms)
                }
            };
            saved.map_err(Self::schedule_error)?;
        }
        if !started.is_empty() {
            state.agent_runs.touch();
        }
        Ok(started)
    }

    /// A new thread for one due run, its run started in the background. A CLI instance
    /// is refused: it reports no tokens, so the cost cap cannot hold it.
    async fn start_scheduled(
        state: &Arc<SharedState>,
        schedule: &Schedule,
    ) -> Result<String, BackendError> {
        let cli_refused = || {
            BackendError::BadRequest {
            reason: "a scheduled run needs an API model, and this one is a CLI instance (it reports no tokens, so the cost cap cannot hold it); set an API provider on the schedule".to_string(),
        }
        };
        let cli = match schedule.provider.as_deref() {
            Some(provider) => CliStates::instance_of(provider).is_some(),
            None => Self::default_cli()?.is_some(),
        };
        if cli {
            return Err(cli_refused());
        }
        let (_, header, _) = Self::new_agent_thread(
            state,
            NewAgentThread {
                scope: &schedule.scope,
                goal: schedule.name.clone(),
                worktree: None,
                model: RequestedModel {
                    provider: schedule.provider.clone(),
                    model: schedule.model.clone(),
                },
                forge: None,
                orchestrate: false,
            },
        )
        .await?;
        if CliStates::instance_of(&header.provider).is_some() {
            // A fallback moved the new thread to a CLI instance; it does not run.
            return Err(cli_refused());
        }
        let guard = state.agent_lock(&header.id).await.lock_owned().await;
        let input = AgentInput::Message {
            text: schedule.prompt.clone(),
            images: Vec::new(),
        };
        // The run goes on in the background, like a thread the user starts.
        let _run = Self::launch_run(state, &header.id, input, guard)?;
        Ok(header.id)
    }

    fn schedule_error(err: ScheduleError) -> BackendError {
        match err {
            ScheduleError::Invalid { reason } => BackendError::BadRequest { reason },
            ScheduleError::NotFound { key } => BackendError::NotFound {
                item: format!("schedule `{key}`"),
            },
            ScheduleError::Io { path, source } => BackendError::Io { path, source },
            ScheduleError::Corrupt { path, reason } => BackendError::Jsonc { path, reason },
        }
    }

    fn schedule_store(state: &SharedState) -> Result<ScheduleStore, BackendError> {
        Ok(ScheduleStore::new(&Self::canonical_root(state)?))
    }

    /// A provider or model the user names must be one this server can use.
    fn check_schedule_model(
        state: &SharedState,
        input: &ScheduleInput,
    ) -> Result<(), BackendError> {
        let field = |v: &Option<String>| v.clone().filter(|v| !v.trim().is_empty());
        let (provider, model) = (field(&input.provider), field(&input.model));
        if provider.is_none() && model.is_none() {
            return Ok(());
        }
        if provider
            .as_deref()
            .is_some_and(|p| CliStates::instance_of(p).is_some())
        {
            // The store refuses it with the reason.
            return Ok(());
        }
        Self::choose_model(state, RequestedModel { provider, model }, None).map(|_| ())
    }

    /// `GET /api/schedules`: every schedule with its next time, runs and last outcome.
    async fn list_schedules(
        State(state): State<Arc<SharedState>>,
    ) -> Result<Json<Vec<Schedule>>, BackendError> {
        let list = Self::schedule_store(&state)?
            .list()
            .map_err(Self::schedule_error)?;
        Ok(Json(list))
    }

    /// `POST /api/schedules`: adds a schedule (the user's; no agent tool reaches this).
    async fn add_schedule(
        State(state): State<Arc<SharedState>>,
        Json(input): Json<ScheduleInput>,
    ) -> Result<Json<Schedule>, BackendError> {
        Self::check_schedule_model(&state, &input)?;
        let added = Self::schedule_store(&state)?
            .add(&input, &ScheduleClock::system())
            .map_err(Self::schedule_error)?;
        Ok(Json(added))
    }

    /// `PUT /api/schedules/{id}`: replaces its fields; a new timer counts from now.
    async fn edit_schedule(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(input): Json<ScheduleInput>,
    ) -> Result<Json<Schedule>, BackendError> {
        Self::check_schedule_model(&state, &input)?;
        let edited = Self::schedule_store(&state)?
            .edit(&id, &input, &ScheduleClock::system())
            .map_err(Self::schedule_error)?;
        Ok(Json(edited))
    }

    /// `POST /api/schedules/{id}/pause {"paused"}`.
    async fn pause_schedule(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<PauseScheduleBody>,
    ) -> Result<Json<Schedule>, BackendError> {
        let PauseScheduleBody { paused } = body;
        let schedule = Self::schedule_store(&state)?
            .set_paused(&id, paused, &ScheduleClock::system())
            .map_err(Self::schedule_error)?;
        Ok(Json(schedule))
    }

    /// `DELETE /api/schedules/{id}`: its threads stay.
    async fn delete_schedule(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<Schedule>, BackendError> {
        let removed = Self::schedule_store(&state)?
            .remove(&id)
            .map_err(Self::schedule_error)?;
        Ok(Json(removed))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::tests::{call, repo, scripted};
    use super::*;

    #[tokio::test]
    async fn a_due_schedule_starts_a_marked_thread_and_a_missed_one_is_skipped() {
        let root = repo();
        std::fs::create_dir_all(root.join("a")).unwrap();
        let state = SharedState::new(root.to_path_buf(), scripted(&["checked"]));
        let (status, added) = call(
            Arc::clone(&state),
            "POST",
            "/api/schedules",
            Some(json!({"name": "nightly", "scope": "a", "prompt": "check the build", "timer": "every 30m"})),
        )
        .await;
        assert_eq!(status, 200, "{added}");
        let id = added["id"].as_str().unwrap().to_string();
        let next_ms = added["next_ms"].as_u64().unwrap();
        let (status, bad) = call(
            Arc::clone(&state),
            "POST",
            "/api/schedules",
            Some(json!({"name": "x", "scope": "a", "prompt": "p", "timer": "every 1m"})),
        )
        .await;
        assert_eq!(status, 400, "{bad}");

        // Not due yet: nothing starts.
        let clock = |now_ms| ScheduleClock {
            now_ms,
            tz: jiff::tz::TimeZone::UTC,
        };
        let early = RouteHelpers::schedule_tick(&state, &clock(next_ms - 1))
            .await
            .unwrap();
        assert!(early.is_empty());
        let started = RouteHelpers::schedule_tick(&state, &clock(next_ms))
            .await
            .unwrap();
        assert_eq!(started.len(), 1);
        let thread = started[0].clone();
        // The run ends with the scripted reply; the row carries the mark.
        let begun = std::time::Instant::now();
        loop {
            let (_, rows) = call(Arc::clone(&state), "GET", "/api/agent/threads", None).await;
            let row = rows
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["id"] == thread.as_str())
                .cloned()
                .unwrap();
            assert_eq!(row["scheduled"], "nightly");
            assert_eq!(row["goal"], "nightly");
            if row["status"] != "working" {
                break;
            }
            assert!(begun.elapsed() < Duration::from_secs(20));
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let (_, list) = call(Arc::clone(&state), "GET", "/api/schedules", None).await;
        assert_eq!(list[0]["last"]["kind"], "started");
        assert_eq!(list[0]["last"]["thread"], thread.as_str());

        // Down for hours: the due time is skipped, not run late.
        let late = next_ms + 5 * 3_600_000;
        assert!(
            RouteHelpers::schedule_tick(&state, &clock(late))
                .await
                .unwrap()
                .is_empty()
        );
        let (_, list) = call(Arc::clone(&state), "GET", "/api/schedules", None).await;
        assert_eq!(list[0]["last"]["kind"], "skipped");
        assert_eq!(list[0]["missed"], 1);

        let (status, paused) = call(
            Arc::clone(&state),
            "POST",
            &format!("/api/schedules/{id}/pause"),
            Some(json!({"paused": true})),
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(paused["paused"], true);
        let (status, edited) = call(
            Arc::clone(&state),
            "PUT",
            &format!("/api/schedules/{id}"),
            Some(json!({"name": "daily", "scope": ".", "prompt": "p", "timer": "daily 09:00"})),
        )
        .await;
        assert_eq!(status, 200, "{edited}");
        assert_eq!(edited["timer"], "daily 09:00");
        let (status, _) = call(
            Arc::clone(&state),
            "DELETE",
            &format!("/api/schedules/{id}"),
            None,
        )
        .await;
        assert_eq!(status, 200);
        let (status, _) = call(
            Arc::clone(&state),
            "DELETE",
            &format!("/api/schedules/{id}"),
            None,
        )
        .await;
        assert_eq!(status, 404);
    }
}
