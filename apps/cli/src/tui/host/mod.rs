//! `connor tui` hosts a lead thread's children (#657): each child is a saved thread with
//! its own worktree whose run goes on in this process, on the runtime, after the lead's
//! tool call returned. It holds the child's writer lock while it runs, so no other
//! process runs it at the same time.
//!
//! The runs end with the process. Quitting cancels them and waits until they saved, and
//! so do SIGHUP and SIGTERM within a time limit (`ending`); a killed process leaves them as a restart does: the next run answers
//! their open calls "interrupted", and a lead stopped inside `wait_threads` waits for the
//! user's Resume (`/fleet`, `r`). Nothing runs again by itself.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use connor_backend::acp::client::{CliEvent, CliThreadTurn};
use connor_backend::agent::cli_delegate::{
    DELEGATE_WAIT, DelegateServer, ProposedPlan, TurnDelegates,
};
use connor_backend::agent::{
    AgentEvent, AgentRunner, AgentThread, Approval, ChildEnd, CliStates, DecideInput, Decision,
    DeleteInput, HostFuture, LeadWake, ModelFallback, NewQueued, NewWorktree, ProposalHelpers,
    QueueOutcome, QueuedFrom, RunCancel, RunEnd, RunLimits, RunOutcome, SpawnedThread,
    ThreadHeader, ThreadHost, ThreadLifecycle, ThreadLock, ThreadOrigin, ThreadQueue,
    ThreadRunStatus, ThreadSaver, ThreadSpawn, ThreadStore, ThreadSummary, TodoHelpers, TodoItem,
    WorktreeHelpers,
};
use connor_backend::config::{HarnessConfig, LayeredSettings};
use connor_backend::llm::{ApiAccount, ModelPool, ProviderInstances, SystemHost};
use tokio::runtime::Handle;
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use super::swarm::activity::{Doing, WorkerBeat};

/// What a child's run does.
enum ChildJob {
    Send(String),
    Decide(Decision),
}

/// A child run in this process.
struct ChildRun {
    /// The lead that started it.
    lead: String,
    cancel: RunCancel,
    beat: Arc<Mutex<WorkerBeat>>,
}

/// What [`TuiThreads`] needs to run children.
pub struct HostInput {
    pub handle: Handle,
    /// Canonical repo root.
    pub root: PathBuf,
    pub config: Arc<HarnessConfig>,
    pub models: Arc<ModelPool>,
    pub max_steps: usize,
    pub compact_at_tokens: u64,
    /// Give each child its own git worktree (off with `--no-worktree`).
    pub worktree: bool,
}

/// A live CLI permission request of a background child, with its waiting reply.
type Ask = (Approval, oneshot::Sender<Decision>);

/// The state the run tasks share with the host.
struct HostRuns {
    runs: Mutex<HashMap<String, ChildRun>>,
    asks: Mutex<HashMap<String, Ask>>,
    /// The run of the open thread, which the bridge runs.
    open: Mutex<Option<RunCancel>>,
    signal: watch::Sender<u64>,
    /// Connor ends: no run starts any more. Written while `runs` is locked.
    closing: AtomicBool,
    /// Children whose last run could not be saved, and when (ms): the log does not say so.
    unsaved: Mutex<HashMap<String, u64>>,
    /// Leads with wake on child done (#780) whose child ended here: when their wake may
    /// start (the end plus `LeadWake::SETTLE`, so children that end close together join).
    wakes: Mutex<HashMap<String, Instant>>,
}

impl HostRuns {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, ChildRun>> {
        self.runs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn asks(&self) -> MutexGuard<'_, HashMap<String, Ask>> {
        self.asks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn open(&self) -> MutexGuard<'_, Option<RunCancel>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Puts the run of child `id` on the list. Refused once Connor ends: nothing would stop
    /// that run.
    fn begin(&self, id: &str, run: ChildRun) -> Result<(), String> {
        let mut runs = self.lock();
        self.open_for_runs()?;
        runs.insert(id.to_string(), run);
        drop(runs);
        self.unsaved().remove(id);
        self.bump();
        Ok(())
    }

    fn open_for_runs(&self) -> Result<(), String> {
        if self.closing.load(Ordering::SeqCst) {
            return Err("Connor is quitting and starts nothing new".to_string());
        }
        Ok(())
    }

    fn unsaved(&self) -> MutexGuard<'_, HashMap<String, u64>> {
        self.unsaved.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn bump(&self) {
        self.signal.send_modify(|v| *v += 1);
    }

    fn wakes(&self) -> MutexGuard<'_, HashMap<String, Instant>> {
        self.wakes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn hold_ask(&self, id: &str, approval: Approval, reply: oneshot::Sender<Decision>) {
        self.asks().insert(id.to_string(), (approval, reply));
    }

    fn take_ask(&self, id: &str) -> Option<oneshot::Sender<Decision>> {
        self.asks().remove(id).map(|(_, reply)| reply)
    }

    fn drop_ask(&self, id: &str) -> bool {
        self.asks().remove(id).is_some()
    }

    fn approval(&self, id: &str) -> Option<Approval> {
        self.asks().get(id).map(|(approval, _)| approval.clone())
    }
}

/// The open thread's run counts as going on while this lives.
pub struct OpenRun(Arc<HostRuns>);

impl Drop for OpenRun {
    fn drop(&mut self) {
        self.0.open().take();
    }
}

/// The [`ThreadHost`] of `connor tui`.
#[derive(Clone)]
pub struct TuiThreads {
    input: Arc<HostInput>,
    compact_at: Arc<std::sync::atomic::AtomicU64>,
    runs: Arc<HostRuns>,
}

impl TuiThreads {
    pub fn new(input: HostInput) -> Self {
        let compact_at = Arc::new(std::sync::atomic::AtomicU64::new(input.compact_at_tokens));
        Self {
            input: Arc::new(input),
            compact_at,
            runs: Arc::new(HostRuns {
                runs: Mutex::default(),
                asks: Mutex::default(),
                open: Mutex::default(),
                signal: watch::Sender::new(0),
                closing: AtomicBool::new(false),
                unsaved: Mutex::default(),
                wakes: Mutex::default(),
            }),
        }
    }

    /// The context window used by the runs that start next.
    pub fn set_compact_at(&self, tokens: u64) {
        self.compact_at
            .store(tokens, std::sync::atomic::Ordering::Relaxed);
    }

    /// The shared host of one turn's `delegate` and lead tools.
    pub fn host(&self) -> Arc<dyn ThreadHost> {
        Arc::new(self.clone())
    }

    fn store(&self) -> ThreadStore {
        ThreadStore::new(&self.input.root)
    }

    /// `true` while a child runs here.
    pub fn is_running(&self, id: &str) -> bool {
        self.runs.lock().contains_key(id)
    }

    /// Children running here.
    pub fn running(&self) -> usize {
        self.runs.lock().len()
    }

    /// Marks the rows of the children running here `working` (with their stall time),
    /// or `blocked` while a live CLI request waits for the user.
    pub fn mark(&self, rows: &mut [ThreadSummary]) {
        let runs = self.runs.lock();
        let asks = self.runs.asks();
        let unsaved = self.runs.unsaved();
        let now = Instant::now();
        for row in rows {
            if unsaved
                .get(&row.header.id)
                .is_some_and(|at| row.last_ms <= *at)
            {
                row.status = ThreadRunStatus::Error;
                row.ended = Some(RunOutcome::Failed);
            }
            if let Some(run) = runs.get(&row.header.id) {
                row.interrupted_wait = false;
                if asks.contains_key(&row.header.id) {
                    row.status = ThreadRunStatus::Blocked;
                    row.stalled_secs = None;
                } else {
                    row.status = ThreadRunStatus::Working;
                    row.stalled_secs = run.beat.lock().ok().and_then(|beat| beat.stalled_secs(now));
                }
            }
        }
    }

    /// What each child that runs here does now.
    pub fn doing(&self) -> HashMap<String, Doing> {
        let runs = self.runs.lock();
        runs.iter()
            .filter_map(|(id, run)| Some((id.clone(), run.beat.lock().ok()?.doing())))
            .collect()
    }

    /// The user's message to the child `id`, which is not open here. A run that goes on, or
    /// a request that waits, keeps it in the child's queue; else a run starts with it.
    pub fn message(&self, id: &str, text: &str) -> Result<QueueOutcome, String> {
        self.runs.open_for_runs()?;
        let store = self.store();
        let header = store.header(id).map_err(|err| err.to_string())?;
        // Held until the message is in: a run that ends now takes it or is off the list.
        let queue = ThreadQueue::open(&store);
        let mut lock = None;
        if !self.is_running(id) {
            let free = store.lock(id).map_err(|err| err.to_string())?;
            let (_, thread, _) = store.load(id).map_err(|err| err.to_string())?;
            lock = thread.pending.is_none().then_some(free);
        }
        let Some(lock) = lock else {
            queue
                .push(id, NewQueued::new(text, QueuedFrom::User))
                .map_err(|err| err.to_string())?;
            let position = queue.items(id).map_err(|err| err.to_string())?.len();
            return Ok(QueueOutcome::Queued { position });
        };
        drop(queue);
        self.launch(lock, header, ChildJob::Send(text.to_string()))?;
        Ok(QueueOutcome::Started)
    }

    /// The live CLI request of a background child, if it waits for the user.
    pub fn approval(&self, id: &str) -> Option<Approval> {
        self.runs.approval(id)
    }

    /// Fleet's "Stop children": cancels the runs here of `lead`'s children. Blocked
    /// children keep their requests. Returns how many it stopped.
    pub fn stop_children(&self, lead: &str) -> usize {
        let runs = self.runs.lock();
        let asks = self.runs.asks();
        let mut stopped = 0;
        for (id, run) in runs.iter() {
            if run.lead != lead || asks.contains_key(id) {
                continue;
            }
            run.cancel.cancel();
            stopped += 1;
        }
        stopped
    }

    /// Quitting: no run starts from now on, and every child run here is cancelled (each saves when it stops). A CLI turn that
    /// waits for the user's answer is denied, so its agent can end the turn.
    pub fn stop_all(&self) {
        let runs = self.runs.lock();
        self.runs.closing.store(true, Ordering::SeqCst);
        for (id, run) in runs.iter() {
            drop(self.runs.take_ask(id));
            run.cancel.cancel();
        }
    }

    /// The bridge starts the open thread's run, which `cancel` stops; it holds the result
    /// until the run saved.
    pub fn hold_open(&self, cancel: RunCancel) -> OpenRun {
        *self.runs.open() = Some(cancel);
        OpenRun(Arc::clone(&self.runs))
    }

    /// A signal ends the process: cancels the open thread's run and every child's.
    pub fn stop_everything(&self) {
        if let Some(cancel) = &*self.runs.open() {
            cancel.cancel();
        }
        self.stop_all();
    }

    /// No run is left to save, neither the open thread's nor a child's.
    pub fn idle(&self) -> bool {
        self.runs.open().is_none() && self.running() == 0
    }

    /// The user's answer to a blocked child's request (Fleet `a`, `d`): a CLI turn that
    /// waits inside its run goes on, else the saved paused run goes on, in the background.
    pub fn decide(&self, id: &str, decision: Decision) -> Result<(), String> {
        if let Some(reply) = self.runs.take_ask(id) {
            if reply.send(decision).is_err() {
                self.runs.bump();
                return Err(format!("thread {id} no longer waits for a decision"));
            }
            if let Some(run) = self.runs.lock().get(id)
                && let Ok(mut beat) = run.beat.lock()
            {
                beat.touch(Instant::now());
            }
            self.runs.bump();
            return Ok(());
        }
        let store = self.store();
        let lock = store.lock(id).map_err(|err| err.to_string())?;
        let (header, thread, _) = store.load(id).map_err(|err| err.to_string())?;
        if thread.pending.is_none() {
            return Err(format!("thread {id} does not wait for a decision"));
        }
        self.launch(lock, header, ChildJob::Decide(decision))
    }

    /// Starts the run of the saved child `header.id` (its lock is `lock`).
    fn launch(&self, lock: ThreadLock, header: ThreadHeader, job: ChildJob) -> Result<(), String> {
        let lead = header
            .origin
            .parent()
            .ok_or("only a lead's child runs here")?
            .to_string();
        if CliStates::instance_of(&header.provider).is_some() {
            return self.launch_cli(lock, header, lead, job);
        }
        let account = ApiAccount::parse(&header.provider)
            .ok_or_else(|| format!("unknown provider `{}`", header.provider))?;
        let client = self
            .input
            .models
            .account_client(&account, header.effort.as_deref())
            .map_err(|err| err.to_string())?;
        let thread_root = WorktreeHelpers::thread_root(&self.input.root, header.worktree.as_ref())
            .map_err(|err| err.to_string())?;
        let (_, mut thread, saved) = self
            .store()
            .load(&header.id)
            .map_err(|err| err.to_string())?;
        let cancel = RunCancel::new();
        thread.cancel = Some(cancel.clone());
        let beat = Arc::new(Mutex::new(WorkerBeat::new(Instant::now())));
        self.runs.begin(
            &header.id,
            ChildRun {
                lead,
                cancel: cancel.clone(),
                beat: Arc::clone(&beat),
            },
        )?;
        let runs = Arc::clone(&self.runs);
        let task_id = header.id.clone();
        let task_beat = Arc::clone(&beat);
        let root = self.input.root.clone();
        let config = Arc::clone(&self.input.config);
        let limits = RunLimits {
            // Child runs use the same prompt policy as the TUI test driver.
            #[cfg(test)]
            permissions: connor_backend::agent::PermissionMode::Ask,
            max_steps: self.input.max_steps,
            compact_at_tokens: self.compact_at.load(std::sync::atomic::Ordering::Relaxed),
            ..RunLimits::default()
        };
        let task = self.input.handle.spawn(async move {
            let saver = ThreadSaver::new(ThreadStore::new(&root), saved).steered();
            // A child is never a lead (depth 1): it gets no host.
            let runner = AgentRunner {
                client: &client,
                workspace_root: &thread_root,
                config: &config,
                model: &header.model,
                limits,
                saver: Some(&saver),
                threads: None,
            };
            let mut on_event = move |event: AgentEvent| {
                if let Ok(mut beat) = beat.lock() {
                    beat.note(&event, Instant::now());
                }
            };
            let mut job = job;
            let mut lock = lock;
            let mut ended;
            loop {
                // The thread keeps how its run ended; the error itself shows when it opens.
                let end = match job {
                    ChildJob::Send(text) => {
                        Box::pin(runner.send(&mut thread, &text, &mut on_event)).await
                    }
                    ChildJob::Decide(decision) => {
                        let input = DecideInput {
                            header: &header,
                            thread: &mut thread,
                            decision,
                        };
                        Box::pin(runner.decide(input, &mut on_event)).await
                    }
                };
                let end =
                    Self::save_end(&saver, &mut thread, end.map_err(|e| e.to_string()), &runs);
                let drains = Self::drains(&end, &cancel);
                ended = ChildEnd::of(&end);
                match Self::next_queued(&root, &mut thread, drains, lock, &runs) {
                    Some((next, text)) => {
                        lock = next;
                        job = ChildJob::Send(text);
                    }
                    None => break,
                }
            }
            Self::child_ended(&root, &header.id, ended, &runs).await;
            runs.bump();
        });
        self.watch(task_id, task_beat, task);
        Ok(())
    }

    /// Starts one turn of a CLI child (`cli:<id>`) in the background: its per-turn MCP
    /// server offers `delegate`, `propose_plan` and `todo`, and its permission requests
    /// wait as live asks that Fleet shows and answers.
    fn launch_cli(
        &self,
        mut lock: ThreadLock,
        header: ThreadHeader,
        lead: String,
        job: ChildJob,
    ) -> Result<(), String> {
        let ChildJob::Send(mut text) = job else {
            return Err(format!(
                "thread `{}` is a CLI thread and does not wait for a saved decision",
                header.id
            ));
        };
        let thread_root = WorktreeHelpers::thread_root(&self.input.root, header.worktree.as_ref())
            .map_err(|err| err.to_string())?;
        let (_, mut thread, saved) = self
            .store()
            .load(&header.id)
            .map_err(|err| err.to_string())?;
        let cancel = RunCancel::new();
        thread.cancel = Some(cancel.clone());
        let beat = Arc::new(Mutex::new(WorkerBeat::new(Instant::now())));
        self.runs.begin(
            &header.id,
            ChildRun {
                lead,
                cancel: cancel.clone(),
                beat: Arc::clone(&beat),
            },
        )?;
        let task_id = header.id.clone();
        let task_beat = Arc::clone(&beat);
        let host = self.host();
        let runs = Arc::clone(&self.runs);
        let root = self.input.root.clone();
        let task = self.input.handle.spawn(async move {
            let id = header.id.clone();
            let saver = ThreadSaver::new(ThreadStore::new(&root), saved);
            let mut ended: Option<ChildEnd>;
            loop {
                // A restart cut `delegate` calls of the last turn short: the agent hears it first.
                if let Some(note) = TurnDelegates::interrupted_note(&root, &id) {
                    thread.handoff_seed = Some(match thread.handoff_seed.take() {
                        Some(seed) => format!("{seed}\n\n{note}"),
                        None => note,
                    });
                }
                let proposed: Arc<Mutex<Option<ProposedPlan>>> = Arc::default();
                let listed: Arc<Mutex<Option<Vec<TodoItem>>>> = Arc::default();
                let plan = thread.plan;
                let delegates = TurnDelegates {
                    host: Arc::clone(&host),
                    main_root: root.clone(),
                    thread_root: thread_root.clone(),
                    parent_id: id.clone(),
                    parent_scope: thread.scope.clone(),
                    cancel: cancel.clone(),
                    wait_limit: DELEGATE_WAIT,
                    calls: Mutex::default(),
                    ended: Notify::new(),
                    lead: header.origin == ThreadOrigin::Root && header.orchestrate,
                    plan,
                    proposal: Arc::clone(&proposed),
                    todos: Arc::clone(&listed),
                };
                let server = match DelegateServer::start(delegates).await {
                    Ok(server) => Some(server),
                    Err(err) => {
                        let notice = AgentEvent::Notice {
                            text: format!(
                                "The delegate MCP server did not start: {err}. `delegate`, lead tools, `propose_plan` and `todo` are not available."
                            ),
                        };
                        thread.note(&notice);
                        None
                    }
                };
                if let Ok(mut beat) = beat.lock() {
                    beat.next_turn(Instant::now());
                }
                let (events_tx, mut events_rx) = mpsc::unbounded_channel();
                let notices: Arc<Mutex<Vec<AgentEvent>>> = Arc::default();
                let turn = CliThreadTurn {
                    workspace_root: &root,
                    thread_root: &thread_root,
                    header: &header,
                    thread: &mut thread,
                    text: &text,
                    cancel: Some(&cancel),
                    host: &SystemHost,
                    mcp: server.as_ref().map(|s| &s.mcp),
                    // The user's messages reach the child during a tool call, and the turn
                    // stays open while a command it moved to the background runs.
                    background: true,
                }
                .run(events_tx);
                let forward = {
                    let runs = Arc::clone(&runs);
                    let id = id.clone();
                    let beat = Arc::clone(&beat);
                    let notices = Arc::clone(&notices);
                    let listed = Arc::clone(&listed);
                    async move {
                        while let Some(event) = events_rx.recv().await {
                            match event {
                                CliEvent::Agent(event) => {
                                    if matches!(event, AgentEvent::Notice { .. })
                                        && let Ok(mut saved) = notices.lock()
                                    {
                                        saved.push(event.clone());
                                    }
                                    if let Ok(mut beat) = beat.lock() {
                                        beat.note(&event, Instant::now());
                                        // The `todo` tool of Connor's MCP server.
                                        if let Ok(Some(items)) = listed.lock().as_deref() {
                                            beat.list(items);
                                        }
                                    }
                                }
                                CliEvent::Ask { ask, reply } => {
                                    let approval = ask.approval();
                                    runs.hold_ask(&id, approval, reply);
                                    if let Ok(mut beat) = beat.lock() {
                                        beat.touch(Instant::now());
                                    }
                                    runs.bump();
                                }
                                CliEvent::State(_) => {}
                            }
                        }
                    }
                };
                let (end, ()) = tokio::join!(turn, forward);
                drop(server);
                if runs.drop_ask(&id) {
                    runs.bump();
                }
                let proposed = proposed
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                if let Some(ProposedPlan(proposal)) = proposed {
                    let proposal =
                        ProposalHelpers::keep_positions(proposal, thread.proposal.as_ref());
                    thread.proposal.clone_from(&proposal);
                }
                // The turn ended: no item stays `in_progress`.
                let listed = listed.lock().unwrap_or_else(PoisonError::into_inner).take();
                if let Some(items) = listed {
                    thread.todos.clone_from(&items);
                }
                TodoHelpers::rest(&mut thread.todos);
                if let Ok(mut saved) = notices.lock() {
                    for event in saved.drain(..) {
                        thread.note(&event);
                    }
                }
                let result: Result<RunEnd, String> = match end {
                    Ok(end) => Ok(if end.cancelled {
                        RunEnd::Cancelled
                    } else {
                        RunEnd::Done(end.stop)
                    }),
                    Err(err) => {
                        let notice = AgentEvent::Notice {
                            text: format!("error: {err}"),
                        };
                        thread.note(&notice);
                        Err(err.to_string())
                    }
                };
                let result = Self::save_end(&saver, &mut thread, result, &runs);
                let drains = Self::drains(&result, &cancel);
                ended = ChildEnd::of(&result);
                match Self::next_queued(&root, &mut thread, drains, lock, &runs) {
                    Some((next, next_text)) => {
                        lock = next;
                        text = next_text;
                    }
                    None => break,
                }
            }
            Self::child_ended(&root, &id, ended, &runs).await;
            runs.bump();
        });
        self.watch(task_id, task_beat, task);
        Ok(())
    }

    /// Ends the run of child `id` when its task panics; else the child would show as
    /// working for ever. `beat` tells this run from a later one of the same child.
    fn watch(&self, id: String, beat: Arc<Mutex<WorkerBeat>>, task: JoinHandle<()>) {
        let runs = Arc::clone(&self.runs);
        let root = self.input.root.clone();
        self.input.handle.spawn(async move {
            let Some(panic) = task.await.err().and_then(|err| err.try_into_panic().ok()) else {
                return;
            };
            let text = panic
                .downcast_ref::<&str>()
                .map(ToString::to_string)
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "a panic without a message".to_string());
            let reason = format!("the run stopped because of a fault in Connor: {text}");
            if Self::close_crashed(&root, &id, &beat, &reason, &runs) {
                Self::child_ended(&root, &id, Some(ChildEnd::Error(reason)), &runs).await;
                runs.bump();
            }
        });
    }

    /// Saves the crashed run's end and takes the run off the list. `false` when it is off
    /// the list already. The panic freed the run's lock, so a new run may have started: it
    /// keeps its entry.
    fn close_crashed(
        root: &std::path::Path,
        id: &str,
        beat: &Arc<Mutex<WorkerBeat>>,
        reason: &str,
        runs: &HostRuns,
    ) -> bool {
        let store = ThreadStore::new(root);
        // Held until the run is off the list: no new run starts in between.
        let lock = store.lock(id);
        let ours = |map: &HashMap<String, ChildRun>| {
            map.get(id).is_some_and(|run| Arc::ptr_eq(&run.beat, beat))
        };
        if !ours(&runs.lock()) {
            return false;
        }
        // When this fails, the list still shows an error: the log has a run without an end.
        if lock.is_ok()
            && let Ok((_, mut thread, saved)) = store.load(id)
        {
            // A queue file that cannot be read stays as it is: nothing of it is lost.
            let _ = ThreadQueue::open(&store).settle(&mut thread);
            if thread.close_crashed(reason).is_ok() {
                let _ = store.save(&mut thread, saved);
            }
        }
        let mut map = runs.lock();
        if !ours(&map) {
            return false;
        }
        map.remove(id);
        drop(map);
        runs.drop_ask(id);
        true
    }

    /// Saves the thread of a run that ended so. A save that fails is the end of the run: an
    /// error, so the queue is kept and the lead hears of it.
    fn save_end(
        saver: &ThreadSaver,
        thread: &mut AgentThread,
        end: Result<RunEnd, String>,
        runs: &HostRuns,
    ) -> Result<RunEnd, String> {
        let Err(err) = saver.save(thread) else {
            return end;
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        runs.unsaved().insert(thread.id.clone(), now);
        Err(format!("cannot save the thread: {err}"))
    }

    /// True when the next queued message may start after a run that ended so: every end
    /// but a pause for an approval, a stop of the user and an error (the next message would
    /// fail too; the kept queue shows when the child opens). Not once the user stopped the
    /// child: a stop that comes as the run ends would else cancel the next message.
    fn drains<E>(end: &Result<RunEnd, E>, cancel: &RunCancel) -> bool {
        !cancel.is_cancelled() && end.as_ref().is_ok_and(ThreadQueue::drains_after)
    }

    /// Is the wake of lead `lead` due (#780)? A child of it ended here at least
    /// `LeadWake::SETTLE` ago and the controller has not woken it since.
    pub fn wake_due(&self, lead: &str) -> bool {
        self.runs
            .wakes()
            .get(lead)
            .is_some_and(|at| Instant::now() >= *at)
    }

    /// The controller handled the due wake of `lead`.
    pub fn woke(&self, lead: &str) {
        self.runs.wakes().remove(lead);
    }

    /// The child `id` ended (#780): its note goes to its lead's queue when the lead has
    /// wake on child done, and the lead's wake is due after `LeadWake::SETTLE` (the
    /// signal changes then, so the controller looks).
    async fn child_ended(
        root: &std::path::Path,
        id: &str,
        ended: Option<ChildEnd>,
        runs: &HostRuns,
    ) {
        let Some(end) = ended else {
            return;
        };
        let Ok(Some(lead)) = LeadWake::child_ended(&ThreadStore::new(root), id, &end) else {
            return;
        };
        runs.wakes()
            .entry(lead)
            .or_insert_with(|| Instant::now() + LeadWake::SETTLE);
        // Lists show the end now; the bump after the wait wakes the lead.
        runs.bump();
        tokio::time::sleep(LeadWake::SETTLE).await;
    }

    /// The end of a child's run (#781): a run that `drains` goes on with the first queued
    /// message (returns the lock and its text); else the child leaves the list and its
    /// lock ends while the queue is held, so a message queued now starts a new run.
    fn next_queued(
        root: &std::path::Path,
        thread: &mut AgentThread,
        drains: bool,
        lock: ThreadLock,
        runs: &HostRuns,
    ) -> Option<(ThreadLock, String)> {
        let store = ThreadStore::new(root);
        let queue = ThreadQueue::open(&store);
        // The file keeps the message that starts until the run saved the thread with it.
        let next = queue
            .settle(thread)
            .and_then(|()| {
                // A lead's wake notes wait for the user after too many in a row.
                if drains && !queue.wakes_spent(&thread.id)? {
                    queue.start_first(thread)
                } else {
                    Ok(None)
                }
            })
            // A queue file that cannot be read stays as it is, and its thread says so when
            // it is open.
            .unwrap_or_default();
        let id = thread.id.as_str();
        let Some(item) = next else {
            // Off the list before the lock ends, so a new run never sees both.
            runs.lock().remove(id);
            drop(lock);
            return None;
        };
        drop(queue);
        if let Some(call) = item.call
            && let Ok(header) = store.header(id)
        {
            let _ = store.set_header(&ThreadHeader {
                prompted_by_call: Some(call),
                ..header
            });
        }
        Some((lock, item.text))
    }

    /// A CLI instance choice (`cli:<id>`): its `(provider, model)` when it can start, or
    /// why not; `None` for any other provider.
    fn cli_choice(provider: Option<&str>) -> Option<Result<(String, String), String>> {
        let raw = provider?.trim();
        let instance = CliStates::instance_of(raw)?;
        if let Some(reason) = LayeredSettings::model_conflict(Some(raw), None, None) {
            return Some(Err(reason));
        }
        let instances = ProviderInstances::load().map_err(|err| err.to_string());
        Some(
            instances
                .and_then(|instances| ModelFallback::cli_thread(&instances, instance, &SystemHost)),
        )
    }

    /// The child's provider and model: the lead's unless the call named others. A CLI
    /// provider (`cli:<id>`) runs on the instance's own model; API choices obey the
    /// managed locks and need a key.
    fn choose_model(&self, spawn: &mut ThreadSpawn) -> Result<(), String> {
        let header = &mut spawn.header;
        if let Some(model) = spawn.model.take() {
            let lead_cli = CliStates::instance_of(&header.provider).is_some();
            let provider = model
                .provider
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty());
            let model = model
                .model
                .map(|m| m.trim().to_string())
                .filter(|m| !m.is_empty());
            if let Some(provider) = provider {
                if let Some(cli) = Self::cli_choice(Some(&provider)) {
                    (header.provider, header.model) = cli?;
                } else {
                    if let Some(reason) =
                        LayeredSettings::model_conflict(Some(&provider), model.as_deref(), None)
                    {
                        return Err(reason);
                    }
                    let lead = ApiAccount::parse(&header.provider);
                    let account = ApiAccount::parse(&provider)
                        .ok_or_else(|| format!("unknown provider `{provider}`"))?;
                    header.model = match model {
                        Some(model) => model,
                        None if lead.as_ref() == Some(&account) => header.model.clone(),
                        None => account
                            .provider
                            .curated_models()
                            .first()
                            .map_or_default(|m| (*m).to_string()),
                    };
                    header.provider = account.label();
                }
            } else if let Some(model) = model
                && !lead_cli
            {
                if let Some(reason) = LayeredSettings::model_conflict(None, Some(&model), None) {
                    return Err(reason);
                }
                header.model = model;
            }
        }
        if CliStates::instance_of(&header.provider).is_some() {
            if let Some(result) = Self::cli_choice(Some(&header.provider)) {
                result?;
            }
            return Ok(());
        }
        let account = ApiAccount::parse(&header.provider)
            .ok_or_else(|| format!("unknown provider `{}`", header.provider))?;
        self.input
            .models
            .require_account_key(&account)
            .map_err(|err| err.to_string())
    }

    async fn start(&self, mut spawn: ThreadSpawn) -> Result<SpawnedThread, String> {
        self.runs.open_for_runs()?;
        self.choose_model(&mut spawn)?;
        let ThreadSpawn {
            mut header,
            thread,
            prompt,
            from_branch,
            ..
        } = spawn;
        if self.input.worktree && matches!(header.origin, ThreadOrigin::Spawned { .. }) {
            let (root, id) = (self.input.root.clone(), header.id.clone());
            header.worktree = tokio::task::spawn_blocking(move || {
                WorktreeHelpers::create(NewWorktree {
                    root: &root,
                    thread_id: &id,
                    from: from_branch.as_deref(),
                })
            })
            .await
            .map_err(|err| err.to_string())?
            .map_err(|err| err.to_string())?;
        }
        let store = self.store();
        store
            .create(&header, &thread)
            .map_err(|err| err.to_string())?;
        let lock = store.lock(&header.id).map_err(|err| err.to_string())?;
        let spawned = SpawnedThread {
            id: header.id.clone(),
            branch: header.worktree.as_ref().map(|wt| wt.branch.clone()),
            model: format!("{}/{}", header.provider, header.model),
        };
        if let Err(mut reason) = self.launch(lock, header, ChildJob::Send(prompt)) {
            // Connor quit meanwhile: a thread without a run would count as started.
            if self.runs.open_for_runs().is_err()
                && let Err(err) = ThreadLifecycle::delete(DeleteInput {
                    root: &self.input.root,
                    id: &spawned.id,
                    force: true,
                })
            {
                reason = format!("{reason}; the unused thread {} is left: {err}", spawned.id);
            }
            return Err(reason);
        }
        Ok(spawned)
    }

    fn follow_up(&self, id: &str, call: &str, prompt: String) -> Result<(), String> {
        self.runs.open_for_runs()?;
        let store = self.store();
        // A run that started since the lead looked (here, the user, another process) keeps it.
        let lock = store
            .lock(id)
            .map_err(|_| format!("thread `{id}` runs or is open elsewhere; call `wait_threads`"))?;
        let header = store.header(id).map_err(|err| err.to_string())?;
        // Saved before the run starts, so a replay of the call is seen.
        let header = ThreadHeader {
            prompted_by_call: Some(call.to_string()),
            ..header
        };
        store.set_header(&header).map_err(|err| err.to_string())?;
        self.launch(lock, header, ChildJob::Send(prompt))
    }
}

impl TuiThreads {
    /// A lead's prompt for a busy child (#781): queued, or started at once when the child
    /// has no run anywhere, nothing queued and no request waiting for the user.
    fn enqueue(&self, id: &str, call: &str, prompt: String) -> Result<QueueOutcome, String> {
        self.runs.open_for_runs()?;
        let store = self.store();
        let header = store.header(id).map_err(|err| err.to_string())?;
        let new = NewQueued {
            lead: header.origin.parent().map(str::to_string),
            call: Some(call.to_string()),
            ..NewQueued::new(prompt, QueuedFrom::Lead)
        };
        let queue = ThreadQueue::open(&store);
        if let Ok(lock) = store.lock(id)
            && queue.items(id).is_ok_and(|items| items.is_empty())
            && store
                .load(id)
                .is_ok_and(|(_, thread, _)| thread.pending.is_none())
        {
            drop(queue);
            let header = ThreadHeader {
                prompted_by_call: Some(call.to_string()),
                ..header
            };
            store.set_header(&header).map_err(|err| err.to_string())?;
            self.launch(lock, header, ChildJob::Send(new.text))?;
            return Ok(QueueOutcome::Started);
        }
        queue.push(id, new).map_err(|err| err.to_string())?;
        let position = queue.items(id).map_err(|err| err.to_string())?.len();
        Ok(QueueOutcome::Queued { position })
    }
}

impl ThreadHost for TuiThreads {
    fn spawn(&self, spawn: ThreadSpawn) -> HostFuture<'_, Result<SpawnedThread, String>> {
        Box::pin(self.start(spawn))
    }

    fn prompt(&self, id: &str, call: &str, prompt: String) -> HostFuture<'_, Result<(), String>> {
        let result = self.follow_up(id, call, prompt);
        Box::pin(async move { result })
    }

    fn cancel(&self, id: &str) -> bool {
        let runs = self.runs.lock();
        // A CLI turn's waiting request is denied, so the agent can end its turn.
        drop(self.runs.take_ask(id));
        runs.get(id).map(|run| run.cancel.cancel()).is_some()
    }

    fn queue(
        &self,
        id: &str,
        call: &str,
        prompt: String,
    ) -> HostFuture<'_, Result<QueueOutcome, String>> {
        let result = self.enqueue(id, call, prompt);
        Box::pin(async move { result })
    }

    fn rows(&self) -> Result<Vec<ThreadSummary>, String> {
        let mut rows = self.store().summaries().map_err(|err| err.to_string())?;
        self.mark(&mut rows);
        Ok(rows)
    }

    fn changes(&self) -> watch::Receiver<u64> {
        self.runs.signal.subscribe()
    }
    fn pool(&self) -> Option<&ModelPool> {
        Some(&self.input.models)
    }

    fn runs_cli(&self) -> bool {
        true
    }

    fn pending_approval(&self, id: &str) -> Option<Approval> {
        self.approval(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use connor_backend::agent::{ThreadHeader, ThreadOrigin, ThreadSummary};

    /// Keep the repo as long as the host: without it, saves go to the user's `~/.connor`.
    fn host() -> (connor_backend::scope::TestRepo, TuiThreads) {
        let root = connor_backend::scope::TestRepo::new("tui-host").canonical();
        let host = TuiThreads::new(HostInput {
            handle: tokio::runtime::Handle::current(),
            root: root.to_path_buf(),
            config: Arc::new(HarnessConfig::default()),
            models: Arc::new(ModelPool::offline()),
            max_steps: 5,
            compact_at_tokens: 0,
            worktree: false,
        });
        (root, host)
    }

    fn row(id: &str, origin: ThreadOrigin) -> ThreadSummary {
        ThreadSummary {
            header: ThreadHeader {
                id: id.to_string(),
                goal: "g".to_string(),
                title: None,
                provider: "cli:fake".to_string(),
                model: "m".to_string(),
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
            last_ms: 1,
            scope: Some("a".to_string()),
            status: ThreadRunStatus::Working,
            usage: Default::default(),
            cost: Default::default(),
            speed: Default::default(),
            ended: None,
            rate_limit: None,
            stalled_secs: None,
            interrupted_wait: false,
        }
    }

    #[tokio::test]
    async fn live_asks_mark_a_child_blocked_and_answer_once() {
        let (_repo, host) = host();
        assert!(host.runs_cli());
        host.runs.lock().insert(
            "kid".to_string(),
            ChildRun {
                lead: "lead".to_string(),
                cancel: RunCancel::new(),
                beat: Arc::new(Mutex::new(WorkerBeat::new(Instant::now()))),
            },
        );
        let (reply, mut answer) = oneshot::channel();
        host.runs.hold_ask(
            "kid",
            Approval::Command {
                argv: vec!["git".to_string(), "push".to_string()],
            },
            reply,
        );
        assert!(host.approval("kid").is_some());
        let mut rows = vec![row(
            "kid",
            ThreadOrigin::Spawned {
                parent: "lead".to_string(),
                call: "s1".to_string(),
            },
        )];
        host.mark(&mut rows);
        assert_eq!(rows[0].status, ThreadRunStatus::Blocked);
        assert!(rows[0].stalled_secs.is_none());
        host.decide("kid", Decision::AllowOnce).unwrap();
        assert_eq!(answer.try_recv().unwrap(), Decision::AllowOnce);
        assert!(host.approval("kid").is_none());
        // A second answer finds no live request and no saved pending request.
        assert!(host.decide("kid", Decision::Deny).is_err());
    }

    #[test]
    fn a_stopped_child_keeps_its_queue_also_when_the_stop_came_as_the_run_ended() {
        let cancel = RunCancel::new();
        let done: Result<RunEnd, String> =
            Ok(RunEnd::Done(connor_backend::llm::StopReason::EndTurn));
        assert!(TuiThreads::drains(&done, &cancel));
        cancel.cancel();
        assert!(!TuiThreads::drains(&done, &cancel));
    }

    #[test]
    fn a_child_keeps_its_queue_after_an_error_and_drains_it_after_a_hook_block() {
        let cancel = RunCancel::new();
        let failed: Result<RunEnd, String> = Err("no network".to_string());
        assert!(!TuiThreads::drains(&failed, &cancel));
        let blocked: Result<RunEnd, String> = Ok(RunEnd::Blocked("hook".to_string()));
        assert!(TuiThreads::drains(&blocked, &cancel));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_panic_in_a_childs_run_ends_it_with_an_error_for_the_lead() {
        use connor_backend::agent::AgentThread;
        use connor_backend::llm::{
            ContentBlock, Message, ModelClient, OneShotClient, Provider, Role,
        };

        let (_repo, mut host) = host();
        let models = ModelPool::offline();
        // The run compacts first, which asks this client.
        let ask = OneShotClient::new(
            "broken",
            Arc::new(|prompt: String| {
                assert!(prompt.is_empty(), "this client is broken");
                Box::pin(async { Ok(String::new()) })
            }),
        );
        models.insert(Provider::Anthropic, Arc::new(ModelClient::OneShot(ask)));
        let input = Arc::get_mut(&mut host.input).unwrap();
        input.models = Arc::new(models);
        host.set_compact_at(1);
        let store = host.store();
        let mut lead = row("lead", ThreadOrigin::Root).header;
        lead.orchestrate = true;
        lead.wake_on_child_done = true;
        let new = |id: &str| AgentThread::new(id.to_string(), ".".to_string(), "g".to_string());
        store.create(&lead, &new("lead")).unwrap();
        let origin = ThreadOrigin::Spawned {
            parent: "lead".to_string(),
            call: "s1".to_string(),
        };
        let mut kid = row("kid", origin).header;
        kid.provider = "anthropic".to_string();
        let mut thread = new("kid");
        for (role, text) in [(Role::User, "first"), (Role::Assistant, "done")] {
            thread.messages.push(Message {
                role,
                content: vec![ContentBlock::Text { text: text.into() }],
                raw: None,
            });
        }
        thread.context_tokens = 100_000;
        store.create(&kid, &new("kid")).unwrap();
        store.save(&mut thread, 0).unwrap();
        let lock = store.lock("kid").unwrap();
        host.launch(lock, kid, ChildJob::Send("next".to_string()))
            .unwrap();
        assert!(host.is_running("kid"));
        for _ in 0..200 {
            if host.idle() && !ThreadQueue::open(&store).items("lead").unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(!host.is_running("kid"));
        assert!(store.lock("kid").is_ok(), "the lock is free");
        let rows = host.rows().unwrap();
        let kid = rows.iter().find(|r| r.header.id == "kid").unwrap();
        assert_eq!(kid.status, ThreadRunStatus::Error);
        let notes = ThreadQueue::open(&store).items("lead").unwrap();
        assert!(notes[0].text.contains("a fault in Connor"), "{notes:?}");
        let (_, thread, _) = store.load("kid").unwrap();
        let said = format!("{:?}", thread.notices);
        assert!(said.contains("a fault in Connor"), "{said}");
    }

    /// A saved child `kid` of `lead`.
    fn saved_kid(host: &TuiThreads) -> (ThreadHeader, AgentThread, usize) {
        let store = host.store();
        let origin = ThreadOrigin::Spawned {
            parent: "lead".to_string(),
            call: "s1".to_string(),
        };
        let header = row("kid", origin).header;
        let thread = AgentThread::new("kid".into(), ".".into(), "g".into());
        store.create(&header, &thread).unwrap();
        store.load("kid").unwrap()
    }

    #[tokio::test]
    async fn no_child_starts_once_connor_quits() {
        let (_repo, host) = host();
        let (header, thread, _) = saved_kid(&host);
        host.stop_all();
        let lock = host.store().lock("kid").unwrap();
        let err = host
            .launch(lock, header.clone(), ChildJob::Send("go".to_string()))
            .unwrap_err();
        assert!(err.contains("quitting"), "{err}");
        assert!(host.idle());
        assert!(host.message("kid", "go").is_err());
        let spawn = ThreadSpawn {
            header: ThreadHeader {
                id: "late".to_string(),
                ..header
            },
            model: None,
            thread,
            prompt: "do".to_string(),
            from_branch: None,
        };
        assert!(host.start(spawn).await.is_err());
        assert!(host.store().header("late").is_err(), "no thread is left");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_run_that_cannot_be_saved_ends_with_an_error_and_keeps_its_queue() {
        use std::os::unix::fs::PermissionsExt;

        let (_repo, host) = host();
        let (_, mut thread, saved) = saved_kid(&host);
        let store = host.store();
        ThreadQueue::open(&store)
            .push("kid", NewQueued::new("next", QueuedFrom::Lead))
            .unwrap();
        let log = connor_backend::scope::UserState::dir(&host.input.root).join("threads/kid.jsonl");
        let mode = |mode| {
            let mode = std::fs::Permissions::from_mode(mode);
            std::fs::set_permissions(&log, mode).unwrap();
        };
        mode(0o444);
        let saver = ThreadSaver::new(host.store(), saved);
        let done = Ok(RunEnd::Done(connor_backend::llm::StopReason::EndTurn));
        let end = TuiThreads::save_end(&saver, &mut thread, done, &host.runs);
        mode(0o644);
        assert!(end.as_ref().unwrap_err().contains("cannot save the thread"));
        assert!(!TuiThreads::drains(&end, &RunCancel::new()));
        let lock = store.lock("kid").unwrap();
        let next = TuiThreads::next_queued(&host.input.root, &mut thread, false, lock, &host.runs);
        assert!(next.is_none());
        assert_eq!(ThreadQueue::open(&store).items("kid").unwrap().len(), 1);
        let kid = host.rows().unwrap().remove(0);
        assert_eq!(kid.status, ThreadRunStatus::Error);
    }

    #[tokio::test]
    async fn a_queued_message_stays_in_the_file_until_the_run_that_has_it_is_saved() {
        let (_repo, host) = host();
        let (_, mut thread, saved) = saved_kid(&host);
        let store = host.store();
        ThreadQueue::open(&store)
            .push("kid", NewQueued::new("do more", QueuedFrom::User))
            .unwrap();
        let root = &host.input.root;
        let lock = store.lock("kid").unwrap();
        let (lock, text) =
            TuiThreads::next_queued(root, &mut thread, true, lock, &host.runs).unwrap();
        assert_eq!(text, "do more");
        let file = connor_backend::scope::UserState::dir(root).join("threads/kid.queue.json");
        let in_file = || std::fs::read_to_string(&file).unwrap().contains("do more");
        assert!(in_file(), "a crash now does not lose it");
        store.save(&mut thread, saved).unwrap();
        assert!(TuiThreads::next_queued(root, &mut thread, true, lock, &host.runs).is_none());
        assert!(!in_file(), "and it does not run again");
    }

    #[tokio::test]
    async fn a_dropped_ask_reports_that_nothing_waits() {
        let (_repo, host) = host();
        let (reply, answer) = oneshot::channel();
        drop(answer);
        host.runs.hold_ask(
            "kid",
            Approval::Write {
                path: "b/x".to_string(),
                reason: "outside".to_string(),
            },
            reply,
        );
        let err = host.decide("kid", Decision::Deny).unwrap_err();
        assert!(err.contains("no longer waits"), "{err}");
    }

    #[tokio::test]
    async fn inherited_unavailable_cli_instance_is_refused_at_spawn() {
        let (_repo, host) = host();
        let mut spawn = ThreadSpawn {
            header: ThreadHeader {
                id: "kid".to_string(),
                goal: "g".to_string(),
                title: None,
                provider: "cli:missing-instance".to_string(),
                model: "m".to_string(),
                effort: None,
                created_ms: 1,
                origin: ThreadOrigin::Spawned {
                    parent: "lead".to_string(),
                    call: "s1".to_string(),
                },
                worktree: None,
                archived: false,
                orchestrate: false,
                wake_on_child_done: false,
                prompted_by_call: None,
            },
            model: None,
            thread: connor_backend::agent::AgentThread::new(
                "kid".to_string(),
                "a".to_string(),
                "g".to_string(),
            ),
            prompt: "do".to_string(),
            from_branch: None,
        };
        let err = host.choose_model(&mut spawn).unwrap_err();
        assert!(err.contains("missing-instance"), "{err}");
    }
}
