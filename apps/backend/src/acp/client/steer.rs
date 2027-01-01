//! The user's queued messages in a turn of an agent CLI: those that wait when the turn
//! starts go along with its prompt, and one that comes later joins the turn between two steps
//! (`_session/steering`, which `claude-agent-acp` and `codex-acp` offer). A message leaves
//! the queue only when the agent took it.
//!
//! A worker of a lead ([`CliInbox::for_worker`]) also takes the messages of its lead while
//! only background work goes on, and its turn ends when that work is quiet for too long:
//! else a server that it left open would keep the turn, and the lead, waiting for ever.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use agent_client_protocol::schema::v1::{InitializeResponse, SessionId};
use agent_client_protocol::{Agent, ConnectionTo, UntypedMessage};
use serde_json::json;
use tokio::sync::watch;

use super::lasting::LastingNote;
use crate::agent::{
    MentionHelpers, QueuedFrom, QueuedMessage, ThreadHeader, ThreadQueue, ThreadStore,
};
use crate::scope::PromptWrap;

const METHOD: &str = "_session/steering";
/// Time for the adapter to say whether it took the messages.
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the background work of a worker may be quiet before its turn ends.
pub(super) const WORKER_IDLE: Duration = Duration::from_mins(10);

/// The queue of one thread, for its running turn.
pub struct CliInbox {
    store: ThreadStore,
    id: String,
    /// The text around each message of the user.
    wrap: PromptWrap,
    /// Where the files are that a message names with `@path`.
    thread_root: PathBuf,
    /// Messages that the thread has: one started this turn.
    known: BTreeSet<u64>,
    /// A worker of a lead: how long its background work may be quiet.
    idle: Option<Duration>,
}

impl CliInbox {
    pub fn new(workspace_root: &Path, id: &str) -> Self {
        Self {
            store: ThreadStore::new(workspace_root),
            id: id.to_string(),
            wrap: PromptWrap::default(),
            thread_root: workspace_root.to_path_buf(),
            known: BTreeSet::new(),
            idle: None,
        }
    }

    /// The thread is a worker of a lead: while only background work goes on, its turn also
    /// takes the lead's messages, and ends when that work has no news for `idle`.
    #[must_use]
    pub fn for_worker(self, idle: Duration) -> Self {
        Self {
            idle: Some(idle),
            ..self
        }
    }

    pub(super) fn idle(&self) -> Option<Duration> {
        self.idle
    }

    pub(super) fn without(self, known: BTreeSet<u64>) -> Self {
        Self { known, ..self }
    }

    pub(super) fn with_wrap(self, wrap: PromptWrap) -> Self {
        Self { wrap, ..self }
    }

    pub(super) fn with_files(self, thread_root: &Path) -> Self {
        let thread_root = thread_root.to_path_buf();
        Self {
            thread_root,
            ..self
        }
    }

    /// The messages as the agent gets them.
    pub(super) fn worded(&self, items: &[QueuedMessage]) -> Vec<String> {
        let text = |item: &QueuedMessage| {
            if LastingNote::is_command(&item.text) {
                return item.text.clone();
            }
            let text = MentionHelpers::inline(&self.thread_root, &item.text);
            LastingNote::around(&self.wrap, &text)
        };
        items.iter().map(text).collect()
    }

    /// The agent takes messages inside a turn.
    pub(super) fn offered(init: &InitializeResponse) -> bool {
        init.meta
            .as_ref()
            .and_then(|meta| meta.get("steering")?.get("supported")?.as_bool())
            .unwrap_or(false)
    }

    /// The user's messages that wait, oldest first: not `/queue add`, a lead's message or
    /// a wake note, which start a run of their own. `between`: the agent's turn is over and
    /// only background work goes on, so a worker takes its lead's messages too.
    pub(super) fn waiting(&self, between: bool) -> Vec<QueuedMessage> {
        let mut items = ThreadQueue::open(&self.store)
            .items(&self.id)
            .unwrap_or_default();
        let lead = between && self.idle.is_some();
        items.retain(|item| {
            let ours = item.from == QueuedFrom::User || (lead && item.from == QueuedFrom::Lead);
            ours && !self.known.contains(&item.id)
        });
        items
    }

    /// Returns once messages of the user wait and no tool call runs; never for `None`.
    /// `claude-agent-acp` moves a command that runs to the background when a message comes,
    /// and the end of the turn would then stop that command.
    /// `between`: see [`Self::waiting`].
    pub(super) async fn next(
        inbox: Option<&Self>,
        mut in_tool: watch::Receiver<bool>,
        between: bool,
    ) -> Vec<QueuedMessage> {
        let Some(inbox) = inbox else {
            return std::future::pending().await;
        };
        let mut changes = ThreadQueue::changes();
        loop {
            if in_tool.wait_for(|busy| !busy).await.is_err() {
                return std::future::pending().await;
            }
            changes.borrow_and_update();
            let items = inbox.waiting(between);
            if !items.is_empty() {
                return items;
            }
            if changes.changed().await.is_err() {
                return std::future::pending().await;
            }
        }
    }

    /// Takes `items` off the queue: the agent has them.
    pub(super) fn taken(&self, items: &[QueuedMessage]) {
        let queue = ThreadQueue::open(&self.store);
        for item in items {
            if let Err(err) = queue.remove(&self.id, item.id) {
                tracing::warn!("cannot take a message off the queue of {}: {err}", self.id);
            }
        }
        // A lead's replayed call sees that its message ran.
        let call = items.iter().rev().find_map(|item| item.call.clone());
        if call.is_some()
            && let Ok(header) = self.store.header(&self.id)
        {
            let header = ThreadHeader {
                prompted_by_call: call,
                ..header
            };
            if let Err(err) = self.store.set_header(&header) {
                tracing::warn!("cannot save the lead's call of {}: {err}", self.id);
            }
        }
    }

    /// Puts `items` into the turn that runs. `false`: the agent did not take them (the turn
    /// just ended, or an error), so they stay queued.
    pub(super) async fn send(
        &self,
        cx: &ConnectionTo<Agent>,
        session: &SessionId,
        items: &[QueuedMessage],
    ) -> bool {
        let texts = self.worded(items).into_iter();
        let prompt: Vec<_> = texts
            .map(|text| json!({ "type": "text", "text": text }))
            .collect();
        // `promptRequired`: an agent whose turn ended starts no turn of its own, which
        // nobody would watch.
        let params = json!({
            "sessionId": session.0,
            "prompt": prompt,
            "_meta": { "steering": { "idleBehavior": "promptRequired" } },
        });
        let Ok(request) = UntypedMessage::new(METHOD, params) else {
            return false;
        };
        let reply = cx.send_request(request).block_task();
        let taken = match tokio::time::timeout(REPLY_TIMEOUT, reply).await {
            Ok(Ok(reply)) => reply["outcome"] == "injected",
            Ok(Err(err)) => {
                tracing::warn!("the agent of {} refused a message: {err}", self.id);
                false
            }
            Err(_) => false,
        };
        if taken {
            self.taken(items);
        }
        taken
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{AgentThread, NewQueued, ThreadOrigin};

    #[tokio::test]
    async fn a_message_waits_for_the_running_tool_call() {
        let root = crate::scope::TestRepo::new("steer-hold");
        let store = ThreadStore::new(&root);
        let header = ThreadHeader {
            id: "t1".into(),
            goal: "g".into(),
            title: None,
            provider: "cli:claude".into(),
            model: "m".into(),
            effort: None,
            created_ms: 1,
            origin: ThreadOrigin::Root,
            worktree: None,
            archived: false,
            orchestrate: false,
            wake_on_child_done: false,
            prompted_by_call: None,
        };
        let thread = AgentThread::new("t1".into(), ".".into(), "g".into());
        store.create(&header, &thread).unwrap();
        ThreadQueue::open(&store)
            .push("t1", NewQueued::new("also this", QueuedFrom::User))
            .unwrap();
        let inbox = CliInbox::new(&root, "t1");
        let in_tool = watch::Sender::new(true);
        let next = CliInbox::next(Some(&inbox), in_tool.subscribe(), false);
        tokio::pin!(next);
        let wait = Duration::from_millis(100);
        assert!(tokio::time::timeout(wait, &mut next).await.is_err());
        in_tool.send_replace(false);
        let mut items = next.await;
        assert_eq!(items[0].text, "also this");

        // A file that it names goes with it, as in a message that starts a run.
        std::fs::write(root.join("f.md"), "FILE TEXT").unwrap();
        items[0].text = "see @f.md and @gone.md".into();
        assert_eq!(
            inbox.worded(&items),
            ["[context] [file f.md]\nFILE TEXT\n\nsee @f.md and @gone.md"]
        );
    }
}
