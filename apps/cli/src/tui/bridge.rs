//! Runs the agent on a background task and streams its events to the UI.

use std::path::PathBuf;
use std::sync::Arc;

use connor_backend::acp::client::{CliEvent, CliThreadTurn};
use connor_backend::agent::{
    AgentEvent, AgentRunner, AgentThread, Approval, DecideInput, Decision, RunCancel, RunEnd,
    RunLimits, ThreadHeader, ThreadHost, ThreadSaver, ThreadStore,
};
use connor_backend::config::HarnessConfig;
use connor_backend::llm::{ModelClient, StopReason, SystemHost};
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;

use super::host::TuiThreads;

/// What the background task sends to the UI.
#[derive(Debug)]
pub enum BridgeMsg {
    Event(AgentEvent),
    /// The run ended; the thread (saved) comes back to the UI.
    Finished(Box<Finished>),
    /// The CLI agent of a CLI thread waits for this decision inside the run; a dropped
    /// `reply` denies.
    Ask {
        approval: Approval,
        reply: oneshot::Sender<Decision>,
    },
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

    /// Starts the run on the runtime; returns at once.
    pub fn start(&self, run: RunInput) {
        let tx = self.tx.clone();
        let root = self.shared.root.clone();
        let config = self.shared.config.clone();
        let max_steps = self.shared.max_steps;
        let compact_at_tokens = self.shared.compact_at_tokens;
        let host = Arc::clone(&self.shared.threads);
        self.shared.handle.spawn(async move {
            let RunInput {
                client,
                mut thread,
                saved,
                thread_root,
                model,
                header,
                job,
            } = run;
            let saver = ThreadSaver::new(ThreadStore::new(&root), saved);
            let runner = AgentRunner {
                client: &client,
                workspace_root: &thread_root,
                config: &config,
                model: &model,
                limits: RunLimits {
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
            let (saved, result) = match saver.save(&mut thread) {
                Ok(()) => (saver.saved(), result.map_err(|err| err.to_string())),
                Err(err) => (saver.saved(), Err(format!("cannot save the thread: {err}"))),
            };
            let _ = tx.send(BridgeMsg::Finished(Box::new(Finished {
                thread,
                saved,
                result,
            })));
        });
    }

    /// Starts one message of a CLI thread on the runtime; returns at once.
    pub fn start_cli(&self, run: CliRunInput) {
        let tx = self.tx.clone();
        let root = self.shared.root.clone();
        self.shared.handle.spawn(async move {
            let CliRunInput {
                mut thread,
                saved,
                thread_root,
                header,
                text,
                cancel,
            } = run;
            let (events, mut rx) = unbounded_channel();
            let turn = CliThreadTurn {
                workspace_root: &root,
                thread_root: &thread_root,
                header: &header,
                thread: &mut thread,
                text: &text,
                cancel: Some(&cancel),
                host: &SystemHost,
                mcp: None,
            }
            .run(events);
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
                        CliEvent::State(_) => continue,
                    };
                    let _ = ui.send(msg);
                }
            };
            let (end, ()) = tokio::join!(turn, forward);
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
            let _ = tx.send(BridgeMsg::Finished(Box::new(Finished {
                thread,
                saved,
                result,
            })));
        });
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
