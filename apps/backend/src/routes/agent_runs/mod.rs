//! Agent runs on this server: each one is a background task that owns its thread until
//! the run ends, so a run outlives the request that started it. Clients follow it on
//! `GET …/events` (or wait on the `POST` that started it) and stop it on `POST …/cancel`.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, Sse};
use futures_util::Stream;
use serde::Serialize;
use tokio::sync::{OwnedMutexGuard, oneshot, watch};

mod cli;
mod plan;
pub(super) mod queue;
pub(super) mod wake;

pub(crate) use cli::CliAsks;
use cli::CliRunTask;

use super::agent::{
    AGENT_MAX_STEPS, AgentInput, AgentRunResponse, AgentStartBody, AgentThreadView,
};
use super::thread_host::ServeThreads;
use super::{RouteHelpers, SharedState};
use crate::agent::{
    AgentError, AgentEvent, AgentRunner, AgentThread, AttachmentStore, ChildEnd, DecideInput,
    NewImage, RunCancel, RunEnd, RunHeartbeat, RunLimits, ThreadHeader, ThreadLock, ThreadQueue,
    ThreadSaver, ThreadStore, WorktreeHelpers,
};
use crate::error::BackendError;
use crate::llm::ModelClient;

/// `GET …/events` tag of a progress event; the data is one `AgentEvent`.
const EVENT_AGENT: &str = "agent";
/// `GET …/events` tag of the last event; see [`LiveRun::finish`].
const EVENT_END: &str = "end";

/// The runs in progress on this server.
pub(crate) struct AgentRuns {
    runs: Mutex<BTreeMap<String, Arc<LiveRun>>>,
    /// Bumped when a thread's attention state may have changed here: a run started or
    /// ended, or a thread was seen. `GET /api/agent/attention/events` waits on it.
    attention: watch::Sender<u64>,
    /// Permission requests that CLI runs wait on.
    pub(crate) cli_asks: CliAsks,
}

impl Default for AgentRuns {
    fn default() -> Self {
        Self {
            runs: Mutex::default(),
            attention: watch::Sender::new(0),
            cli_asks: CliAsks::default(),
        }
    }
}

impl AgentRuns {
    /// Tells the attention streams to look again.
    pub(crate) fn touch(&self) {
        self.attention.send_modify(|version| *version += 1);
    }

    /// Changes each time [`Self::touch`] runs.
    pub(crate) fn attention_changes(&self) -> watch::Receiver<u64> {
        self.attention.subscribe()
    }

    /// Stops the thread's run. `false` when it has none.
    pub(crate) fn cancel(&self, id: &str) -> bool {
        // A CLI run's waiting request is denied, so the agent can end its turn.
        self.cli_asks.drop_ask(id);
        let runs = self.lock();
        runs.get(id).map(|run| run.cancel.cancel()).is_some()
    }

    /// True while the thread has a run on this server.
    pub(crate) fn is_running(&self, id: &str) -> bool {
        self.lock().contains_key(id)
    }

    /// Seconds the thread's run has gone without an event, once it counts as stalled;
    /// `None` without a run or while events come.
    pub(crate) fn stalled_secs(&self, id: &str) -> Option<u64> {
        let live = self.get(id)?;
        let mut log = live.lock();
        if self.cli_asks.approval(id).is_some() {
            log.heartbeat.touch(Instant::now());
            return None;
        }
        log.heartbeat.stalled_secs(Instant::now())
    }

    /// The user answered a waiting request: the wait does not count as a stall.
    fn answered(&self, id: &str) {
        if let Some(live) = self.get(id) {
            live.lock().heartbeat.touch(Instant::now());
        }
    }

    /// Tests: lists a run of `id` that no task drives (no model call, no command), so a
    /// test runs without subprocesses (evidence runs in the agent's sandbox). Returns its
    /// cancel handle; the run stays listed until the test ends.
    #[cfg(test)]
    pub(crate) fn hold(&self, id: &str) -> RunCancel {
        let live = Arc::new(LiveRun::new());
        let cancel = live.cancel.clone();
        self.lock().insert(id.to_string(), live);
        self.touch();
        cancel
    }

    fn get(&self, id: &str) -> Option<Arc<LiveRun>> {
        self.lock().get(id).cloned()
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, Arc<LiveRun>>> {
        self.runs.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A run in progress: its cancel handle, its events so far and how it ended.
struct LiveRun {
    cancel: RunCancel,
    log: Mutex<RunLog>,
    changed: watch::Sender<u64>,
}

struct RunLog {
    events: Vec<AgentEvent>,
    /// The last event's data, set once: `AgentRunResponse` without `events`, or
    /// [`AgentRunFailed`].
    end: Option<String>,
    /// When the run last showed progress (thread lists flag a stalled run).
    heartbeat: RunHeartbeat,
}

impl Default for RunLog {
    fn default() -> Self {
        Self {
            events: Vec::new(),
            end: None,
            heartbeat: RunHeartbeat::new(Instant::now()),
        }
    }
}

/// What [`LiveRun::next`] found at a position of the run.
enum RunItem {
    Event(AgentEvent),
    End(String),
}

impl LiveRun {
    fn new() -> Self {
        Self {
            cancel: RunCancel::new(),
            log: Mutex::new(RunLog::default()),
            changed: watch::Sender::new(0),
        }
    }

    fn lock(&self) -> MutexGuard<'_, RunLog> {
        self.log.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn push(&self, event: AgentEvent) {
        let mut log = self.lock();
        log.heartbeat.note(&event, Instant::now());
        log.events.push(event);
        drop(log);
        self.changed.send_modify(|version| *version += 1);
    }

    fn finish(&self, end: String) {
        self.lock().end.get_or_insert(end);
        self.changed.send_modify(|version| *version += 1);
    }

    /// The run's events for its response, without the pieces of streamed model calls
    /// (the full messages are there).
    fn events(&self) -> Vec<AgentEvent> {
        self.lock()
            .events
            .iter()
            .filter(|event| !event.is_stream_piece())
            .cloned()
            .collect()
    }

    /// The event at position `at`, or the end once every event is read.
    fn next(&self, at: usize) -> Option<RunItem> {
        let log = self.lock();
        match log.events.get(at) {
            Some(event) => Some(RunItem::Event(event.clone())),
            None => log.end.clone().map(RunItem::End),
        }
    }

    /// Waits for the event at position `at`, or the end.
    async fn wait(&self, at: usize) -> RunItem {
        let mut changed = self.changed.subscribe();
        loop {
            if let Some(item) = self.next(at) {
                return item;
            }
            // Fails only when the sender is gone, and `self` holds it.
            let _ = changed.changed().await;
        }
    }
}

/// Lists a run in [`AgentRuns`] until dropped; a run that stops without an end event
/// (the task panicked) still ends for the clients that follow it.
struct RunSlot {
    runs: Arc<AgentRuns>,
    id: String,
    live: Arc<LiveRun>,
}

impl RunSlot {
    fn new(runs: Arc<AgentRuns>, id: &str, live: Arc<LiveRun>) -> Self {
        runs.lock().insert(id.to_string(), Arc::clone(&live));
        runs.touch();
        Self {
            runs,
            id: id.to_string(),
            live,
        }
    }
}

impl Drop for RunSlot {
    fn drop(&mut self) {
        self.live
            .finish(r#"{"error":"the run stopped unexpectedly"}"#.to_string());
        self.runs.lock().remove(&self.id);
        self.runs.touch();
    }
}

/// `POST /api/agent/threads/{id}/start`: the run goes on in the background.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentRunStarted {
    pub running: bool,
    pub thread: AgentThreadView,
}

/// The last `GET …/events` message of a run that failed: why, and the thread as saved.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentRunFailed {
    pub error: String,
    pub thread: AgentThreadView,
}

/// The last `GET …/events` message (event `end`): the run's result without its events
/// (the stream sent them), `{"idle": true}` when no run is in progress, or a failure.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(untagged)]
pub enum AgentRunEnded<'a> {
    Ended(&'a AgentRunResponse),
    Idle { idle: bool },
    Failed(&'a AgentRunFailed),
}

impl AgentRunEnded<'_> {
    fn data(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

/// What [`RouteHelpers::run_task`] needs: everything it owns until the run ends.
struct RunTask {
    state: Arc<SharedState>,
    input: AgentInput,
    root: PathBuf,
    store: ThreadStore,
    header: ThreadHeader,
    thread: AgentThread,
    saved: usize,
    client: Arc<ModelClient>,
    thread_root: PathBuf,
    live: Arc<LiveRun>,
    slot: RunSlot,
    guard: OwnedMutexGuard<()>,
    writer: ThreadLock,
    done: oneshot::Sender<Result<AgentRunResponse, BackendError>>,
}

/// A run started by [`RouteHelpers::launch_run`].
pub(super) struct LaunchedRun {
    /// The thread as the run found it.
    pub(super) thread: AgentThreadView,
    /// The run's result; the sender is dropped if the task panics.
    done: oneshot::Receiver<Result<AgentRunResponse, BackendError>>,
}

impl RouteHelpers {
    /// `POST …/start`: starts the run and answers at once (202). A client that is gone
    /// does not stop the run; `GET …/events` follows it. Refused (409) during a run.
    pub(super) async fn start_agent_run(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentStartBody>,
    ) -> Result<(StatusCode, Json<AgentRunStarted>), BackendError> {
        let input = Self::start_input(body)?;
        Self::check_answer(&state, &id, &input)?;
        if let AgentInput::Decision(decision) = &input
            && state.agent_runs.cli_asks.answer(&id, *decision)
        {
            state.agent_runs.answered(&id);
            let (root, header, thread) = Self::read_thread(&state, &id)?;
            let mut thread = Self::view(&root, &header, &thread);
            thread.running = true;
            return Ok((
                StatusCode::ACCEPTED,
                Json(AgentRunStarted {
                    running: true,
                    thread,
                }),
            ));
        }
        let lock = state.agent_lock(&id).await;
        let Ok(guard) = lock.try_lock_owned() else {
            return Err(Self::run_in_progress(&id));
        };
        let LaunchedRun { thread, done: _ } = Self::launch_run(&state, &id, input, guard)?;
        Ok((
            StatusCode::ACCEPTED,
            Json(AgentRunStarted {
                running: true,
                thread,
            }),
        ))
    }

    /// Starts the run in the background and waits for it to end. The run goes on when
    /// this request is dropped.
    pub(super) async fn run_agent(
        state: &Arc<SharedState>,
        id: &str,
        input: AgentInput,
    ) -> Result<Json<AgentRunResponse>, BackendError> {
        let guard = state.agent_lock(id).await.lock_owned().await;
        let run = Self::launch_run(state, id, input, guard)?;
        match run.done.await {
            Ok(result) => result.map(Json),
            Err(_) => Err(BackendError::Provider {
                reason: "the run stopped unexpectedly".to_string(),
            }),
        }
    }

    /// `GET …/events`: an `open` comment, the run's events as Server-Sent Events, then one
    /// `end` event. A client that sends `Last-Event-ID` continues after that event. Without
    /// a run the stream is one `end` event.
    pub(super) async fn agent_run_events(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        headers: HeaderMap,
    ) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
        let after = headers
            .get("last-event-id")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(0);
        let start = match state.agent_runs.get(&id) {
            Some(live) => Follow::Live(live, after),
            None => match Self::starting_run(&state, &id).await {
                Some(live) => Follow::Live(live, 0),
                None => Follow::Idle,
            },
        };
        Self::sse(futures_util::stream::unfold(start, Self::next_stream_item))
    }

    /// A run that is about to start: its run lock is held but it is not listed yet (a run
    /// that ended hands its lock to the next queued message, #781). Waits up to 2 s.
    async fn starting_run(state: &Arc<SharedState>, id: &str) -> Option<Arc<LiveRun>> {
        let lock = state.agent_lock(id).await;
        for _ in 0..40 {
            if let Some(live) = state.agent_runs.get(id) {
                return Some(live);
            }
            if lock.try_lock().is_ok() {
                return None;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        state.agent_runs.get(id)
    }

    async fn next_stream_item(follow: Follow) -> Option<(Result<Event, Infallible>, Follow)> {
        match follow {
            Follow::Closed => None,
            Follow::Idle => {
                // A client that follows a thread with no run.
                let idle = AgentRunEnded::Idle { idle: true };
                let end = Event::default().event(EVENT_END).data(idle.data());
                Some((Ok(end), Follow::Closed))
            }
            Follow::Live(live, at) => match live.wait(at).await {
                RunItem::Event(event) => {
                    let data = serde_json::to_string(&event).unwrap_or_default();
                    let id = (at + 1).to_string();
                    let event = Event::default().event(EVENT_AGENT).id(id).data(data);
                    Some((Ok(event), Follow::Live(live, at + 1)))
                }
                RunItem::End(data) => {
                    let end = Event::default().event(EVENT_END).data(data);
                    Some((Ok(end), Follow::Closed))
                }
            },
        }
    }

    /// Takes the locks, loads the thread and spawns the run. The guard moves into the
    /// run, which releases it at the end.
    pub(super) fn launch_run(
        state: &Arc<SharedState>,
        id: &str,
        input: AgentInput,
        guard: OwnedMutexGuard<()>,
    ) -> Result<LaunchedRun, BackendError> {
        let root = Self::canonical_root(state)?;
        let store = ThreadStore::new(&root);
        let writer = store.lock(id)?;
        let (header, mut thread, saved) = store.load(id)?;
        let input = Self::with_user_plan(&mut thread, input);
        if Self::is_cli_thread(&header) {
            return Self::launch_cli_run(
                state,
                id,
                input,
                guard,
                (root, store, writer),
                (header, thread, saved),
            );
        }
        let client = Self::thread_client(state, &header)?;
        let thread_root = WorktreeHelpers::thread_root(&root, header.worktree.as_ref())?;
        Self::attach_images(&root, &mut thread, &input)?;
        let live = Arc::new(LiveRun::new());
        thread.cancel = Some(live.cancel.clone());
        let slot = RunSlot::new(Arc::clone(&state.agent_runs), id, Arc::clone(&live));
        let view = Self::view(&root, &header, &thread);
        let (done, finished) = oneshot::channel();
        tokio::spawn(Self::run_task(RunTask {
            state: Arc::clone(state),
            input,
            root,
            store,
            header,
            thread,
            saved,
            client,
            thread_root,
            live,
            slot,
            guard,
            writer,
            done,
        }));
        Ok(LaunchedRun {
            thread: view,
            done: finished,
        })
    }

    /// [`Self::launch_run`] for a thread on a CLI instance: only a message starts a run.
    fn launch_cli_run(
        state: &Arc<SharedState>,
        id: &str,
        input: AgentInput,
        guard: OwnedMutexGuard<()>,
        (root, store, writer): (PathBuf, ThreadStore, ThreadLock),
        (header, thread, saved): (ThreadHeader, AgentThread, usize),
    ) -> Result<LaunchedRun, BackendError> {
        let text = match input {
            AgentInput::Message { text, images } if images.is_empty() => text,
            AgentInput::Message { .. } => {
                return Err(Self::cli_refusal(
                    "images are not sent to a CLI instance yet",
                ));
            }
            AgentInput::Decision(_) => {
                return Err(Self::cli_refusal(
                    "no permission request of the CLI agent is waiting",
                ));
            }
            AgentInput::Answer(_) => {
                return Err(Self::cli_refusal(
                    "a CLI agent asks its questions in its own way",
                ));
            }
            AgentInput::Command(_) => {
                return Err(Self::cli_refusal("`!cmd` does not run on a CLI thread"));
            }
            AgentInput::Compact(_) => {
                return Err(Self::cli_refusal(
                    "the CLI agent keeps its own context; `/compact` does not apply",
                ));
            }
            AgentInput::ResumeWait => {
                return Err(Self::cli_refusal("a CLI instance thread is never a lead"));
            }
        };
        let thread_root = WorktreeHelpers::thread_root(&root, header.worktree.as_ref())?;
        let live = Arc::new(LiveRun::new());
        let slot = RunSlot::new(Arc::clone(&state.agent_runs), id, Arc::clone(&live));
        let view = Self::view(&root, &header, &thread);
        let (done, finished) = oneshot::channel();
        tokio::spawn(Self::cli_run_task(CliRunTask {
            state: Arc::clone(state),
            text,
            root,
            store,
            header,
            thread,
            saved,
            thread_root,
            live,
            slot,
            guard,
            writer,
            done,
        }));
        Ok(LaunchedRun {
            thread: view,
            done: finished,
        })
    }

    fn cli_refusal(reason: &str) -> BackendError {
        BackendError::BadRequest {
            reason: format!("CLI instance thread: {reason}"),
        }
    }

    fn attach_images(
        root: &Path,
        thread: &mut AgentThread,
        input: &AgentInput,
    ) -> Result<(), BackendError> {
        let AgentInput::Message { images, .. } = input else {
            return Ok(());
        };
        if images.is_empty() || thread.pending.is_some() {
            return Ok(());
        }
        let new: Vec<NewImage<'_>> = images
            .iter()
            .map(|(name, bytes)| NewImage {
                name: name.as_deref(),
                bytes,
            })
            .collect();
        AttachmentStore::new(root).attach(thread, &new)?;
        Ok(())
    }

    /// The run itself: runs the input, saves, tells the clients, and only then releases
    /// the thread.
    async fn run_task(task: RunTask) {
        let RunTask {
            state,
            input,
            root,
            store,
            header,
            mut thread,
            saved,
            client,
            thread_root,
            live,
            slot,
            guard,
            writer,
            done,
        } = task;
        let saver = ThreadSaver::new(store, saved);
        let host = ServeThreads::new(Arc::clone(&state));
        let runner = AgentRunner {
            client: &client,
            workspace_root: &thread_root,
            config: &crate::config::HarnessConfig::default(),
            model: &header.model,
            limits: RunLimits {
                max_steps: AGENT_MAX_STEPS,
                ..RunLimits::default()
            },
            saver: Some(&saver),
            threads: Some(&host),
        };
        let calls_model = !matches!(input, AgentInput::Command(_));
        let result = Self::run_input(&runner, &header, &mut thread, input, &live).await;
        if calls_model {
            match &result {
                Ok(_) => state.note_model_call(None),
                Err(AgentError::Llm(err)) => state.note_model_call(Some(err.to_string())),
                Err(_) => {}
            }
        }
        // Save even when the model call failed: the user's message is kept as the unsent tail.
        let saved = saver.save(&mut thread).map_err(BackendError::from);
        let drains = matches!(&result, Ok(end) if ThreadQueue::drains_after(end));
        let ended = ChildEnd::of(&result);
        let response = Self::run_response(&root, &header, &thread, result, saved, &live);
        // The order matters: the run is off the list before a new run can take the lock.
        drop(slot);
        drop(writer);
        // The first queued message starts now with this lock, or the lock is released (#781).
        Self::next_queued(&state, &header.id, drains, guard);
        // A lead's child that ended wakes the lead when the user turned that on (#780).
        Self::wake_lead(&state, &header.id, ended);
        let _ = done.send(response);
    }

    async fn run_input(
        runner: &AgentRunner<'_>,
        header: &ThreadHeader,
        thread: &mut AgentThread,
        input: AgentInput,
        live: &LiveRun,
    ) -> Result<RunEnd, AgentError> {
        match input {
            AgentInput::Message { text, .. } => {
                Box::pin(runner.send(thread, &text, &mut |e| live.push(e))).await
            }
            AgentInput::Decision(decision) => {
                let input = DecideInput {
                    header,
                    thread,
                    decision,
                };
                Box::pin(runner.decide(input, &mut |e| live.push(e))).await
            }
            // The pick waits on the thread; the resumed `ask_user` call returns it.
            AgentInput::Answer(answer) => {
                thread.pending_answer = Some(answer);
                let input = DecideInput {
                    header,
                    thread,
                    decision: crate::agent::Decision::AllowOnce,
                };
                Box::pin(runner.decide(input, &mut |e| live.push(e))).await
            }
            AgentInput::Command(argv) => {
                Box::pin(runner.command(thread, argv, &mut |e| live.push(e))).await
            }
            AgentInput::Compact(focus) => {
                Box::pin(runner.compact(thread, focus.as_deref(), &mut |e| live.push(e)))
                    .await
                    .map(|_| RunEnd::Done(crate::llm::StopReason::EndTurn))
            }
            AgentInput::ResumeWait => {
                Box::pin(runner.resume_wait(thread, &mut |e| live.push(e))).await
            }
        }
    }

    /// Builds the run's result and its `end` event data, and ends the event stream.
    fn run_response(
        root: &Path,
        header: &ThreadHeader,
        thread: &AgentThread,
        result: Result<RunEnd, AgentError>,
        saved: Result<(), BackendError>,
        live: &LiveRun,
    ) -> Result<AgentRunResponse, BackendError> {
        let view = Self::view(root, header, thread);
        let run = result.map_err(BackendError::from).and_then(|end| {
            saved?;
            Ok(end)
        });
        match run {
            Ok(end) => {
                let mut response = AgentRunResponse {
                    end,
                    events: Vec::new(),
                    thread: view,
                };
                live.finish(AgentRunEnded::Ended(&response).data());
                response.events = live.events();
                Ok(response)
            }
            Err(err) => {
                let data = AgentRunFailed {
                    error: err.to_string(),
                    thread: view,
                };
                live.finish(AgentRunEnded::Failed(&data).data());
                Err(err)
            }
        }
    }

    pub(super) fn run_in_progress(id: &str) -> BackendError {
        BackendError::Conflict {
            reason: format!("a run is in progress on thread `{id}`; wait for it, or cancel it"),
        }
    }
}

/// What the event stream does next.
enum Follow {
    /// No run: one `end` event, then the stream closes.
    Idle,
    /// Reading the run from this event position.
    Live(Arc<LiveRun>, usize),
    Closed,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{AgentThread, ThreadOrigin};

    fn header() -> ThreadHeader {
        ThreadHeader {
            title: None,
            id: "t1".to_string(),
            goal: "g".to_string(),
            provider: "anthropic".to_string(),
            model: "m".to_string(),
            effort: None,
            created_ms: 1,
            origin: ThreadOrigin::Root,
            worktree: None,
            archived: false,
            orchestrate: false,
            wake_on_child_done: false,
            prompted_by_call: None,
        }
    }

    #[test]
    fn the_failed_end_event_is_the_old_json_object() {
        let root = Path::new("/nonexistent");
        let thread = AgentThread::new("t1".into(), ".".into(), "g".into());
        let view = || RouteHelpers::view(root, &header(), &thread);
        let typed = serde_json::to_value(AgentRunFailed {
            error: "boom".to_string(),
            thread: view(),
        })
        .unwrap();
        let old = serde_json::json!({ "error": "boom", "thread": view() });
        assert_eq!(typed, old);
    }

    #[test]
    fn the_end_messages_keep_their_json() {
        let root = Path::new("/nonexistent");
        let thread = AgentThread::new("t1".into(), ".".into(), "g".into());
        let view = || RouteHelpers::view(root, &header(), &thread);
        assert_eq!(
            AgentRunEnded::Idle { idle: true }.data(),
            r#"{"idle":true}"#
        );
        let response = AgentRunResponse {
            end: RunEnd::Cancelled,
            events: Vec::new(),
            thread: view(),
        };
        assert_eq!(
            AgentRunEnded::Ended(&response).data(),
            serde_json::to_string(&response).unwrap()
        );
        let failed = AgentRunFailed {
            error: "boom".to_string(),
            thread: view(),
        };
        assert_eq!(
            AgentRunEnded::Failed(&failed).data(),
            serde_json::to_string(&failed).unwrap()
        );
    }
}
