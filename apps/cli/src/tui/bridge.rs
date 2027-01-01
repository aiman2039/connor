//! Runs the agent on a background task and streams its events to the UI.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use connor_backend::acp::client::{CliEvent, CliThreadTurn};
use connor_backend::agent::cli_delegate::{
    DELEGATE_WAIT, DelegateServer, ProposedPlan, TurnDelegates,
};
use connor_backend::agent::{
    AgentEvent, AgentRunner, AgentThread, Approval, DecideInput, Decision, HookHelpers,
    PermissionMode, ProposalHelpers, RunCancel, RunEnd, RunLimits, ScopePack, ThreadHeader,
    ThreadHost, ThreadOrigin, ThreadSaver, ThreadStore, TodoHelpers, TodoItem,
};
use connor_backend::config::HarnessConfig;
use connor_backend::llm::{ModelClient, StopReason, SystemHost};
use connor_backend::scope::HookEntry;
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::{Notify, oneshot};
use tokio::task::JoinHandle;

use super::host::{OpenRun, TuiThreads};

/// What the background task sends to the UI.
#[derive(Debug)]
pub enum BridgeMsg {
    Event(AgentEvent),
    /// The run ended; the thread (saved) comes back to the UI.
    Finished(Box<Finished>),
    /// The run's task panicked with this message: the thread it held is gone.
    Crashed(String),
    /// The CLI agent of a CLI thread waits for this decision inside the run; a dropped
    /// `reply` denies.
    Ask {
        approval: Approval,
        reply: oneshot::Sender<Decision>,
    },
    /// The CLI agent of the open thread reported its state (saved): its model and effort
    /// can be new.
    AgentState,
    /// The scope pack [`Bridge::read_pack`] was asked for is in memory.
    PackRead,
}

#[derive(Debug)]
pub struct Finished {
    pub thread: AgentThread,
    /// The `saved` count for the next [`ThreadStore::save`].
    pub saved: usize,
    pub result: Result<RunEnd, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Job {
    Send(String),
    Resume(Decision),
    /// `/compact [focus]`: summarize older turns now.
    Compact(Option<String>),
    /// `!cmd`: run the argv through the agent's command gate.
    Command(Vec<String>),
    /// The user's Resume of a lead's interrupted `wait_threads` call (#657).
    ResumeWait,
}

/// What every run shares.
pub struct BridgeInput {
    pub handle: Handle,
    /// Canonical repo root (thread logs live here).
    pub root: PathBuf,
    pub config: Arc<HarnessConfig>,
    pub max_steps: usize,
    pub compact_at_tokens: u64,
    /// Runs a lead thread's children (#657).
    pub threads: Arc<TuiThreads>,
}

/// One run of one thread. The thread moves into the task and comes back in [`Finished`].
pub struct RunInput {
    pub client: Arc<ModelClient>,
    pub thread: AgentThread,
    pub saved: usize,
    /// Where the agent works: the thread's worktree, or the root.
    pub thread_root: PathBuf,
    pub model: String,
    /// The thread's header (the feedback log names its model).
    pub header: ThreadHeader,
    pub job: Job,
}

/// One message to a thread on a CLI instance.
pub struct CliRunInput {
    pub thread: AgentThread,
    pub saved: usize,
    pub thread_root: PathBuf,
    pub header: ThreadHeader,
    pub text: String,
    pub cancel: RunCancel,
}

type Submission = (AgentThread, String, OpenRun);

/// What a CLI session takes from the settings when it starts.
#[derive(PartialEq)]
struct SessionRules {
    permissions: PermissionMode,
    hooks: Vec<HookEntry>,
}

impl SessionRules {
    fn now(run: &CliRunInput) -> Self {
        Self {
            permissions: PermissionMode::current(),
            hooks: HookHelpers::collect(&run.thread_root, &run.thread.scope).0,
        }
    }
}

pub struct ReadyCli {
    pub connected: tokio::sync::watch::Receiver<bool>,
    header: ThreadHeader,
    scope: String,
    plan: bool,
    saved: usize,
    root: PathBuf,
    rules: SessionRules,
    send: oneshot::Sender<Submission>,
    task: JoinHandle<()>,
}

pub struct Bridge {
    shared: BridgeInput,
    tx: UnboundedSender<BridgeMsg>,
    rx: UnboundedReceiver<BridgeMsg>,
}

impl Bridge {
    pub fn new(shared: BridgeInput) -> Self {
        let (tx, rx) = unbounded_channel();
        Self { shared, tx, rx }
    }

    /// The runtime runs use (`/mcp restart` starts servers on it, so they outlive the
    /// command).
    pub fn handle(&self) -> &Handle {
        &self.shared.handle
    }

    /// The context window used by the runs that start next.
    pub fn set_compact_at(&mut self, tokens: u64) {
        self.shared.compact_at_tokens = tokens;
    }

    /// Reads the scope pack of `scope` into memory: decoding the code index takes seconds in
    /// a large repo. On a thread of its own, so quitting does not wait for it.
    pub fn read_pack(&self, root: PathBuf, scope: String) {
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            ScopePack::current(&root, &scope);
            let _ = tx.send(BridgeMsg::PackRead);
        });
    }

    /// Starts the run on the runtime; returns at once.
    pub fn start(&self, run: RunInput) {
        let tx = self.tx.clone();
        let root = self.shared.root.clone();
        let config = self.shared.config.clone();
        let max_steps = self.shared.max_steps;
        let compact_at_tokens = self.shared.compact_at_tokens;
        let host = Arc::clone(&self.shared.threads);
        let held = host.hold_open(run.thread.cancel.clone().unwrap_or_default());
        let task = self.shared.handle.spawn(async move {
            let RunInput {
                client,
                mut thread,
                saved,
                thread_root,
                model,
                header,
                job,
            } = run;
            // The user can write while a command goes on, so the agent may start such ones. A
            // thread that a lead started may not: the lead would wait for it.
            if header.origin == ThreadOrigin::Root && thread.jobs.is_none() {
                thread.jobs = Some(Arc::default());
            }
            let saver = ThreadSaver::new(ThreadStore::new(&root), saved).steered();
            let runner = AgentRunner {
                client: &client,
                workspace_root: &thread_root,
                config: &config,
                model: &model,
                limits: RunLimits {
                    // Evidence uses cargo test without Nextest's permission-prompts setup.
                    #[cfg(test)]
                    permissions: connor_backend::agent::PermissionMode::Ask,
                    max_steps,
                    compact_at_tokens,
                    ..RunLimits::default()
                },
                saver: Some(&saver),
                threads: Some(host.as_ref() as &dyn ThreadHost),
            };
            let events = tx.clone();
            let mut on_event = move |event: AgentEvent| {
                let _ = events.send(BridgeMsg::Event(event));
            };
            let result = match job {
                Job::Send(text) => runner.send(&mut thread, &text, &mut on_event).await,
                Job::Resume(decision) => {
                    let input = DecideInput {
                        header: &header,
                        thread: &mut thread,
                        decision,
                    };
                    runner.decide(input, &mut on_event).await
                }
                Job::Command(argv) => runner.command(&mut thread, argv, &mut on_event).await,
                Job::ResumeWait => Box::pin(runner.resume_wait(&mut thread, &mut on_event)).await,
                Job::Compact(focus) => runner
                    .compact(&mut thread, focus.as_deref(), &mut on_event)
                    .await
                    .map(|_| RunEnd::Done(StopReason::EndTurn)),
            };
            // A run that waits for the user goes on later, and its commands with it.
            if !matches!(result, Ok(RunEnd::Paused(_))) {
                AgentRunner::stop_jobs(&mut thread, &mut on_event);
            }
            let (saved, result) = match saver.save(&mut thread) {
                Ok(()) => (saver.saved(), result.map_err(|err| err.to_string())),
                Err(err) => (saver.saved(), Err(format!("cannot save the thread: {err}"))),
            };
            // Saved: the process may end now.
            drop(held);
            let _ = tx.send(BridgeMsg::Finished(Box::new(Finished {
                thread,
                saved,
                result,
            })));
        });
        self.watch(task);
    }

    /// Reports a panic of the run's task, which else would leave the run going on for ever.
    fn watch(&self, task: JoinHandle<()>) {
        let tx = self.tx.clone();
        self.shared.handle.spawn(async move {
            let panic = task.await.err().and_then(|err| err.try_into_panic().ok());
            if let Some(panic) = panic {
                let text = panic
                    .downcast_ref::<&str>()
                    .map(ToString::to_string)
                    .or_else(|| panic.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "a panic without a message".to_string());
                let _ = tx.send(BridgeMsg::Crashed(text));
            }
        });
    }

    pub fn prepare_cli(&self, run: CliRunInput) -> ReadyCli {
        let (send, receive) = oneshot::channel();
        let (signal, connected) = tokio::sync::watch::channel(false);
        ReadyCli {
            connected,
            header: run.header.clone(),
            scope: run.thread.scope.clone(),
            plan: run.thread.plan,
            saved: run.saved,
            root: run.thread_root.clone(),
            rules: SessionRules::now(&run),
            send,
            task: self.spawn_cli(run, Some((receive, signal)), None),
        }
    }

    /// Use the idle connection only for the same thread, settings, permissions and hooks: the
    /// user can change them between the start and the first message.
    pub fn start_cli(&self, mut run: CliRunInput, ready: Option<ReadyCli>) {
        let mut held = self.shared.threads.hold_open(run.cancel.clone());
        if let Some(ready) = ready
            && ready.header == run.header
            && ready.scope == run.thread.scope
            && ready.plan == run.thread.plan
            && ready.saved == run.saved
            && ready.root == run.thread_root
            && ready.rules == SessionRules::now(&run)
        {
            match ready.send.send((run.thread, run.text, held)) {
                Ok(()) => return self.watch(ready.task),
                Err(input) => (run.thread, run.text, held) = input,
            }
        }
        self.watch(self.spawn_cli(run, None, Some(held)));
    }

    fn spawn_cli(
        &self,
        run: CliRunInput,
        first: Option<(
            oneshot::Receiver<Submission>,
            tokio::sync::watch::Sender<bool>,
        )>,
        held: Option<OpenRun>,
    ) -> JoinHandle<()> {
        let tx = self.tx.clone();
        let root = self.shared.root.clone();
        let host = self.shared.threads.host();
        self.shared.handle.spawn(async move {
            let CliRunInput {
                mut thread,
                saved,
                thread_root,
                header,
                text,
                cancel,
            } = run;
            // A restart cut `delegate` calls of the last turn short: the agent hears it first.
            if let Some(note) = TurnDelegates::interrupted_note(&root, &header.id) {
                thread.handoff_seed = Some(match thread.handoff_seed.take() {
                    Some(seed) => format!("{seed}\n\n{note}"),
                    None => note,
                });
            }
            let proposed: Arc<Mutex<Option<ProposedPlan>>> = Arc::default();
            let listed: Arc<Mutex<Option<Vec<TodoItem>>>> = Arc::default();
            let plan = thread.plan;
            let delegates = TurnDelegates {
                host,
                main_root: root.clone(),
                thread_root: thread_root.clone(),
                parent_id: header.id.clone(),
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
                    let _ = tx.send(BridgeMsg::Event(notice));
                    None
                }
            };
            let (events, mut rx) = unbounded_channel();
            let (send, receive) = oneshot::channel();
            let (first, waiting) = first.map_or((None, None), |(first, signal)| (Some(first), Some((receive, signal))));
            let deliver = async move {
                if let Some(first) = first {
                    let (thread, text, held) = first.await.ok()?;
                    let _ = send.send((thread, text));
                    Some(held)
                } else {
                    held
                }
            };
            let turn = CliThreadTurn {
                workspace_root: &root,
                thread_root: &thread_root,
                header: &header,
                thread: &mut thread,
                text: &text,
                cancel: Some(&cancel),
                host: &SystemHost,
                mcp: server.as_ref().map(|s| &s.mcp),
                background: header.origin == ThreadOrigin::Root,
            }
            .run_when(events, waiting);
            let ui = tx.clone();
            let forward = async move {
                while let Some(event) = rx.recv().await {
                    let msg = match event {
                        CliEvent::Agent(event) => BridgeMsg::Event(event),
                        CliEvent::Ask { ask, reply } => {
                            let approval = ask.approval();
                            let _ = ui.send(BridgeMsg::Event(AgentEvent::PermissionRequest {
                                tool_call_id: ask.tool_call_id,
                                approval: approval.clone(),
                                child_thread: None,
                            }));
                            BridgeMsg::Ask { approval, reply }
                        }
                        CliEvent::State(_) => BridgeMsg::AgentState,
                    };
                    let _ = ui.send(msg);
                }
            };
            let (end, (), held) = tokio::join!(turn, forward, deliver);
            let Some(held) = held else { return };
            drop(server);
            // The turn's `propose_plan` call (#844): saved with the thread, shown at once.
            let proposed = proposed
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some(ProposedPlan(proposal)) = proposed {
                let proposal = ProposalHelpers::keep_positions(proposal, thread.proposal.as_ref());
                thread.proposal.clone_from(&proposal);
                let _ = tx.send(BridgeMsg::Event(AgentEvent::Proposal { proposal }));
            }
            // The turn's `todo` calls: the last list is the thread's checklist. The turn
            // ended, so no item stays `in_progress`.
            let listed = listed.lock().unwrap_or_else(PoisonError::into_inner).take();
            let mut changed = listed.is_some();
            if let Some(items) = listed {
                thread.todos.clone_from(&items);
            }
            changed |= TodoHelpers::rest(&mut thread.todos);
            if changed {
                let items = thread.todos.clone();
                let _ = tx.send(BridgeMsg::Event(AgentEvent::Todo { items }));
            }
            let result = end
                .map(|end| {
                    if end.cancelled {
                        RunEnd::Cancelled
                    } else {
                        RunEnd::Done(end.stop)
                    }
                })
                .map_err(|err| err.to_string());
            let (saved, result) = match ThreadStore::new(&root).save(&mut thread, saved) {
                Ok(saved) => (saved, result),
                Err(err) => (saved, Err(format!("cannot save the thread: {err}"))),
            };
            // Saved: the process may end now.
            drop(held);
            let _ = tx.send(BridgeMsg::Finished(Box::new(Finished {
                thread,
                saved,
                result,
            })));
        })
    }

    pub fn try_recv(&mut self) -> Option<BridgeMsg> {
        self.rx.try_recv().ok()
    }

    /// Waits for the next message (tests).
    #[cfg(test)]
    pub async fn recv(&mut self) -> Option<BridgeMsg> {
        self.rx.recv().await
    }
}
