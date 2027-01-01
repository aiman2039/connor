//! The messages queued on a thread while it runs (#781): `<id>.queue.json`
//! beside the thread log, so they survive a restart and every frontend sees the same list.
//!
//! The process that runs the thread (`connor tui`) starts the first queued
//! message as the next run when a run ends (done, step limit or a hook block)
//! ([`ThreadQueue::drains_after`]). The user's own messages go earlier: a steered run
//! takes them between two steps ([`ThreadSaver::deliver`]), and a turn of an agent
//! CLI takes them as it starts and while it runs (`acp/client/steer.rs`). A pause for an
//! approval, a cancel or an error keeps the queue: the user decides. Nothing drains at start-up:
//! after a restart a queue waits until the user acts (sends a message, sends the queue,
//! or drops items), as an interrupted wait waits for Resume.

use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};

use tokio::sync::watch;

use super::store::{StoreError, ThreadSaver, ThreadStore};
use crate::agent::thread::{AgentThread, RunEnd};
use crate::llm::ContentBlock;
use crate::scope::AtomicFile;

/// Messages kept on one thread at most; a longer queue refuses the next one.
pub const MAX_QUEUED: usize = 20;

/// Wake notes (#780) that start a lead's run in a row without a message of the user.
pub const MAX_WAKES: u32 = 10;

/// One read-modify-write of a queue file at a time in this process.
static QUEUE_LOCK: Mutex<()> = Mutex::new(());
/// Changes when a message is queued in this process, so an open `wait_threads` hears it.
static QUEUED: LazyLock<watch::Sender<u64>> = LazyLock::new(|| watch::Sender::new(0));

/// Who queued a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QueuedFrom {
    /// The TUI composer: the run that is going on reads it after its step.
    User,
    /// The user's `/queue add`: it waits for the end of the run.
    Later,
    /// a lead's `prompt_thread`.
    Cli,
    /// A lead's `prompt_thread` call (`lead` names it).
    Lead,
    /// Wake on child done (#780): notes on the lead's children that ended. One such item
    /// at most; a later note joins it (`ThreadQueue::push_wake`).
    Wake,
}

/// A message that waits for the thread's current run to end.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedMessage {
    /// Unique in the thread's queue; `DELETE …/queued/{id}` drops it.
    pub id: u64,
    pub text: String,
    pub from: QueuedFrom,
    /// The lead thread, when `from` is `lead`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead: Option<String>,
    /// The lead's `prompt_thread` call: a replayed call does not queue twice, and the
    /// child's `prompted_by_call` gets it when the message starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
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
    /// Messages whose run started and is not saved yet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    started: Vec<StartedMessage>,
    /// Runs that wake notes started since the user last acted on the thread.
    #[serde(default, skip_serializing_if = "Self::none")]
    wakes: u32,
}

impl QueueFile {
    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde passes the field by reference"
    )]
    fn none(wakes: &u32) -> bool {
        *wakes == 0
    }
}

/// A message that started a run. It leaves the file when the thread log has its id
/// ([`AgentThread::steered`]), and it is queued again when its process ended before that.
#[derive(Serialize, Deserialize)]
struct StartedMessage {
    /// [`PROCESS`] of the process that runs it.
    process: String,
    item: QueuedMessage,
}

/// Tells this process from the one that ran the thread before.
static PROCESS: LazyLock<String> = LazyLock::new(crate::scope::NewId::next);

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

    /// Changes when a message is queued in this process.
    pub(crate) fn changes() -> watch::Receiver<u64> {
        QUEUED.subscribe()
    }

    /// True when a run that ended so starts the next queued message: every end but a
    /// pause for an approval and a cancel of the user. A run that failed has no [`RunEnd`]:
    /// it keeps the queue, because the next message would fail too.
    pub fn drains_after(end: &RunEnd) -> bool {
        !matches!(end, RunEnd::Paused(_) | RunEnd::Cancelled)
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
        if matches!(item.from, QueuedFrom::User | QueuedFrom::Later) {
            file.wakes = 0;
        }
        file.items.push(item.clone());
        self.write(id, &file)?;
        QUEUED.send_modify(|v| *v += 1);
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

    /// Starts the first message: the caller runs `thread` with its text. The file keeps the
    /// message until the thread is saved with its id, so a crash before that does not lose
    /// it, and a save with the id never lets it run again.
    pub fn start_first(
        &self,
        thread: &mut AgentThread,
    ) -> Result<Option<QueuedMessage>, StoreError> {
        let mut file = self.read(&thread.id)?;
        let Some(at) = file
            .items
            .iter()
            .position(|q| !thread.steered.contains(&q.id))
        else {
            return Ok(None);
        };
        let item = file.items.remove(at);
        if item.from == QueuedFrom::Wake {
            file.wakes = file.wakes.saturating_add(1);
        }
        file.started.push(StartedMessage {
            process: PROCESS.clone(),
            item: item.clone(),
        });
        self.write(&thread.id, &file)?;
        thread.steered.insert(item.id);
        Ok(Some(item))
    }

    /// The user acted on the thread: wake notes may start [`MAX_WAKES`] runs again.
    pub fn user_acted(&self, id: &str) -> Result<(), StoreError> {
        let mut file = self.read(id)?;
        if file.wakes == 0 {
            return Ok(());
        }
        file.wakes = 0;
        self.write(id, &file)
    }

    /// True when the first message is a wake note that must wait for the user:
    /// [`MAX_WAKES`] of them already started a run with no message of the user between.
    pub fn wakes_spent(&self, id: &str) -> Result<bool, StoreError> {
        let file = self.read(id)?;
        let first = file.items.first();
        Ok(file.wakes >= MAX_WAKES && first.is_some_and(|q| q.from == QueuedFrom::Wake))
    }

    /// The run of the started message `item` did not start: it is first in the queue again.
    pub fn not_started(&self, thread: &mut AgentThread, item: u64) -> Result<(), StoreError> {
        let mut file = self.read(&thread.id)?;
        if let Some(at) = file.started.iter().position(|s| s.item.id == item) {
            let item = file.started.remove(at).item;
            if item.from == QueuedFrom::Wake {
                file.wakes = file.wakes.saturating_sub(1);
            }
            file.items.insert(0, item);
            self.write(&thread.id, &file)?;
        }
        thread.steered.remove(&item);
        Ok(())
    }

    /// The run of `thread` ended and the caller saved the thread: a started message that the
    /// log does not have is queued again.
    pub fn settle(&self, thread: &mut AgentThread) -> Result<(), StoreError> {
        if thread.steered.is_empty() && self.read_file(&thread.id)?.started.is_empty() {
            return Ok(());
        }
        let mut file = self.read(&thread.id)?;
        let unsaved = std::mem::take(&mut file.started);
        file.items.splice(0..0, unsaved.into_iter().map(|s| s.item));
        self.write(&thread.id, &file)?;
        // An id that is not in the log yet stays for the next save.
        if !file.items.iter().any(|q| thread.steered.contains(&q.id)) {
            thread.steered.clear();
        }
        Ok(())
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

    /// The stored queue without the messages that the thread log already has: a crash can
    /// come between the save of the thread and the write of the queue. The next write
    /// removes them from the file. A message that another process started and did not save
    /// is queued again.
    fn read(&self, id: &str) -> Result<QueueFile, StoreError> {
        let mut file = self.read_file(id)?;
        if !file.items.is_empty() || !file.started.is_empty() {
            let steered = self.store.steered(id)?;
            file.items.retain(|q| !steered.contains(&q.id));
            file.started.retain(|s| !steered.contains(&s.item.id));
            let (ours, lost): (Vec<_>, Vec<_>) = std::mem::take(&mut file.started)
                .into_iter()
                .partition(|s| s.process == *PROCESS);
            file.started = ours;
            file.items.splice(0..0, lost.into_iter().map(|s| s.item));
        }
        Ok(file)
    }

    fn read_file(&self, id: &str) -> Result<QueueFile, StoreError> {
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

/// The user's messages for a run that is going on ([`ThreadSaver::steered`]).
impl ThreadSaver {
    /// The oldest message of the user that the run has not taken yet.
    pub(in crate::agent) fn next_message(&self, thread: &AgentThread) -> Option<QueuedMessage> {
        let items = ThreadQueue::open(self.steers()?).items(&thread.id);
        items
            .unwrap_or_default()
            .into_iter()
            .find(|q| q.from == QueuedFrom::User && !thread.steered.contains(&q.id))
    }

    /// Returns once a message of the user waits for `thread`.
    pub(in crate::agent) async fn message_waits(&self, thread: &AgentThread) {
        let mut queued = QUEUED.subscribe();
        loop {
            queued.borrow_and_update();
            if self.next_message(thread).is_some() {
                return;
            }
            if queued.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }

    /// Puts the queued message `item` into the current turn as `blocks` (none: a hook
    /// blocked it). The thread is saved with the item's id before the queue loses it, so a
    /// crash in between neither loses the message nor sends it twice. `false`: the user
    /// dropped it meanwhile.
    pub(in crate::agent) fn deliver(
        &self,
        thread: &mut AgentThread,
        item: &QueuedMessage,
        blocks: Vec<ContentBlock>,
    ) -> bool {
        let Some(store) = self.steers() else {
            return false;
        };
        let queue = ThreadQueue::open(store);
        if !queue
            .items(&thread.id)
            .is_ok_and(|items| items.iter().any(|q| q.id == item.id))
        {
            return false;
        }
        thread.steered.insert(item.id);
        if !blocks.is_empty() {
            thread.steer(&item.text, blocks);
        }
        let removed = self
            .save(thread)
            .and_then(|()| queue.read(&thread.id))
            .and_then(|file| queue.write(&thread.id, &file));
        match removed {
            Ok(()) => thread.steered.clear(),
            // The next save has the id; until then the queue keeps the message.
            Err(err) => tracing::warn!("cannot save a message of thread {}: {err}", thread.id),
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn a_started_message_stays_until_the_thread_is_saved_with_it_and_never_runs_twice() {
        let dir = crate::scope::TestRepo::new("thread-queue-start");
        let store = saved_thread(&dir, "t1");
        let queue = ThreadQueue::open(&store);
        for text in ["one", "two"] {
            queue
                .push("t1", NewQueued::new(text, QueuedFrom::User))
                .unwrap();
        }
        let texts = |queue: &ThreadQueue<'_>| -> Vec<String> {
            let items = queue.items("t1").unwrap();
            items.into_iter().map(|q| q.text).collect()
        };
        let (_, mut thread, saved) = store.load("t1").unwrap();
        let first = queue.start_first(&mut thread).unwrap().unwrap();
        assert_eq!(first.text, "one");
        assert_eq!(texts(&queue), ["two"], "its run has it");
        queue.not_started(&mut thread, first.id).unwrap();
        assert_eq!(texts(&queue), ["one", "two"]);

        // The process ends before the first save: the next one finds the message.
        queue.start_first(&mut thread).unwrap().unwrap();
        let path = queue.path("t1").unwrap();
        let other = std::fs::read_to_string(&path)
            .unwrap()
            .replace(PROCESS.as_str(), "other");
        std::fs::write(&path, other).unwrap();
        assert_eq!(texts(&queue), ["one", "two"]);

        // Saved with the message: it is gone, also when the process ends now.
        let (_, mut thread, _) = store.load("t1").unwrap();
        queue.start_first(&mut thread).unwrap().unwrap();
        let saved = store.save(&mut thread, saved).unwrap();
        let other = std::fs::read_to_string(&path)
            .unwrap()
            .replace(PROCESS.as_str(), "other");
        std::fs::write(&path, other).unwrap();
        assert_eq!(texts(&queue), ["two"]);
        queue.settle(&mut thread).unwrap();
        assert!(thread.steered.is_empty());
        store.save(&mut thread, saved).unwrap();
        assert_eq!(texts(&queue), ["two"]);

        // The save failed: it is queued again, but this thread has it already.
        queue.start_first(&mut thread).unwrap().unwrap();
        queue.settle(&mut thread).unwrap();
        assert_eq!(texts(&queue), ["two"]);
        assert!(queue.start_first(&mut thread).unwrap().is_none());
    }

    #[test]
    fn a_run_drains_the_queue_unless_it_pauses_for_an_approval_or_the_user_stopped_it() {
        assert!(ThreadQueue::drains_after(&RunEnd::Done(
            StopReason::EndTurn
        )));
        assert!(ThreadQueue::drains_after(&RunEnd::StepLimit));
        assert!(ThreadQueue::drains_after(&RunEnd::Blocked(
            "hook".to_string()
        )));
        assert!(!ThreadQueue::drains_after(&RunEnd::Cancelled));
        let approval = crate::agent::Approval::Write {
            path: "x".to_string(),
            reason: "r".to_string(),
        };
        assert!(!ThreadQueue::drains_after(&RunEnd::Paused(approval)));
    }
}
