//! The messages queued on a thread while it runs (#781): `.connor-state/threads/<id>.queue.json`
//! beside the thread log, so they survive a restart and every frontend sees the same list.
//!
//! The process that runs the thread (`connor serve`, `connor tui`) starts the first queued
//! message as the next run when a run ends done or at the step limit
//! ([`ThreadQueue::drains_after`]). A pause for an approval, a cancel, a hook block or an
//! error keeps the queue: the user decides. Nothing drains at start-up: after a restart a
//! queue waits until the user acts (sends a message, sends the queue, or drops items), as
//! an interrupted wait waits for Resume.

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};

use super::store::{StoreError, ThreadStore};
use crate::agent::thread::RunEnd;
use crate::scope::AtomicFile;

/// Messages kept on one thread at most; a longer queue refuses the next one.
pub const MAX_QUEUED: usize = 20;

/// One read-modify-write of a queue file at a time in this process.
static QUEUE_LOCK: Mutex<()> = Mutex::new(());

/// Who queued a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "lowercase")]
pub enum QueuedFrom {
    /// The web or TUI composer.
    User,
    /// `connor thread prompt --queue`.
    Cli,
    /// A lead's `prompt_thread` call (`lead` names it).
    Lead,
    /// Wake on child done (#780): notes on the lead's children that ended. One such item
    /// at most; a later note joins it (`ThreadQueue::push_wake`).
    Wake,
}

/// A message that waits for the thread's current run to end.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct QueuedMessage {
    /// Unique in the thread's queue; `DELETE …/queued/{id}` drops it.
    pub id: u64,
    pub text: String,
    pub from: QueuedFrom,
    /// The lead thread, when `from` is `lead`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub lead: Option<String>,
    /// The lead's `prompt_thread` call: a replayed call does not queue twice, and the
    /// child's `prompted_by_call` gets it when the message starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub call: Option<String>,
    pub queued_ms: u64,
}

/// A message to add to a queue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewQueued {
    pub text: String,
    pub from: QueuedFrom,
    pub lead: Option<String>,
    pub call: Option<String>,
}

impl NewQueued {
    /// A message from `from` (not a lead).
    pub fn new(text: impl Into<String>, from: QueuedFrom) -> Self {
        Self {
            text: text.into(),
            from,
            lead: None,
            call: None,
        }
    }
}

/// The stored file.
#[derive(Default, Serialize, Deserialize)]
struct QueueFile {
    /// The id of the next message.
    next: u64,
    items: Vec<QueuedMessage>,
}

/// The queues of one store, held for one read-modify-write: keep the value while a check
/// and the change that depends on it must not interleave with another (a run that ends
/// and a message that is queued at that moment).
pub struct ThreadQueue<'s> {
    store: &'s ThreadStore,
    _held: MutexGuard<'static, ()>,
}

impl<'s> ThreadQueue<'s> {
    pub fn open(store: &'s ThreadStore) -> Self {
        Self {
            store,
            _held: QUEUE_LOCK.lock().unwrap_or_else(PoisonError::into_inner),
        }
    }

    /// True when a run that ended so starts the next queued message: done or at the step
    /// limit. A pause for an approval, a cancel, a hook block or an error keeps the queue.
    pub fn drains_after(end: &RunEnd) -> bool {
        matches!(end, RunEnd::Done(_) | RunEnd::StepLimit)
    }

    /// The thread's queued messages, oldest first; none when it has no queue file.
    pub fn items(&self, id: &str) -> Result<Vec<QueuedMessage>, StoreError> {
        Ok(self.read(id)?.items)
    }

    /// Adds a message at the end. Refused when the queue is full or the text is empty.
    pub fn push(&self, id: &str, new: NewQueued) -> Result<QueuedMessage, StoreError> {
        let mut file = self.read(id)?;
        if new.text.trim().is_empty() {
            return Err(Self::refused("the message is empty"));
        }
        if file.items.len() >= MAX_QUEUED {
            return Err(Self::refused(&format!(
                "the thread already has {MAX_QUEUED} queued messages"
            )));
        }
        let item = QueuedMessage {
            id: file.next,
            text: new.text,
            from: new.from,
            lead: new.lead,
            call: new.call,
            queued_ms: Self::now_ms(),
        };
        file.next += 1;
        file.items.push(item.clone());
        self.write(id, &file)?;
        Ok(item)
    }

    /// Adds a wake note (#780): joined as a new line to the wake item already queued, so
    /// children that end close together give one lead run; else a new item at the end
    /// whose text is `head` and the note.
    pub fn push_wake(&self, id: &str, head: &str, note: &str) -> Result<QueuedMessage, StoreError> {
        let mut file = self.read(id)?;
        if let Some(item) = file.items.iter_mut().find(|q| q.from == QueuedFrom::Wake) {
            item.text.push('\n');
            item.text.push_str(note);
            let item = item.clone();
            self.write(id, &file)?;
            return Ok(item);
        }
        drop(file);
        self.push(
            id,
            NewQueued::new(format!("{head}\n{note}"), QueuedFrom::Wake),
        )
    }

    /// Drops the message `item`; `None` when the queue has no such message.
    pub fn remove(&self, id: &str, item: u64) -> Result<Option<QueuedMessage>, StoreError> {
        let mut file = self.read(id)?;
        let Some(at) = file.items.iter().position(|q| q.id == item) else {
            return Ok(None);
        };
        let removed = file.items.remove(at);
        self.write(id, &file)?;
        Ok(Some(removed))
    }

    /// Takes the first message off the queue: the next run starts with it.
    pub fn take_first(&self, id: &str) -> Result<Option<QueuedMessage>, StoreError> {
        let mut file = self.read(id)?;
        if file.items.is_empty() {
            return Ok(None);
        }
        let first = file.items.remove(0);
        self.write(id, &file)?;
        Ok(Some(first))
    }

    /// Puts a taken message back first, with its id: its run did not start.
    pub fn put_back(&self, id: &str, item: QueuedMessage) -> Result<(), StoreError> {
        let mut file = self.read(id)?;
        file.items.insert(0, item);
        self.write(id, &file)
    }

    /// Drops every queued message of the thread; returns how many.
    pub fn clear(&self, id: &str) -> Result<usize, StoreError> {
        let mut file = self.read(id)?;
        let dropped = file.items.len();
        file.items.clear();
        self.write(id, &file)?;
        Ok(dropped)
    }

    fn read(&self, id: &str) -> Result<QueueFile, StoreError> {
        let path = self.path(id)?;
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|err| StoreError::Corrupt {
                path: path.display().to_string(),
                line: 1,
                reason: err.to_string(),
            }),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(QueueFile::default()),
            Err(source) => Err(StoreError::Io {
                path: path.display().to_string(),
                source,
            }),
        }
    }

    fn write(&self, id: &str, file: &QueueFile) -> Result<(), StoreError> {
        let path = self.path(id)?;
        // An empty queue keeps its file, so `next` never hands out a dropped message's id again.
        let bytes =
            serde_json::to_vec_pretty(file).map_err(|source| StoreError::Serialize { source })?;
        AtomicFile::write(&path, &bytes).map_err(|source| StoreError::Io {
            path: path.display().to_string(),
            source,
        })
    }

    /// The queue file of a saved thread.
    fn path(&self, id: &str) -> Result<PathBuf, StoreError> {
        self.store
            .queue_path(id)
            .ok_or_else(|| StoreError::NotFound { id: id.to_string() })
    }

    fn refused(reason: &str) -> StoreError {
        StoreError::QueueRefused {
            reason: reason.to_string(),
        }
    }

    fn now_ms() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::AgentThread;
    use crate::agent::store::{ThreadHeader, ThreadOrigin};
    use crate::llm::StopReason;

    fn saved_thread(root: &std::path::Path, id: &str) -> ThreadStore {
        let store = ThreadStore::new(root);
        let header = ThreadHeader {
            id: id.to_string(),
            goal: "g".to_string(),
            title: None,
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
        };
        let thread = AgentThread::new(id.to_string(), ".".to_string(), "g".to_string());
        store.create(&header, &thread).unwrap();
        store
    }

    #[test]
    fn a_queue_keeps_order_survives_a_reopen_and_drops_one_message() {
        let dir = crate::scope::TestRepo::new("thread-queue");
        let store = saved_thread(&dir, "t1");
        let queue = ThreadQueue::open(&store);
        assert!(queue.items("t1").unwrap().is_empty());
        let first = queue
            .push("t1", NewQueued::new("one", QueuedFrom::User))
            .unwrap();
        let lead = NewQueued {
            lead: Some("lead".to_string()),
            call: Some("p1".to_string()),
            ..NewQueued::new("two", QueuedFrom::Lead)
        };
        let second = queue.push("t1", lead).unwrap();
        assert_ne!(first.id, second.id);
        drop(queue);
        // A new store (a restart) reads the same queue.
        let store = ThreadStore::new(&dir);
        let queue = ThreadQueue::open(&store);
        let items = queue.items("t1").unwrap();
        assert_eq!(
            items.iter().map(|q| q.text.as_str()).collect::<Vec<_>>(),
            ["one", "two"]
        );
        assert_eq!(items[1].lead.as_deref(), Some("lead"));
        let taken = queue.take_first("t1").unwrap().unwrap();
        assert_eq!(taken, first);
        queue.put_back("t1", taken).unwrap();
        assert_eq!(queue.items("t1").unwrap()[0], first);
        assert_eq!(queue.remove("t1", first.id).unwrap(), Some(first));
        assert_eq!(queue.remove("t1", 99).unwrap(), None);
        assert_eq!(queue.items("t1").unwrap(), [second]);
        assert!(
            queue
                .push("t1", NewQueued::new(" ", QueuedFrom::Cli))
                .is_err()
        );
        assert!(matches!(
            queue.push("none", NewQueued::new("x", QueuedFrom::Cli)),
            Err(StoreError::NotFound { .. })
        ));
        for n in 1..MAX_QUEUED {
            queue
                .push("t1", NewQueued::new(format!("m{n}"), QueuedFrom::Cli))
                .unwrap();
        }
        assert!(
            queue
                .push("t1", NewQueued::new("full", QueuedFrom::Cli))
                .is_err()
        );
        assert_eq!(queue.clear("t1").unwrap(), MAX_QUEUED);
        assert!(queue.items("t1").unwrap().is_empty());
    }

    #[test]
    fn only_a_run_that_ends_done_or_at_the_step_limit_drains_the_queue() {
        assert!(ThreadQueue::drains_after(&RunEnd::Done(
            StopReason::EndTurn
        )));
        assert!(ThreadQueue::drains_after(&RunEnd::StepLimit));
        assert!(!ThreadQueue::drains_after(&RunEnd::Cancelled));
        assert!(!ThreadQueue::drains_after(&RunEnd::Blocked(
            "hook".to_string()
        )));
        let approval = crate::agent::Approval::Write {
            path: "x".to_string(),
            reason: "r".to_string(),
        };
        assert!(!ThreadQueue::drains_after(&RunEnd::Paused(approval)));
    }
}
