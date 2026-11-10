//! The host of a lead thread's children (#657).
//!
//! A lead thread (header `orchestrate`, set only by the user) gets the tools
//! `spawn_thread`, `list_threads`, `read_thread`, `wait_threads` and `prompt_thread`. A child's run must
//! outlive the lead's tool call, so it needs a long-lived process: the frontend that runs
//! the lead passes a [`ThreadHost`] to the runner (`AgentRunner::threads`). Only
//! `connor serve` does (`routes`); without a host the tools are not offered.
//!
//! The host has no approve, deny or grant method: a child's permission requests go to
//! the user (attention state `blocked`, notifications, the Fleet board), never to the lead.

use std::future::Future;
use std::pin::Pin;

use tokio::sync::watch;

use super::store::{ThreadHeader, ThreadSummary};
use super::thread::AgentThread;

/// A child thread to make and start.
pub struct ThreadSpawn {
    /// The child's header: origin `Spawned`, the lead's provider, model and effort,
    /// `orchestrate` off. The host sets `worktree`.
    pub header: ThreadHeader,
    pub thread: AgentThread,
    /// The first message of the child's run.
    pub prompt: String,
    /// The lead's branch: the child's worktree starts from its last commit. `None` = the
    /// lead has no worktree; the child's worktree starts from `HEAD`.
    pub from_branch: Option<String>,
}

/// A child the host started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpawnedThread {
    pub id: String,
    /// The child's branch; `None` = it runs in the main tree (no git, or worktrees off).
    pub branch: Option<String>,
}

/// The future of a [`ThreadHost`] call.
pub type HostFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Makes and runs a lead's child threads, and tells where they stand.
pub trait ThreadHost: Send + Sync {
    /// Saves the child (with its own worktree) and starts its run in the background.
    /// Returns once the run started; the run goes on after the call.
    fn spawn(&self, spawn: ThreadSpawn) -> HostFuture<'_, Result<SpawnedThread, String>>;

    /// Starts a run of the saved child `id` with `prompt` as its next message. The caller
    /// checked that the child is not working or blocked; a run that started since is
    /// refused. Returns once the run started.
    fn prompt(&self, id: &str, prompt: String) -> HostFuture<'_, Result<(), String>>;

    /// Thread list rows, with `working` and `stalled_secs` for the runs of this host.
    fn rows(&self) -> Result<Vec<ThreadSummary>, String>;

    /// Changes when a run of this host starts or ends or a thread is seen: the signal of
    /// `GET /api/agent/attention/events`. `wait_threads` also looks every 5 s.
    fn changes(&self) -> watch::Receiver<u64>;
}
