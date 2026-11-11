//! `connor tui` hosts a lead thread's children (#657): each child is a saved thread with
//! its own worktree whose run goes on in this process, on the runtime, after the lead's
//! tool call returned. It holds the child's writer lock while it runs, so no other
//! process runs it at the same time.
//!
//! The runs end with the process. Quitting cancels them and waits until they saved; a
//! killed process leaves them as `connor serve` does after a restart: the next run answers
//! their open calls "interrupted", and a lead stopped inside `wait_threads` waits for the
//! user's Resume (`/fleet`, `r`). Nothing runs again by itself.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use connor_backend::agent::{
    AgentEvent, AgentRunner, ChildEnd, DecideInput, Decision, HostFuture, LeadWake, NewQueued,
    NewWorktree, QueueOutcome, QueuedFrom, RunCancel, RunHeartbeat, RunLimits, SpawnedThread,
    ThreadHeader, ThreadHost, ThreadLock, ThreadQueue, ThreadRunStatus, ThreadSaver, ThreadSpawn,
    ThreadStore, ThreadSummary, WorktreeHelpers,
};
use connor_backend::config::HarnessConfig;
use connor_backend::llm::{ApiAccount, ModelPool};
use tokio::runtime::Handle;
use tokio::sync::watch;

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
    beat: Arc<Mutex<RunHeartbeat>>,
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

/// The state the run tasks share with the host.
struct HostRuns {
    runs: Mutex<HashMap<String, ChildRun>>,
    signal: watch::Sender<u64>,
    /// Leads with wake on child done (#780) whose child ended here: when their wake may
    /// start (the end plus `LeadWake::SETTLE`, so children that end close together join).
    wakes: Mutex<HashMap<String, Instant>>,
}

impl HostRuns {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, ChildRun>> {
        self.runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn bump(&self) {
        self.signal.send_modify(|v| *v += 1);
    }

    fn wakes(&self) -> MutexGuard<'_, HashMap<String, Instant>> {
        self.wakes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// The [`ThreadHost`] of `connor tui`.
pub struct TuiThreads {
    input: HostInput,
    runs: Arc<HostRuns>,
}

impl TuiThreads {
    pub fn new(input: HostInput) -> Self {
        Self {
            input,
            runs: Arc::new(HostRuns {
                runs: Mutex::default(),
                signal: watch::Sender::new(0),
                wakes: Mutex::default(),
            }),
        }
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

    /// Marks the rows of the children running here `working` (with their stall time).
    pub fn mark(&self, rows: &mut [ThreadSummary]) {
        let runs = self.runs.lock();
        let now = Instant::now();
        for row in rows {
            if let Some(run) = runs.get(&row.header.id) {
                row.status = ThreadRunStatus::Working;
                row.stalled_secs = run.beat.lock().ok().and_then(|beat| beat.stalled_secs(now));
                row.interrupted_wait = false;
            }
        }
    }

    /// Fleet's "Stop children": cancels the runs here of `lead`'s children. Blocked
    /// children keep their requests. Returns how many it stopped.
    pub fn stop_children(&self, lead: &str) -> usize {
        let runs = self.runs.lock();
        let mut stopped = 0;
        for run in runs.values().filter(|r| r.lead == lead) {
            run.cancel.cancel();
            stopped += 1;
        }
        stopped
    }

    /// Quitting: cancels every child run here (each saves when it stops).
    pub fn stop_all(&self) {
        for run in self.runs.lock().values() {
            run.cancel.cancel();
        }
    }

    /// The user's answer to a blocked child's request (Fleet `a`, `d`): its run goes on
    /// here, in the background.
    pub fn decide(&self, id: &str, decision: Decision) -> Result<(), String> {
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
        let beat = Arc::new(Mutex::new(RunHeartbeat::new(Instant::now())));
        self.runs.lock().insert(
            header.id.clone(),
            ChildRun {
                lead,
                cancel,
                beat: Arc::clone(&beat),
            },
        );
        self.runs.bump();
        let runs = Arc::clone(&self.runs);
        let root = self.input.root.clone();
        let config = Arc::clone(&self.input.config);
        let limits = RunLimits {
            max_steps: self.input.max_steps,
            compact_at_tokens: self.input.compact_at_tokens,
            ..RunLimits::default()
        };
        self.input.handle.spawn(async move {
            let saver = ThreadSaver::new(ThreadStore::new(&root), saved);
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
                let _ = saver.save(&mut thread);
                let drains = matches!(&end, Ok(end) if ThreadQueue::drains_after(end));
                ended = ChildEnd::of(&end);
                match Self::next_queued(&root, &header.id, drains, lock, &runs) {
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
        Ok(())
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
        id: &str,
        drains: bool,
        lock: ThreadLock,
        runs: &HostRuns,
    ) -> Option<(ThreadLock, String)> {
        let store = ThreadStore::new(root);
        let queue = ThreadQueue::open(&store);
        let next = if drains {
            queue.take_first(id).ok().flatten()
        } else {
            None
        };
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

    /// The child's provider and model: the lead's unless the call named others.
    fn choose_model(&self, spawn: &mut ThreadSpawn) -> Result<(), String> {
        let header = &mut spawn.header;
        if let Some(model) = spawn.model.take() {
            match (model.provider, model.model) {
                (None, None) => {}
                (None, Some(model)) => header.model = model,
                (Some(provider), model) => {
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
                            .map(|m| (*m).to_string())
                            .unwrap_or_default(),
                    };
                    header.provider = account.label();
                }
            }
        }
        let account = ApiAccount::parse(&header.provider)
            .ok_or_else(|| format!("unknown provider `{}`", header.provider))?;
        self.input
            .models
            .require_account_key(&account)
            .map_err(|err| err.to_string())
    }

    async fn start(&self, mut spawn: ThreadSpawn) -> Result<SpawnedThread, String> {
        self.choose_model(&mut spawn)?;
        let ThreadSpawn {
            mut header,
            thread,
            prompt,
            from_branch,
            ..
        } = spawn;
        if self.input.worktree {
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
        self.launch(lock, header, ChildJob::Send(prompt))?;
        Ok(spawned)
    }

    fn follow_up(&self, id: &str, call: &str, prompt: String) -> Result<(), String> {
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
}
