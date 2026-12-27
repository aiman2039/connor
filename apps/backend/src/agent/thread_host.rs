//! The host of a lead thread's children (#657).
//!
//! A lead thread (header `orchestrate`, set only by the user) gets the tools
//! `spawn_thread`, `list_threads`, `read_thread`, `wait_threads`, `prompt_thread` and
//! `stop_thread`. A child's run must
//! outlive the lead's tool call, so it needs a long-lived process: the frontend that runs
//! the lead passes a [`ThreadHost`] to the runner (`AgentRunner::threads`). `connor tui`
//! (its `host` module) does; without a host the tools are not offered.
//!
//! The host has no approve, deny or grant method: a child's permission requests go to
//! the user (attention state `blocked`, notifications, the Fleet board), never to the lead.

use std::future::Future;
use std::pin::Pin;

use tokio::sync::watch;

use super::Approval;
use super::store::{ThreadHeader, ThreadSummary};
use super::thread::AgentThread;
use crate::llm::ModelPool;

/// The provider and model a `spawn_thread` call asked for (#657); a `None` field keeps
/// the lead's. The runner checked them against the managed locks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChildModel {
    pub provider: Option<String>,
    pub model: Option<String>,
}

/// A child thread to make and start.
pub struct ThreadSpawn {
    /// The child's header: origin `Spawned`, the lead's provider, model and effort,
    /// `orchestrate` off. The host sets `worktree` (a `Delegated` child of a CLI thread's
    /// `delegate`, #670, keeps its caller's), and `provider` and `model` from `model` when
    /// it is set.
    pub header: ThreadHeader,
    /// The model the call asked for; `None` = the lead's.
    pub model: Option<ChildModel>,
    pub thread: AgentThread,
    /// The first message of the child's run.
    pub prompt: String,
    /// The lead's branch, or the branch of the lead's child named in `from` (#782): the
    /// child's worktree starts from its last commit. `None` = the lead has no worktree;
    /// the child's worktree starts from `HEAD`.
    pub from_branch: Option<String>,
}

/// A child the host started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpawnedThread {
    pub id: String,
    /// The child's branch; `None` = it runs in the main tree (no git, or worktrees off).
    pub branch: Option<String>,
    /// The child's provider and model, `provider/model`.
    pub model: String,
}

/// What [`ThreadHost::queue`] did with a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueOutcome {
    /// The thread had no run and nothing queued: the message started a run at once.
    Started,
    /// The message waits in the thread's queue (#781) at `position` (1 = next).
    Queued { position: usize },
}

/// The future of a [`ThreadHost`] call.
pub type HostFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Makes and runs a lead's child threads, and tells where they stand.
pub trait ThreadHost: Send + Sync {
    /// Saves the child (with its own worktree) and starts its run in the background.
    /// Returns once the run started; the run goes on after the call.
    fn spawn(&self, spawn: ThreadSpawn) -> HostFuture<'_, Result<SpawnedThread, String>>;

    /// Starts a run of the saved child `id` with `prompt` as its next message, and saves
    /// `call` (the lead's `prompt_thread` call) as the child's `prompted_by_call` first, so
    /// a replayed call is seen. The caller checked that the child is not working or
    /// blocked; a run that started since is refused. Returns once the run started.
    fn prompt(&self, id: &str, call: &str, prompt: String) -> HostFuture<'_, Result<(), String>>;

    /// Queues `prompt` on the saved child `id` (#781), from the lead's `prompt_thread` call
    /// `call`: it starts as the child's next run when the current run ends done. A child
    /// with no run and an empty queue starts it at once (it stopped since the lead looked);
    /// a child that waits for an approval keeps it queued.
    fn queue(
        &self,
        id: &str,
        call: &str,
        prompt: String,
    ) -> HostFuture<'_, Result<QueueOutcome, String>>;

    /// Stops the run of `id` in this host as the user's Stop does (`POST …/cancel`, Esc):
    /// the model call or tool in progress stops and the run ends `cancelled`. `false` =
    /// no run of `id` here. The caller (`stop_thread`, #779) checked that `id` is the
    /// lead's working child. The default (a host that cannot stop runs) stops nothing,
    /// and `stop_thread` tells the lead to ask the user.
    fn cancel(&self, _id: &str) -> bool {
        false
    }

    /// Thread list rows, with `working` and `stalled_secs` for the runs of this host.
    fn rows(&self) -> Result<Vec<ThreadSummary>, String>;

    /// Changes when a run of this host starts or ends or a thread is seen: the signal of
    /// `GET /api/agent/attention/events`. `wait_threads` also looks every 5 s.
    fn changes(&self) -> watch::Receiver<u64>;

    /// The model pool the host builds children's clients from: `thread_options` (#782)
    /// lists its providers that have a key. `None` = the host does not say.
    fn pool(&self) -> Option<&ModelPool> {
        None
    }

    /// The host runs children on CLI instances (`cli:<id>`, #783). `connor tui` does.
    fn runs_cli(&self) -> bool {
        false
    }

    /// A live permission request of a background child that waits in this host, if any.
    fn pending_approval(&self, _id: &str) -> Option<Approval> {
        None
    }
}
