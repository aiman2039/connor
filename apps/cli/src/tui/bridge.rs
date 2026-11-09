//! Runs the agent on a background task and streams its events to the UI.

use std::path::PathBuf;
use std::sync::Arc;

use connor_backend::agent::{
    AgentEvent, AgentRunner, AgentThread, DecideInput, Decision, RunEnd, RunLimits, ThreadHeader,
    ThreadSaver, ThreadStore,
};
use connor_backend::config::HarnessConfig;
use connor_backend::llm::{ModelClient, StopReason};
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// What the background task sends to the UI.
#[derive(Debug)]
pub enum BridgeMsg {
    Event(AgentEvent),
    /// The run ended; the thread (saved) comes back to the UI.
    Finished(Box<Finished>),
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
}

/// What every run shares.
pub struct BridgeInput {
    pub handle: Handle,
    /// Canonical repo root (thread logs live here).
    pub root: PathBuf,
    pub config: Arc<HarnessConfig>,
    pub max_steps: usize,
    pub compact_at_tokens: u64,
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

    pub fn try_recv(&mut self) -> Option<BridgeMsg> {
        self.rx.try_recv().ok()
    }

    /// Waits for the next message (tests).
    #[cfg(test)]
    pub async fn recv(&mut self) -> Option<BridgeMsg> {
        self.rx.recv().await
    }
}
