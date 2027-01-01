//! Append-only thread logs: `threads/<id>.jsonl` in the repo's session data folder
//! ([`UserState`], `~/.connor/repos/<repo>/`).
//!
//! Line 1 is a header. Each save appends the messages that became final plus one state
//! record. A trailing user message is not final (the loop may still add blocks to it
//! before sending), so it lives in the state record instead. A torn last line from a
//! crash is ignored on load and cut off before the next append; corruption anywhere else
//! is an error. Messages are never rewritten in place: edits to saved messages (pruned tool results, the note an
//! intra-turn compaction puts first) are kept in the state record and applied on load.
//! Run events the frontends show as notice lines (compaction, checks, hooks, …) are
//! `notice` records with the number of message records before them; logs written before
//! these records load without notices.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::attention::AttentionHelpers;
use super::cli_state::CliStates;
use crate::agent::checks::NOTE_PREFIXES;
use crate::agent::prompt_parts::PromptParts;
use crate::agent::proposal::PlanProposal;
use crate::agent::run_phase::{RunEvent, RunOutcome, RunPhase, RunTransition};
use crate::agent::thread::{AgentThread, ParkedWait, Pending, PendingRecord, ThreadNotice};
use crate::agent::todo::TodoItem;
use crate::agent::worktree::{ThreadWorktree, WorktreeHelpers};
use crate::agent::{AgentEvent, ContextUse};
use crate::llm::{ContentBlock, CostEstimate, Message, PriceTable, RateLimit, Role, Usage};
use crate::scope::{AtomicFile, UserState};

/// When the user last saw each thread (`{id: ms}`), beside the thread logs.
const SEEN_FILE: &str = "seen.json";
/// Files beside `<id>.jsonl` that go with the thread.
const SIDE_FILES: [&str; 7] = [
    "trace.ndjson",
    "queue.json",
    "cli.json",
    "cli_runs.json",
    "delegating.json",
    "lead_wait.json",
    "fleet.json",
];

/// Facts about a thread, written first. A later header record (a model, goal or title
/// change) replaces it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadHeader {
    pub id: String,
    /// Re-sent to the model every turn (`/goal` changes it from the next model call).
    pub goal: String,
    /// A name for thread lists, separate from the goal (`/rename`). `None` = lists show
    /// the goal, else the first message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub provider: String,
    pub model: String,
    /// Reasoning effort for this thread (`low` … `max`); `None` = the default
    /// (`CONNOR_EFFORT` / `--effort`). Only Anthropic uses it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub created_ms: u64,
    /// How the thread came to be; stored as the flat `parent` and `delegated_by_call`
    /// fields.
    #[serde(flatten)]
    pub origin: ThreadOrigin,
    /// The thread's own git worktree and branch. `None` (old threads, non-git repos,
    /// worktrees off) = the thread runs in the main tree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<ThreadWorktree>,
    /// Hidden from thread lists (`/archive`); `/archive off` shows it again. The log and
    /// the worktree stay.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub archived: bool,
    /// A lead thread (#657): the model gets `spawn_thread`, `list_threads`, `read_thread`
    /// and `wait_threads` (in `connor tui`). Each root thread that
    /// `connor tui` makes is one; no tool, repo file or setting changes it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub orchestrate: bool,
    /// Wake on child done (#780): when one of this lead's spawned children ends (done,
    /// error or stopped), Connor starts a lead run with a note on it (`LeadWake`). Off by
    /// default; only the user sets it (the lead's menu in `/fleet`), never a tool.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wake_on_child_done: bool,
    /// The lead's last `prompt_thread` call that ran this spawned child (#657): a
    /// replayed call (after a restart) does not send the prompt twice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompted_by_call: Option<String>,
}

/// How a thread came to be.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "OriginFields", from = "OriginFields")]
pub enum ThreadOrigin {
    /// Started on its own.
    #[default]
    Root,
    /// A fork or handoff of `parent`.
    Forked { parent: String },
    /// A child of `parent`, started by its `delegate` tool call `call`, in its worktree.
    Delegated { parent: String, call: String },
    /// A child of the lead thread `parent`, started by its `spawn_thread` tool call `call`
    /// (#657): a separate run in its own worktree. Its approvals go to the user, never to
    /// the lead.
    Spawned { parent: String, call: String },
}

impl ThreadOrigin {
    /// From the stored fields. A `delegated_by_call` or `spawned_by_call` with no `parent`
    /// no code writes; it opens as a root thread.
    pub fn from_fields(parent: Option<String>, delegated_by_call: Option<String>) -> Self {
        Self::from_stored(parent, delegated_by_call, None)
    }

    fn from_stored(
        parent: Option<String>,
        delegated_by_call: Option<String>,
        spawned_by_call: Option<String>,
    ) -> Self {
        match (parent, delegated_by_call, spawned_by_call) {
            (None, _, _) => Self::Root,
            (Some(parent), Some(call), _) => Self::Delegated { parent, call },
            (Some(parent), None, Some(call)) => Self::Spawned { parent, call },
            (Some(parent), None, None) => Self::Forked { parent },
        }
    }

    /// The thread this one was forked or delegated from.
    pub fn parent(&self) -> Option<&str> {
        match self {
            Self::Root => None,
            Self::Forked { parent }
            | Self::Delegated { parent, .. }
            | Self::Spawned { parent, .. } => Some(parent),
        }
    }

    /// A child of a lead's `spawn_thread` call.
    pub fn is_spawned(&self) -> bool {
        matches!(self, Self::Spawned { .. })
    }

    pub fn is_delegated(&self) -> bool {
        matches!(self, Self::Delegated { .. })
    }
}

/// The stored shape of [`ThreadOrigin`], unchanged so existing thread logs open and thread
/// lists keep their JSON.
#[derive(Serialize, Deserialize)]
struct OriginFields {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent: Option<String>,
    /// The parent's `delegate` tool call that started this thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delegated_by_call: Option<String>,
    /// The lead's `spawn_thread` tool call that started this thread (#657).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    spawned_by_call: Option<String>,
}

impl From<ThreadOrigin> for OriginFields {
    fn from(origin: ThreadOrigin) -> Self {
        let (parent, delegated_by_call, spawned_by_call) = match origin {
            ThreadOrigin::Root => (None, None, None),
            ThreadOrigin::Forked { parent } => (Some(parent), None, None),
            ThreadOrigin::Delegated { parent, call } => (Some(parent), Some(call), None),
            ThreadOrigin::Spawned { parent, call } => (Some(parent), None, Some(call)),
        };
        Self {
            parent,
            delegated_by_call,
            spawned_by_call,
        }
    }
}

impl From<OriginFields> for ThreadOrigin {
    fn from(fields: OriginFields) -> Self {
        Self::from_stored(
            fields.parent,
            fields.delegated_by_call,
            fields.spawned_by_call,
        )
    }
}

/// Saves a thread during a run: after each step, so an interrupted run leaves a thread
/// that can be resumed. Keeps the `saved` count of [`ThreadStore::save`] between saves.
pub struct ThreadSaver {
    store: ThreadStore,
    saved: std::sync::atomic::AtomicUsize,
    steered: bool,
}

impl ThreadSaver {
    pub fn new(store: ThreadStore, saved: usize) -> Self {
        Self {
            store,
            saved: std::sync::atomic::AtomicUsize::new(saved),
            steered: false,
        }
    }

    /// The run takes the messages the user queues on the thread between its steps.
    #[must_use]
    pub fn steered(self) -> Self {
        Self {
            steered: true,
            ..self
        }
    }

    /// The store whose queue the run reads; `None` = the run takes no messages.
    pub(super) fn steers(&self) -> Option<&ThreadStore> {
        self.steered.then_some(&self.store)
    }

    /// Appends the changes since the last save.
    pub fn save(&self, thread: &mut AgentThread) -> Result<(), StoreError> {
        let saved = self.saved();
        let next = self.store.save(thread, saved)?;
        self.saved.store(next, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    /// The `saved` count for the next [`ThreadStore::save`].
    pub fn saved(&self) -> usize {
        self.saved.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Longest thread title kept, in characters.
const MAX_TITLE_CHARS: usize = 120;

impl ThreadHeader {
    /// A `/rename` value as stored: trimmed, on one line, cut to 120 characters. Empty or
    /// `-` = no title.
    pub fn clean_title(raw: &str) -> Option<String> {
        let one_line = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        if one_line.is_empty() || one_line == "-" {
            return None;
        }
        Some(one_line.chars().take(MAX_TITLE_CHARS).collect())
    }

    /// What thread lists show: the title, else the goal; `None` when both are blank.
    pub fn label(&self) -> Option<&str> {
        self.title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .or_else(|| Some(self.goal.trim()).filter(|g| !g.is_empty()))
    }
}

/// A child process that is starting holds a copy of every open file until it execs, so
/// a lock that was just released can still look held for a moment. These wait that out.
const LOCK_RETRIES: u32 = 50;
const LOCK_RETRY_WAIT: std::time::Duration = std::time::Duration::from_millis(10);

/// How a serialized header record starts (the tag is written first).
const HEADER_LINE: &str = "{\"type\":\"header\"";
/// How a serialized message record starts.
const MESSAGE_LINE: &str = "{\"type\":\"message\"";
/// How a serialized state record starts.
const STATE_LINE: &str = "{\"type\":\"state\"";
/// Longest thread preview kept, in characters.
const MAX_PREVIEW_CHARS: usize = 80;

/// A thread list row: the newest header plus facts read from the log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ThreadSummary {
    #[serde(flatten)]
    pub header: ThreadHeader,
    /// The first user message, on one line, cut to 80 characters. `None` = no message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    /// The agent's newest text reply, on one line, cut to 80 characters. `None` = none yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_reply: Option<String>,
    /// Last activity (the newest save), in ms. Old logs use the file time.
    pub last_ms: u64,
    /// The scope at the newest save; `None` = the log has no state record.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Where the thread stands. `summaries()` gives `blocked`, `error`, `done` or `idle`; a
    /// frontend that knows of a run in progress sets `working`.
    pub status: ThreadRunStatus,
    /// Tokens of every model call of the thread, summed (zero for a CLI instance, which
    /// reports none: see `cost.tokens_reported`).
    pub usage: Usage,
    /// The estimated cost of `usage` at the thread's current model.
    pub cost: CostEstimate,
    /// How fast the model answered over the thread (zero for a CLI instance).
    pub speed: crate::llm::ModelSpeed,
    /// How the newest run ended, also after the user has seen the thread; `None` = no run
    /// yet, or one that goes on or waits for the user.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended: Option<RunOutcome>,
    /// The rate limit the last run stopped on, while it still holds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limit: Option<RateLimit>,
    /// Seconds a `working` run has gone without an event, once past the stall limit
    /// (`RunHeartbeat`). Set by the frontend that runs it, like `working`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stalled_secs: Option<u64>,
    /// A lead whose run stopped inside `wait_threads` (a restart, #657):
    /// the saved wait waits for the user's Resume. A frontend with the run live clears it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interrupted_wait: bool,
}

/// Where a thread stands (its attention state), for thread lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadRunStatus {
    /// A run is in progress.
    Working,
    /// The run waits for a permission decision (saved `pending`), also one of a delegated
    /// child.
    Blocked,
    Idle,
    /// The last run finished and the user has not seen it yet.
    Done,
    /// The last run stopped on a failed model call, or with its process, and the user has
    /// not seen it yet.
    Error,
}

impl ThreadSummary {
    /// What thread lists show: the title, else the goal, else the preview; `None` = an
    /// empty thread.
    pub fn label(&self) -> Option<&str> {
        self.header.label().or(self.preview.as_deref())
    }

    /// The first user text of `message` that is not a Connor note, on one line, cut.
    fn preview_of(message: &Message) -> Option<String> {
        Self::first_text(message, Role::User)
    }

    /// The first text the agent wrote in `message`, on one line, cut; `None` for a user
    /// message or one with tool calls only.
    fn reply_of(message: &Message) -> Option<String> {
        Self::first_text(message, Role::Assistant)
    }

    fn first_text(message: &Message, role: Role) -> Option<String> {
        if message.role != role {
            return None;
        }
        message.content.iter().find_map(|block| {
            let ContentBlock::Text { text } = block else {
                return None;
            };
            let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
            if one_line.is_empty() || NOTE_PREFIXES.iter().any(|p| one_line.starts_with(p)) {
                return None;
            }
            if one_line.chars().count() <= MAX_PREVIEW_CHARS {
                return Some(one_line);
            }
            let cut: String = one_line.chars().take(MAX_PREVIEW_CHARS - 1).collect();
            Some(format!("{}…", cut.trim_end()))
        })
    }
}

/// The parts of a state record a thread list needs (other fields are skipped).
#[derive(Deserialize)]
struct StateBrief {
    scope: String,
    #[serde(default)]
    saved_ms: u64,
    #[serde(default)]
    tail: Option<Message>,
    #[serde(default)]
    pending: Option<serde_json::Value>,
    #[serde(default)]
    transitions: Vec<RunTransition>,
    #[serde(default)]
    usage: Usage,
    #[serde(default)]
    speed: crate::llm::ModelSpeed,
    rate_limit: Option<RateLimit>,
    #[serde(default)]
    parked_wait: Option<serde_json::Value>,
}

/// What a thread list row is made of.
struct SummaryInput<'a> {
    header: ThreadHeader,
    text: &'a str,
    /// The file time: stands in for the save time of logs written before state records
    /// had one.
    modified_ms: Option<u64>,
    /// When the user last saw the thread.
    seen_ms: u64,
    /// True while a process has the thread open (its writer lock).
    held: &'a dyn Fn() -> bool,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Record {
    Header(Box<ThreadHeader>),
    Message { message: Message },
    Notice(Box<ThreadNotice>),
    State(Box<ThreadState>),
}

/// Everything about a thread except its final messages.
#[derive(Serialize, Deserialize)]
struct ThreadState {
    scope: String,
    pending: Option<PendingRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    step_results: Vec<ContentBlock>,
    allowed_commands: BTreeSet<Vec<String>>,
    #[serde(default)]
    unsandboxed_commands: BTreeSet<Vec<String>>,
    #[serde(default)]
    allowed_mcp_tools: BTreeSet<(String, String)>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    allowed_web_hosts: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base_scope: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    scope_grants: BTreeSet<String>,
    rules_digest: Option<String>,
    #[serde(default)]
    summary: Option<String>,
    /// Digest of the scope pack last sent (#728).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pack_digest: Option<String>,
    /// Parts the user turned off, files pinned (#728).
    #[serde(default, skip_serializing_if = "PromptParts::is_empty")]
    prompt_parts: PromptParts,
    /// Tool calls and pack sections used (#728).
    #[serde(default, skip_serializing_if = "ContextUse::is_empty")]
    context_use: ContextUse,
    #[serde(default)]
    context_tokens: u64,
    /// Leading message records that compaction removed (skipped on load).
    #[serde(default)]
    compacted_messages: usize,
    /// `(message record index, its content now)`: pruned results, the intra-turn cut
    /// note. A list, because the tagged record cannot read integer map keys.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    rewritten_messages: Vec<(usize, Vec<ContentBlock>)>,
    #[serde(default)]
    usage: Usage,
    /// Older logs have none.
    #[serde(default)]
    speed: crate::llm::ModelSpeed,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    plan: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    plan_locked: bool,
    /// Run transitions taken since the previous state record. Older logs have none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    transitions: Vec<RunTransition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    todos: Vec<TodoItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    proposal: Option<PlanProposal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    turn_gate: Option<crate::agent::TurnGateState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    turn: Option<super::turn::Turn>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    steered: BTreeSet<u64>,
    /// Components below the scope whose local rules were added to a tool result (#960).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    loaded_components: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    handoff_seed: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rate_limit: Option<RateLimit>,
    /// A lead's `wait_threads` in progress (#657).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parked_wait: Option<ParkedWait>,
    /// The trailing user message that was not sent yet.
    tail: Option<Message>,
    /// When the record was written, in ms. `0` = an old log.
    #[serde(default)]
    saved_ms: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("thread log error on '{path}': {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("thread log '{path}' line {line} is corrupt: {reason}")]
    Corrupt {
        path: String,
        line: usize,
        reason: String,
    },
    #[error("thread record could not be serialized: {source}")]
    Serialize {
        #[source]
        source: serde_json::Error,
    },
    #[error("thread `{id}` already exists")]
    Exists { id: String },
    #[error("thread `{id}` is open in another process")]
    Locked { id: String },
    #[error("thread `{id}` not found")]
    NotFound { id: String },
    /// A message the thread's queue does not take (#781): empty, or the queue is full.
    #[error("not queued: {reason}")]
    QueueRefused { reason: String },
    /// Wake on child done (#780) is only for a lead thread.
    #[error("thread `{id}` is not a lead: wake on child done is only for a lead thread")]
    NotLead { id: String },
}

/// The right to write one thread's log: at most one holder, across processes. It ends
/// when the value is dropped or the process exits, also after a crash.
#[derive(Debug)]
pub struct ThreadLock {
    file: std::fs::File,
}

impl ThreadLock {
    /// A second handle on this same lock; the lock ends when both are dropped.
    pub fn share(&self) -> std::io::Result<Self> {
        Ok(Self {
            file: self.file.try_clone()?,
        })
    }
}

pub struct ThreadStore {
    root: PathBuf,
    dir: PathBuf,
    /// The writer locks stay in the main checkout.
    locks: PathBuf,
}

impl ThreadStore {
    pub fn new(workspace_root: &Path) -> Self {
        Self {
            root: workspace_root.to_path_buf(),
            dir: UserState::dir(workspace_root).join("threads"),
            locks: Self::locks_dir(workspace_root),
        }
    }

    /// `<main checkout>/.connor-state/threads`: the writer locks of the threads.
    pub(super) fn locks_dir(workspace_root: &Path) -> PathBuf {
        UserState::checkout_dir(workspace_root).join("threads")
    }

    /// The store of the main tree, also when `thread_root` is a thread worktree.
    pub fn for_thread_root(thread_root: &Path) -> Self {
        Self::new(&WorktreeHelpers::main_root(thread_root))
    }

    /// Takes the thread's writer lock (`.connor-state/threads/<id>.lock`), or refuses at once
    /// with [`StoreError::Locked`]. Take it before [`Self::load`] when the result will be
    /// saved: a saved count read without the lock can be out of date. Keep it as long as
    /// the thread stays in memory.
    pub fn lock(&self, id: &str) -> Result<ThreadLock, StoreError> {
        if !Self::is_valid_id(id) || !self.path(id).exists() {
            return Err(StoreError::NotFound { id: id.to_string() });
        }
        let path = self.lock_path(id);
        UserState::ensure(&self.root)
            .and_then(|_| std::fs::create_dir_all(&self.locks))
            .map_err(|source| Self::io(&self.locks, source))?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(|source| Self::io(&path, source))?;
        let mut retries = 0;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(ThreadLock { file }),
                Err(std::fs::TryLockError::WouldBlock) if retries < LOCK_RETRIES => {
                    retries += 1;
                    std::thread::sleep(LOCK_RETRY_WAIT);
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    return Err(StoreError::Locked { id: id.to_string() });
                }
                Err(std::fs::TryLockError::Error(source)) => {
                    return Err(Self::io(&path, source));
                }
            }
        }
    }

    /// Writes the header, the messages the thread starts with (a fork's copied history)
    /// and the initial state. Fails if the thread exists. The next [`Self::save`] passes
    /// `saved` = the number of final messages (0 for a new, empty thread). If the write
    /// fails, the thread's new worktree and branch are removed: no thread owns them.
    pub fn create(&self, header: &ThreadHeader, thread: &AgentThread) -> Result<(), StoreError> {
        let path = self.path(&header.id);
        if path.exists() {
            return Err(StoreError::Exists {
                id: header.id.clone(),
            });
        }
        let written = self.write_new_log(&path, header, thread);
        if written.is_err()
            && let Some(worktree) = &header.worktree
            && let Err(err) = WorktreeHelpers::discard(&self.root, worktree)
        {
            tracing::warn!("cannot remove worktree {}: {err}", worktree.path);
        }
        written
    }

    fn write_new_log(
        &self,
        path: &Path,
        header: &ThreadHeader,
        thread: &AgentThread,
    ) -> Result<(), StoreError> {
        UserState::ensure(&self.root)
            .and_then(|_| std::fs::create_dir_all(&self.dir))
            .map_err(|source| Self::io(&self.dir, source))?;
        let mut lines = Self::line(&Record::Header(Box::new(header.clone())))?;
        let final_len = Self::final_len(thread);
        for message in thread.messages.iter().take(final_len) {
            lines.push_str(&Self::line(&Record::Message {
                message: message.clone(),
            })?);
        }
        for notice in &thread.notices {
            lines.push_str(&Self::line(&Record::Notice(Box::new(notice.clone())))?);
        }
        lines.push_str(&Self::state_line(thread, final_len)?);
        Self::append_raw(path, &lines)
    }

    /// Appends the messages that became final since `saved`, the notices not written yet
    /// and a state record. Returns the new `saved` count to pass next time. `saved` counts
    /// message records in the log, including those compaction removed from
    /// `thread.messages`.
    pub fn save(&self, thread: &mut AgentThread, saved: usize) -> Result<usize, StoreError> {
        let final_len = Self::final_len(thread);
        let first_new = saved.saturating_sub(thread.compacted_messages);
        let mut lines = String::new();
        // An intra-turn cut can drop messages that were never saved. Placeholders keep
        // the record indices right; load skips them with the compacted ones.
        for _ in saved..thread.compacted_messages {
            lines.push_str(&Self::line(&Record::Message {
                message: Message {
                    role: Role::User,
                    content: Vec::new(),
                    raw: None,
                },
            })?);
        }
        for message in thread.messages.iter().take(final_len).skip(first_new) {
            lines.push_str(&Self::line(&Record::Message {
                message: message.clone(),
            })?);
        }
        for notice in thread.notices.iter().skip(thread.notices_saved) {
            lines.push_str(&Self::line(&Record::Notice(Box::new(notice.clone())))?);
        }
        lines.push_str(&Self::state_line(thread, final_len)?);
        Self::append_raw(&self.path(&thread.id), &lines)?;
        thread.notices_saved = thread.notices.len();
        thread.run.mark_saved();
        Ok(thread.compacted_messages + final_len)
    }

    /// Records a changed header (provider and model) for an existing thread. The log keeps
    /// the old one; the last header wins on load.
    pub fn set_header(&self, header: &ThreadHeader) -> Result<(), StoreError> {
        let path = self.path(&header.id);
        if !path.exists() {
            return Err(StoreError::NotFound {
                id: header.id.clone(),
            });
        }
        Self::append_raw(
            &path,
            &Self::line(&Record::Header(Box::new(header.clone())))?,
        )
    }

    /// Archives (`true`) or shows again (`false`) the thread: a new header record with the
    /// flag. Returns the new header.
    pub fn set_archived(&self, id: &str, archived: bool) -> Result<ThreadHeader, StoreError> {
        let header = ThreadHeader {
            archived,
            ..self.header(id)?
        };
        self.set_header(&header)?;
        Ok(header)
    }

    /// Deletes the thread log. Its worktree is not touched (see `ThreadLifecycle::delete`).
    pub fn remove(&self, id: &str) -> Result<(), StoreError> {
        if !Self::is_valid_id(id) {
            return Err(StoreError::NotFound { id: id.to_string() });
        }
        let path = self.path(id);
        std::fs::remove_file(&path).map_err(|source| match source.kind() {
            std::io::ErrorKind::NotFound => StoreError::NotFound { id: id.to_string() },
            _ => Self::io(&path, source),
        })?;
        // Only the log counts; a lock or side file left behind is harmless.
        let _ = std::fs::remove_file(self.lock_path(id));
        for kind in SIDE_FILES {
            let _ = std::fs::remove_file(self.side_file(id, kind));
        }
        Ok(())
    }

    /// True when the text of a saved log has `text`.
    pub(in crate::agent) fn any_log_names(&self, text: &str) -> std::io::Result<bool> {
        for entry in std::fs::read_dir(&self.dir)? {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == "jsonl")
                && String::from_utf8_lossy(&std::fs::read(&path)?).contains(text)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Ids are generated words; anything else (a path) never names a log.
    fn is_valid_id(id: &str) -> bool {
        !id.is_empty()
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    }

    /// Rebuilds the thread. Also returns the `saved` count for the next [`Self::save`].
    pub fn load(&self, id: &str) -> Result<(ThreadHeader, AgentThread, usize), StoreError> {
        let path = self.path(id);
        let text = Self::read_log(&path).map_err(|source| match source.kind() {
            std::io::ErrorKind::NotFound => StoreError::NotFound { id: id.to_string() },
            _ => Self::io(&path, source),
        })?;
        let records = Self::parse(&path, &text)?;
        let mut header = None;
        let mut messages = Vec::new();
        let mut notices = Vec::new();
        let mut thread = None;
        let mut last_transition = None;
        for record in records {
            match record {
                Record::Header(h) => header = Some(*h),
                Record::Message { message } => messages.push(message),
                Record::Notice(notice) => notices.push(*notice),
                Record::State(state) => {
                    last_transition = state.transitions.last().copied().or(last_transition);
                    thread = Some(state);
                }
            }
        }
        let (Some(header), Some(state)) = (header, thread) else {
            return Err(StoreError::Corrupt {
                path: path.display().to_string(),
                line: 1,
                reason: "missing header or state record".to_string(),
            });
        };
        let saved = messages.len();
        let ThreadState {
            scope,
            pending,
            step_results,
            allowed_commands,
            unsandboxed_commands,
            allowed_mcp_tools,
            allowed_web_hosts,
            base_scope,
            scope_grants,
            rules_digest,
            summary,
            pack_digest,
            prompt_parts,
            context_use,
            context_tokens,
            compacted_messages,
            rewritten_messages,
            usage,
            speed,
            plan,
            plan_locked,
            transitions: _,
            todos,
            proposal,
            turn_gate,
            turn,
            steered,
            loaded_components,
            handoff_seed,
            rate_limit,
            parked_wait,
            tail,
            saved_ms: _,
        } = *state;
        let mut thread = AgentThread::new(header.id.clone(), scope, header.goal.clone());
        for (index, content) in &rewritten_messages {
            if let Some(message) = messages.get_mut(*index) {
                message.content.clone_from(content);
                // It has the text from before the change, and would be sent instead.
                message.raw = None;
            }
        }
        let compacted_messages = compacted_messages.min(messages.len());
        messages.drain(..compacted_messages);
        thread.rewritten_messages = rewritten_messages
            .into_iter()
            .filter(|(index, _)| *index >= compacted_messages)
            .collect();
        thread.compacted_messages = compacted_messages;
        thread.messages = messages;
        thread.messages.extend(tail);
        thread.step_results = step_results;
        // A record no code writes (no call, say) opens as an interrupted run, below.
        let refused = match pending.map(Pending::try_from).transpose() {
            Ok(pending) => {
                thread.pending = pending;
                None
            }
            Err(reason) => Some(reason),
        };
        thread.allowed_commands = allowed_commands;
        thread.unsandboxed_commands = unsandboxed_commands;
        thread.allowed_mcp_tools = allowed_mcp_tools;
        thread.allowed_web_hosts = allowed_web_hosts;
        thread.base_scope = base_scope;
        thread.scope_grants = scope_grants;
        thread.rules_digest = rules_digest;
        thread.summary = summary;
        thread.pack_digest = pack_digest;
        thread.prompt_parts = prompt_parts;
        thread.context_use = context_use;
        thread.context_tokens = context_tokens;
        thread.usage = usage;
        thread.speed = speed;
        thread.plan = plan || plan_locked;
        thread.plan_locked = plan_locked;
        thread.todos = todos;
        thread.proposal = proposal;
        thread.turn_gate = turn_gate;
        thread.turn = turn;
        thread.steered = steered;
        thread.loaded_components = loaded_components;
        thread.handoff_seed = handoff_seed;
        thread.rate_limit = rate_limit;
        thread.parked_wait = parked_wait;
        // Notices of compacted messages went with them into the summary.
        notices.retain(|n| n.at >= compacted_messages);
        thread.notices_saved = notices.len();
        thread.notices = notices;
        // A saved phase mid-run (not `Ended` or `Paused`) means the run was interrupted.
        if let Some(transition) = last_transition {
            thread.run.restore(transition);
        }
        if let Some(reason) = refused {
            thread.close_interrupted();
            thread.run.start(true);
            if let Err(err) = thread.run.apply(RunEvent::Interrupted) {
                tracing::warn!("cannot close the run of thread {id}: {err}");
            }
            // The run ended: no item stays `in_progress`.
            crate::agent::TodoHelpers::rest(&mut thread.todos);
            thread.note(&AgentEvent::Notice {
                text: format!(
                    "the saved request cannot be answered ({reason}): its run ended as interrupted"
                ),
            });
        }
        Ok((header, thread, saved))
    }

    /// The thread's logged run transitions, in order. Empty for logs older than them.
    pub fn transitions(&self, id: &str) -> Result<Vec<RunTransition>, StoreError> {
        let path = self.path(id);
        let text = Self::read_log(&path).map_err(|source| Self::io(&path, source))?;
        Ok(Self::parse(&path, &text)?
            .into_iter()
            .filter_map(|record| match record {
                Record::State(state) => Some(state.transitions),
                _ => None,
            })
            .flatten()
            .collect())
    }

    /// The thread's newest header, without loading its messages.
    pub fn header(&self, id: &str) -> Result<ThreadHeader, StoreError> {
        let path = self.path(id);
        let text = Self::read_log(&path).map_err(|source| match source.kind() {
            std::io::ErrorKind::NotFound => StoreError::NotFound { id: id.to_string() },
            _ => Self::io(&path, source),
        })?;
        Self::last_header(&text).ok_or_else(|| StoreError::Corrupt {
            path: path.display().to_string(),
            line: 1,
            reason: "missing header record".to_string(),
        })
    }

    /// Headers of all saved threads, oldest first.
    pub fn list(&self) -> Result<Vec<ThreadHeader>, StoreError> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Ok(Vec::new());
        };
        let mut headers = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "jsonl")
                && let Ok(text) = Self::read_log(&path)
                && let Some(header) = Self::last_header(&text)
            {
                headers.push(header);
            }
        }
        headers.sort_by(|a, b| (a.created_ms, &a.id).cmp(&(b.created_ms, &b.id)));
        Ok(headers)
    }

    /// Thread list rows for all saved threads, newest activity first. Each log is read
    /// once; only its newest header and state records and its first user message are
    /// parsed. A blocked delegated child marks the parent whose run waits for it blocked.
    pub fn summaries(&self) -> Result<Vec<ThreadSummary>, StoreError> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Ok(Vec::new());
        };
        let seen = self.seen();
        let mut rows = Vec::new();
        let mut waits = HashMap::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "jsonl")
                && let Ok(text) = Self::read_log(&path)
                && let Some(header) = Self::last_header(&text)
            {
                let modified_ms = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
                let seen_ms = seen.get(&header.id).copied().unwrap_or(0);
                let id = header.id.clone();
                let mut row = Self::summary(SummaryInput {
                    header,
                    text: &text,
                    modified_ms,
                    seen_ms,
                    held: &|| CliStates::lock_held(&self.lock_path(&id)),
                });
                if let Some(live) = CliStates::live_status(self, &id) {
                    row.status = live;
                    waits.insert(id, CliStates::delegating(self, &row.header.id));
                }
                rows.push(row);
            }
        }
        rows.sort_by(|a, b| (b.last_ms, &b.header.id).cmp(&(a.last_ms, &a.header.id)));
        AttentionHelpers::roll_up(&mut rows, &waits);
        Ok(rows)
    }

    /// One list row from a log's text.
    fn summary(input: SummaryInput<'_>) -> ThreadSummary {
        let SummaryInput {
            header,
            text,
            modified_ms,
            seen_ms,
            held,
        } = input;
        let state = text
            .lines()
            .rev()
            .filter(|line| line.starts_with(STATE_LINE))
            .find_map(|line| serde_json::from_str::<StateBrief>(line).ok());
        let preview = text
            .lines()
            .filter(|line| line.starts_with(MESSAGE_LINE))
            .filter_map(|line| match serde_json::from_str::<Record>(line) {
                Ok(Record::Message { message }) => Some(message),
                _ => None,
            })
            .chain(state.as_ref().and_then(|s| s.tail.clone()))
            .find_map(|message| ThreadSummary::preview_of(&message));
        // Newest first: the unsaved tail, then the saved messages from the end; the scan stops
        // at the first reply with text, so a long log is not parsed whole.
        let last_reply = state
            .as_ref()
            .and_then(|s| s.tail.as_ref())
            .and_then(ThreadSummary::reply_of)
            .or_else(|| {
                text.lines()
                    .rev()
                    .filter(|line| line.starts_with(MESSAGE_LINE))
                    .filter_map(|line| match serde_json::from_str::<Record>(line) {
                        Ok(Record::Message { message }) => Some(message),
                        _ => None,
                    })
                    .find_map(|message| ThreadSummary::reply_of(&message))
            });
        let last_run = Self::last_run(text);
        let ended = last_run
            .as_ref()
            .filter(|_| state.as_ref().is_some_and(|s| s.pending.is_none()))
            .and_then(|run| run.transitions.last().copied())
            .filter(|last| last.to == RunPhase::Ended || !held())
            .and_then(RunOutcome::of);
        let last_run = last_run.filter(|run| run.saved_ms > seen_ms);
        let status = Self::status_of(state.as_ref(), last_run.as_ref(), held);
        let saved_ms = state.as_ref().map_or(0, |s| s.saved_ms);
        let last_ms = if saved_ms > 0 {
            saved_ms
        } else {
            modified_ms.unwrap_or(0)
        };
        let usage = state.as_ref().map_or_else(Usage::default, |s| s.usage);
        let speed = state.as_ref().map_or_default(|s| s.speed);
        let cost = PriceTable::current().estimate(&header.provider, &header.model, usage);
        let rate_limit = state
            .as_ref()
            .and_then(|s| s.rate_limit.clone())
            .filter(|limit| limit.is_active(Self::now_ms()));
        // A saved wait outlives its run only when the run stopped inside it.
        let interrupted_wait = state.as_ref().is_some_and(|s| s.parked_wait.is_some());
        ThreadSummary {
            last_ms: last_ms.max(header.created_ms),
            header,
            preview,
            last_reply,
            scope: state.map(|s| s.scope),
            status,
            usage,
            cost,
            speed,
            ended,
            rate_limit,
            stalled_secs: None,
            interrupted_wait,
        }
    }

    /// The newest state record with a run transition. A later record without one (a note
    /// added to the thread) does not hide how the run ended.
    fn last_run(text: &str) -> Option<StateBrief> {
        text.lines()
            .rev()
            .filter(|line| line.starts_with(STATE_LINE))
            .filter_map(|line| serde_json::from_str::<StateBrief>(line).ok())
            .find(|state| !state.transitions.is_empty())
    }

    /// `blocked` from the saved pending request; `error` or `done` from `last_run`, the
    /// record of the newest run when the user has not seen the thread since. A run that
    /// the log shows in progress while no process holds the thread (`held`) stopped with
    /// its process: an error, unless it waits for Resume.
    fn status_of(
        state: Option<&StateBrief>,
        last_run: Option<&StateBrief>,
        held: &dyn Fn() -> bool,
    ) -> ThreadRunStatus {
        let Some(state) = state else {
            return ThreadRunStatus::Idle;
        };
        if state.pending.is_some() {
            return ThreadRunStatus::Blocked;
        }
        let Some(last) = last_run.and_then(|run| run.transitions.last().copied()) else {
            return ThreadRunStatus::Idle;
        };
        match RunOutcome::of(last) {
            Some(RunOutcome::Failed) => ThreadRunStatus::Error,
            Some(RunOutcome::Interrupted) if last.to == RunPhase::Ended => ThreadRunStatus::Error,
            Some(RunOutcome::Interrupted) if state.parked_wait.is_none() && !held() => {
                ThreadRunStatus::Error
            }
            Some(RunOutcome::Interrupted) | None => ThreadRunStatus::Idle,
            Some(
                RunOutcome::Done
                | RunOutcome::StepLimit
                | RunOutcome::HookBlocked
                | RunOutcome::Cancelled,
            ) => ThreadRunStatus::Done,
        }
    }

    /// Records that the user has seen the thread now, so it stops showing `done`. A failed
    /// write only leaves the status as it was.
    pub fn mark_seen(&self, id: &str) {
        let mut seen = self.seen();
        seen.insert(id.to_string(), Self::now_ms());
        let path = self.dir.join(SEEN_FILE);
        match serde_json::to_vec(&seen) {
            Ok(bytes) => {
                if let Err(err) = AtomicFile::write(&path, &bytes) {
                    tracing::warn!("cannot save {}: {err}", path.display());
                }
            }
            Err(err) => tracing::warn!("cannot save {}: {err}", path.display()),
        }
    }

    /// When the user last saw each thread, in ms.
    fn seen(&self) -> BTreeMap<String, u64> {
        std::fs::read(self.dir.join(SEEN_FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn now_ms() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
    }

    /// The newest header record: the first line, or a later model change.
    fn last_header(text: &str) -> Option<ThreadHeader> {
        text.lines()
            .rev()
            .filter(|line| line.starts_with(HEADER_LINE))
            .find_map(|line| match serde_json::from_str::<Record>(line) {
                Ok(Record::Header(header)) => Some(*header),
                _ => None,
            })
    }

    fn parse(path: &Path, text: &str) -> Result<Vec<Record>, StoreError> {
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        let mut records = Vec::with_capacity(lines.len());
        for (index, line) in lines.iter().enumerate() {
            match serde_json::from_str::<Record>(line) {
                Ok(record) => records.push(record),
                // A crash can tear only the last write.
                Err(_) if index + 1 == lines.len() && index > 0 => break,
                Err(err) => {
                    return Err(StoreError::Corrupt {
                        path: path.display().to_string(),
                        line: index + 1,
                        reason: err.to_string(),
                    });
                }
            }
        }
        Ok(records)
    }

    /// Messages before a trailing user message are final.
    fn final_len(thread: &AgentThread) -> usize {
        match thread.messages.last() {
            Some(last) if last.role == Role::User => thread.messages.len() - 1,
            _ => thread.messages.len(),
        }
    }

    fn state_line(thread: &AgentThread, final_len: usize) -> Result<String, StoreError> {
        Self::line(&Record::State(Box::new(ThreadState {
            scope: thread.scope.clone(),
            pending: thread.pending.clone().map(PendingRecord::from),
            step_results: thread.step_results.clone(),
            allowed_commands: thread.allowed_commands.clone(),
            unsandboxed_commands: thread.unsandboxed_commands.clone(),
            allowed_mcp_tools: thread.allowed_mcp_tools.clone(),
            allowed_web_hosts: thread.allowed_web_hosts.clone(),
            base_scope: thread.base_scope.clone(),
            scope_grants: thread.scope_grants.clone(),
            rules_digest: thread.rules_digest.clone(),
            summary: thread.summary.clone(),
            pack_digest: thread.pack_digest.clone(),
            prompt_parts: thread.prompt_parts.clone(),
            context_use: thread.context_use.clone(),
            context_tokens: thread.context_tokens,
            compacted_messages: thread.compacted_messages,
            rewritten_messages: thread
                .rewritten_messages
                .iter()
                .map(|(index, content)| (*index, content.clone()))
                .collect(),
            usage: thread.usage,
            speed: thread.speed,
            plan: thread.plan,
            plan_locked: thread.plan_locked,
            transitions: thread.run.unsaved().to_vec(),
            todos: thread.todos.clone(),
            proposal: thread.proposal.clone(),
            turn_gate: thread.turn_gate.clone(),
            turn: thread.turn.clone(),
            steered: thread.steered.clone(),
            loaded_components: thread.loaded_components.clone(),
            handoff_seed: thread.handoff_seed.clone(),
            rate_limit: thread.rate_limit.clone(),
            parked_wait: thread.parked_wait.clone(),
            tail: thread.messages.get(final_len).cloned(),
            saved_ms: Self::now_ms(),
        })))
    }

    fn line(record: &Record) -> Result<String, StoreError> {
        let mut line =
            serde_json::to_string(record).map_err(|source| StoreError::Serialize { source })?;
        line.push('\n');
        Ok(line)
    }

    /// The log's text. Bytes that are not UTF-8 are a torn last write when no full line
    /// follows them, and are dropped; anywhere else they are an error.
    fn read_log(path: &Path) -> std::io::Result<String> {
        let bytes = std::fs::read(path)?;
        let err = match String::from_utf8(bytes) {
            Ok(text) => return Ok(text),
            Err(err) => err,
        };
        let valid = err.utf8_error().valid_up_to();
        let bytes = err.into_bytes();
        if bytes[valid..].contains(&b'\n') {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "a line that is not the last one is not UTF-8",
            ));
        }
        Ok(String::from_utf8_lossy(&bytes[..valid]).into_owned())
    }

    fn append_raw(path: &Path, lines: &str) -> Result<(), StoreError> {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .read(true)
            .open(path)
            .map_err(|source| Self::io(path, source))?;
        Self::end_last_line(&mut file, path)?;
        file.write_all(lines.as_bytes())
            .and_then(|()| file.sync_data())
            .map_err(|source| Self::io(path, source))
    }

    /// Makes the log end at a line end before an append. Without this, a torn last line
    /// and the next record join into one corrupt middle line. A complete last record
    /// (very old logs have no final newline) gets its newline; a torn one is cut off.
    fn end_last_line(file: &mut std::fs::File, path: &Path) -> Result<(), StoreError> {
        let io = |source| Self::io(path, source);
        if file.metadata().map_err(io)?.len() == 0 {
            return Ok(());
        }
        let mut last = [0_u8; 1];
        file.seek(SeekFrom::End(-1)).map_err(io)?;
        file.read_exact(&mut last).map_err(io)?;
        if last == *b"\n" {
            return Ok(());
        }
        let mut bytes = Vec::new();
        file.seek(SeekFrom::Start(0)).map_err(io)?;
        file.read_to_end(&mut bytes).map_err(io)?;
        let start = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        if serde_json::from_slice::<Record>(&bytes[start..]).is_ok() {
            return file.write_all(b"\n").map_err(io);
        }
        if start == 0 {
            return Err(StoreError::Corrupt {
                path: path.display().to_string(),
                line: 1,
                reason: "the first record is torn".to_string(),
            });
        }
        file.set_len(start as u64).map_err(io)
    }

    /// `<id>.<kind>` beside the thread's log.
    pub(super) fn side_file(&self, id: &str, kind: &str) -> PathBuf {
        self.dir.join(format!("{id}.{kind}"))
    }

    fn path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.jsonl"))
    }

    /// Keep prompt snapshots separate from the replay log. Only persisted threads qualify.
    pub(crate) fn record_call(&self, id: &str, mut call: serde_json::Value) {
        if !Self::is_valid_id(id) || !self.path(id).is_file() {
            return;
        }
        let path = self.side_file(id, "trace.ndjson");
        if path.is_symlink() {
            return;
        }
        call["at"] = serde_json::json!(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
        );
        if let Err(err) = super::trace::TraceFile::append(&path, call) {
            tracing::warn!("cannot save session trace for {id}: {err}");
        }
    }

    pub(super) fn lock_path(&self, id: &str) -> PathBuf {
        self.locks.join(format!("{id}.lock"))
    }

    /// The queued messages that thread `id` has saved already (see
    /// [`AgentThread::steered`]).
    pub(super) fn steered(&self, id: &str) -> Result<BTreeSet<u64>, StoreError> {
        #[derive(Deserialize)]
        struct Steered {
            #[serde(default)]
            steered: BTreeSet<u64>,
        }
        let path = self.path(id);
        let text = Self::read_log(&path).map_err(|source| Self::io(&path, source))?;
        Ok(text
            .lines()
            .rev()
            .find(|line| line.starts_with(STATE_LINE))
            .and_then(|line| serde_json::from_str::<Steered>(line).ok())
            .map_or_default(|state| state.steered))
    }

    /// The queued messages of a saved thread (#781, `threads/queue.rs`); `None` when no
    /// thread `id` is saved.
    pub(super) fn queue_path(&self, id: &str) -> Option<PathBuf> {
        (Self::is_valid_id(id) && self.path(id).exists()).then(|| self.side_file(id, "queue.json"))
    }

    fn io(path: &Path, source: std::io::Error) -> StoreError {
        StoreError::Io {
            path: path.display().to_string(),
            source,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::agent::Approval;
    use crate::agent::thread::{ChildRef, ToolCall, ToolStep};
    use crate::llm::{ContentBlock, Provider, RawTurn};

    /// A store in a temp folder; the folder goes when this is dropped.
    struct TestStore {
        store: ThreadStore,
        _dir: crate::scope::TestRepo,
    }

    impl std::ops::Deref for TestStore {
        type Target = ThreadStore;

        fn deref(&self) -> &ThreadStore {
            &self.store
        }
    }

    fn store() -> TestStore {
        let dir = crate::scope::TestRepo::new("store-test");
        TestStore {
            store: ThreadStore::new(&dir),
            _dir: dir,
        }
    }

    fn header(id: &str) -> ThreadHeader {
        ThreadHeader {
            title: None,
            id: id.to_string(),
            goal: "g".to_string(),
            provider: "anthropic".to_string(),
            model: "claude-opus-5-5".to_string(),
            effort: None,
            created_ms: 1,
            origin: ThreadOrigin::Root,
            worktree: None,
            archived: false,
            orchestrate: false,
            wake_on_child_done: false,
            prompted_by_call: None,
        }
    }

    #[test]
    fn creating_a_thread_keeps_the_state_folder_out_of_git_status() {
        let root = crate::scope::TestRepo::new("store-ignore");
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&root)
                .output()
                .unwrap()
        };
        assert!(git(&["init", "-q"]).status.success());
        let store = ThreadStore::new(&root);
        let thread = AgentThread::new("t1".into(), ".".into(), "g".into());
        store.create(&header("t1"), &thread).unwrap();
        std::fs::write(root.join(".connor-state/other.json"), "{}\n").unwrap();
        let status = git(&["status", "--porcelain", "--untracked-files=all"]);
        assert_eq!(String::from_utf8_lossy(&status.stdout), "");
        // An existing ignore file is left as it is.
        std::fs::write(root.join(".connor-state/.gitignore"), "threads/\n").unwrap();
        store
            .create(
                &header("t2"),
                &AgentThread::new("t2".into(), ".".into(), "g".into()),
            )
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join(".connor-state/.gitignore")).unwrap(),
            "threads/\n"
        );
    }

    #[test]
    fn image_references_round_trip_without_bytes() {
        use crate::agent::attachments::{AttachmentStore, NewImage, tests};
        let root = tests::repo();
        let store = ThreadStore::new(&root);
        let mut thread = AgentThread::new("img".into(), ".".into(), "g".into());
        store.create(&header("img"), &thread).unwrap();
        let bytes = tests::png();
        let attachments = AttachmentStore::new(&root);
        attachments
            .attach(
                &mut thread,
                &[NewImage {
                    name: Some("shot.png"),
                    bytes: &bytes,
                }],
            )
            .unwrap();
        thread.push_user_blocks(vec![ContentBlock::Text {
            text: "what is this?".into(),
        }]);
        thread.messages.push(Message {
            role: Role::Assistant,
            content: vec![ContentBlock::Text { text: "a".into() }],
            raw: None,
        });
        store.save(&mut thread, 0).unwrap();
        let log = std::fs::read_to_string(UserState::dir(&root).join("threads/img.jsonl")).unwrap();
        assert!(log.contains("\"type\":\"image\""), "{log}");
        assert!(log.contains("\"media_type\":\"image/png\""));
        assert!(!log.contains("iVBOR"), "bytes must not be in the log");
        let (_, mut loaded, _) = store.load("img").unwrap();
        let ContentBlock::Image(image) = &loaded.messages[0].content[0] else {
            panic!("no image: {:?}", loaded.messages[0]);
        };
        assert_eq!(image.data, None);
        assert_eq!(image.name.as_deref(), Some("shot.png"));
        assert!(UserState::dir(&root).join(&image.path).is_file());
        let mut expected = thread.messages.clone();
        if let ContentBlock::Image(image) = &mut expected[0].content[0] {
            image.data = None;
        }
        assert_eq!(loaded.messages, expected);
        attachments.hydrate(&mut loaded.messages);
        assert_eq!(loaded.messages, thread.messages);
    }

    #[test]
    fn compaction_is_kept_across_saves_and_loads() {
        let msg = |role: Role, text: &str| Message {
            role,
            content: vec![ContentBlock::Text {
                text: text.to_string(),
            }],
            raw: None,
        };
        let store = store();
        let mut thread = AgentThread::new("c".into(), "a".into(), "g".into());
        store.create(&header("c"), &thread).unwrap();
        thread.messages.push(msg(Role::User, "q1"));
        thread.messages.push(msg(Role::Assistant, "a1"));
        let saved = store.save(&mut thread, 0).unwrap();
        // A new prompt, then compaction in the same run (as automatic compaction does).
        thread.messages.push(msg(Role::User, "q2"));
        thread.messages.drain(..2);
        thread.compacted_messages = 2;
        thread.summary = Some("s".into());
        thread.messages.push(msg(Role::Assistant, "a2"));
        let saved = store.save(&mut thread, saved).unwrap();
        assert_eq!(saved, 4);
        let (_, loaded, loaded_saved) = store.load("c").unwrap();
        assert_eq!(loaded_saved, 4);
        assert_eq!(loaded.compacted_messages, 2);
        assert_eq!(loaded.messages, thread.messages);
        // Later turns append after the compacted ones.
        let mut thread = loaded;
        thread.messages.push(msg(Role::User, "q3"));
        thread.messages.push(msg(Role::Assistant, "a3"));
        store.save(&mut thread, loaded_saved).unwrap();
        let (_, loaded, _) = store.load("c").unwrap();
        assert_eq!(loaded.messages.len(), 4);
        assert_eq!(loaded.messages, thread.messages);
    }

    #[test]
    fn rewritten_messages_apply_on_load_and_unsaved_cuts_keep_indices() {
        let msg = |role: Role, text: &str| Message {
            role,
            content: vec![ContentBlock::Text {
                text: text.to_string(),
            }],
            raw: None,
        };
        let store = store();
        let mut thread = AgentThread::new("r".into(), "a".into(), "g".into());
        store.create(&header("r"), &thread).unwrap();
        thread.messages.push(msg(Role::User, "q1"));
        thread.messages.push(msg(Role::Assistant, "a1"));
        thread.messages.push(msg(Role::User, "long result"));
        thread.messages.push(msg(Role::Assistant, "a2"));
        thread.messages[3].raw = Some(crate::llm::RawTurn {
            provider: Provider::Anthropic,
            items: Vec::new(),
        });
        let saved = store.save(&mut thread, 0).unwrap();
        // A saved message changes (a pruned result): the log keeps the old record.
        let pruned = vec![ContentBlock::Text {
            text: "short".into(),
        }];
        thread.messages[2].content.clone_from(&pruned);
        thread.rewritten_messages.insert(2, pruned);
        let saved = store.save(&mut thread, saved).unwrap();
        let (_, loaded, _) = store.load("r").unwrap();
        assert_eq!(loaded.messages, thread.messages);
        assert_eq!(loaded.rewritten_messages, thread.rewritten_messages);
        // The user changes a reply: the provider's copy of the old one does not come back.
        let place = crate::agent::HistoryPlace { message: 3, at: 0 };
        thread.edit_history(place, "a2, changed").unwrap();
        let saved = store.save(&mut thread, saved).unwrap();
        let (_, loaded, _) = store.load("r").unwrap();
        assert_eq!(loaded.messages, thread.messages);
        assert_eq!(loaded.messages[3].raw, None);
        // Messages added and cut in one run before any save: placeholders keep the
        // record indices, so a later save and load line up.
        for i in 0..4 {
            thread.messages.push(msg(Role::User, &format!("u{i}")));
            thread.messages.push(msg(Role::Assistant, &format!("x{i}")));
        }
        thread.messages.drain(..7);
        thread.compacted_messages = 7;
        let note = vec![ContentBlock::Text {
            text: "note".into(),
        }];
        thread.messages[0].content.clone_from(&note);
        thread.rewritten_messages.retain(|&i, _| i >= 7);
        thread.rewritten_messages.insert(7, note);
        let saved = store.save(&mut thread, saved).unwrap();
        assert_eq!(saved, 12);
        let (_, loaded, loaded_saved) = store.load("r").unwrap();
        assert_eq!(loaded_saved, 12);
        assert_eq!(loaded.messages, thread.messages);
        assert_eq!(loaded.compacted_messages, 7);
    }

    #[test]
    fn origin_keeps_the_stored_fields() {
        let stored = |h: &ThreadHeader| {
            let json = serde_json::to_value(h).unwrap();
            (
                json.get("parent").cloned(),
                json.get("delegated_by_call").cloned(),
            )
        };
        let mut h = header("o1");
        assert_eq!(h.origin, ThreadOrigin::Root);
        assert_eq!(stored(&h), (None, None), "no fields for a root thread");
        h.origin = ThreadOrigin::Delegated {
            parent: "p".into(),
            call: "c".into(),
        };
        assert_eq!(stored(&h), (Some(json!("p")), Some(json!("c"))));
        let reread = |value: serde_json::Value| {
            serde_json::from_value::<ThreadHeader>(value)
                .unwrap()
                .origin
        };
        let base = serde_json::to_value(header("o2")).unwrap();
        let with = |extra: serde_json::Value| {
            let mut v = base.clone();
            v.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            v
        };
        assert_eq!(
            reread(with(json!({ "parent": "p" }))),
            ThreadOrigin::Forked { parent: "p".into() }
        );
        assert_eq!(
            reread(with(json!({ "parent": "p", "delegated_by_call": "c" }))),
            ThreadOrigin::Delegated {
                parent: "p".into(),
                call: "c".into()
            }
        );
        assert_eq!(
            reread(with(json!({ "delegated_by_call": "c" }))),
            ThreadOrigin::Root,
            "a call without a parent opens as a root thread"
        );
    }

    #[test]
    fn old_logs_without_worktree_fields_still_load() {
        let store = store();
        std::fs::create_dir_all(&store.dir).unwrap();
        std::fs::write(
            store.path("old"),
            concat!(
                r#"{"type":"header","id":"old","goal":"g","provider":"anthropic","model":"m","created_ms":1}"#,
                "\n",
                r#"{"type":"state","scope":"a","pending":null,"allowed_commands":[],"rules_digest":null,"tail":null}"#,
                "\n"
            ),
        )
        .unwrap();
        let (header, thread, _) = store.load("old").unwrap();
        assert_eq!((header.worktree, thread.scope.as_str()), (None, "a"));
    }

    fn user(text: &str) -> Message {
        Message {
            role: Role::User,
            content: vec![ContentBlock::Text {
                text: text.to_string(),
            }],
            raw: None,
        }
    }

    fn assistant() -> Message {
        Message {
            role: Role::Assistant,
            content: vec![ContentBlock::Text {
                text: "ok".to_string(),
            }],
            raw: Some(RawTurn {
                provider: Provider::Anthropic,
                items: vec![json!({ "type": "thinking", "thinking": "", "signature": "s" })],
            }),
        }
    }

    #[test]
    fn round_trip_keeps_messages_raw_tail_and_state() {
        let store = store();
        let mut thread = AgentThread::new("t1".to_string(), "a".to_string(), "g".to_string());
        store.create(&header("t1"), &thread).unwrap();
        thread.messages = vec![user("one"), assistant(), user("two")];
        thread.scope = ".".to_string();
        thread.base_scope = Some("a".to_string());
        thread.scope_grants.insert("b".to_string());
        thread.allowed_commands.insert(vec!["make".to_string()]);
        thread
            .allowed_mcp_tools
            .insert(("docs".to_string(), "search".to_string()));
        thread.allowed_web_hosts.insert("example.com".to_string());
        thread.pending = Some(Pending::Child {
            step: ToolStep {
                head: ToolCall {
                    id: "c1".to_string(),
                    name: "write_file".to_string(),
                    input: json!({}),
                },
                rest: ["d2", "d3"]
                    .map(|id| ToolCall {
                        id: id.to_string(),
                        name: "delegate".to_string(),
                        input: json!({}),
                    })
                    .to_vec(),
                results: vec![],
                // Parallel `delegate` calls that ran with the head keep their place.
                ahead: vec![
                    crate::agent::Ahead::Done {
                        result: crate::llm::ContentBlock::ToolResult {
                            tool_use_id: "d2".to_string(),
                            content: "done".to_string(),
                            is_error: false,
                        },
                    },
                    crate::agent::Ahead::Waiting {
                        call: "d3".to_string(),
                        child: "kid3".to_string(),
                        child_call: Some("k1".to_string()),
                        approval: Approval::Command {
                            argv: vec!["ls".to_string()],
                        },
                    },
                ],
            },
            approval: Approval::Command {
                argv: vec!["make".to_string()],
            },
            child: ChildRef {
                id: "child".to_string(),
                call_id: Some("d1".to_string()),
            },
        });
        thread.plan = true;
        thread.todos = vec![TodoItem {
            text: "write tests".to_string(),
            status: crate::agent::TodoStatus::InProgress,
        }];
        let saved = store.save(&mut thread, 0).unwrap();
        assert_eq!(saved, 2);

        // The trailing user message changes before it is sent; the log stays append-only.
        thread.messages[2] = user("two, edited");
        thread.messages.push(assistant());
        let saved = store.save(&mut thread, saved).unwrap();
        assert_eq!(saved, 4);

        let (h, loaded, loaded_saved) = store.load("t1").unwrap();
        assert_eq!(h, header("t1"));
        assert_eq!(loaded_saved, 4);
        assert_eq!(loaded.messages, thread.messages);
        assert_eq!(loaded.scope, ".");
        assert_eq!(loaded.pending, thread.pending);
        assert_eq!(loaded.allowed_commands, thread.allowed_commands);
        assert_eq!(loaded.allowed_mcp_tools, thread.allowed_mcp_tools);
        assert_eq!(loaded.allowed_web_hosts, thread.allowed_web_hosts);
        assert_eq!(loaded.base_scope, thread.base_scope);
        assert_eq!(loaded.scope_grants, thread.scope_grants);
        assert!(loaded.plan);
        assert_eq!(loaded.todos, thread.todos);
    }

    #[test]
    fn transitions_are_saved_once_and_replayed_in_order() {
        use crate::agent::{RunEvent, RunMachine};
        let store = store();
        let mut thread = AgentThread::new("t1".to_string(), "a".to_string(), "g".to_string());
        store.create(&header("t1"), &thread).unwrap();
        thread.run.start(false);
        thread.run.apply(RunEvent::Send).unwrap();
        thread.run.apply(RunEvent::EndTurn).unwrap();
        let saved = store.save(&mut thread, 0).unwrap();
        assert!(thread.run.unsaved().is_empty());
        thread.run.start(false);
        thread.run.apply(RunEvent::Command).unwrap();
        thread.run.apply(RunEvent::CommandDone).unwrap();
        store.save(&mut thread, saved).unwrap();
        let log = store.transitions("t1").unwrap();
        assert_eq!(log.len(), 4);
        assert_eq!(RunMachine::replay(&log), Ok(4));
        // A log with no transition records replays to nothing and still opens.
        let (_, loaded, _) = store.load("t1").unwrap();
        assert!(loaded.run.unsaved().is_empty());
    }

    #[test]
    fn a_log_from_before_the_turn_record_still_loads() {
        let store = store();
        let mut thread = AgentThread::new("t1".to_string(), "a".to_string(), "g".to_string());
        store.create(&header("t1"), &thread).unwrap();
        let saved = store.save(&mut thread, 0).unwrap();
        let log = std::fs::read_to_string(store.path("t1")).unwrap();
        assert!(
            !log.contains("\"turn\"") && !log.contains("step_results"),
            "{log}"
        );
        assert_eq!(store.load("t1").unwrap().1.turn, None);
        thread.begin_turn();
        store.save(&mut thread, saved).unwrap();
        let (_, loaded, _) = store.load("t1").unwrap();
        assert!(loaded.turn.is_some());
        assert_eq!(loaded.turn, thread.turn);
    }

    #[test]
    fn a_refused_pending_record_opens_as_an_interrupted_run() {
        use crate::agent::RunMachine;
        let store = store();
        let mut thread = AgentThread::new("t1".into(), ".".into(), "g".into());
        store.create(&header("t1"), &thread).unwrap();
        for event in [RunEvent::Send, RunEvent::ToolUse, RunEvent::NeedsApproval] {
            thread.run.apply(event).unwrap();
        }
        let input = json!({ "argv": ["make"] });
        thread.push_user_blocks(vec![ContentBlock::Text { text: "go".into() }]);
        thread.messages.push(Message {
            role: Role::Assistant,
            content: vec![ContentBlock::ToolUse {
                id: "c1".into(),
                name: "run_command".into(),
                input: input.clone(),
            }],
            raw: None,
        });
        thread.pending = Some(Pending::UserCommand {
            call: ToolCall {
                id: "c1".into(),
                name: "run_command".into(),
                input,
            },
            approval: Approval::Command {
                argv: vec!["make".into()],
            },
        });
        store.save(&mut thread, 0).unwrap();
        // A record that no code writes: a wait without its call.
        let path = store.path("t1");
        let log = std::fs::read_to_string(&path).unwrap();
        let (head, last) = log.trim_end().rsplit_once('\n').unwrap();
        let mut state: serde_json::Value = serde_json::from_str(last).unwrap();
        state["pending"]["calls"] = json!([]);
        std::fs::write(&path, format!("{head}\n{state}\n")).unwrap();

        let (_, mut loaded, saved) = store.load("t1").unwrap();
        assert!(loaded.pending.is_none());
        assert!(matches!(
            &loaded.messages.last().unwrap().content[..],
            [ContentBlock::ToolResult { tool_use_id, is_error: true, .. }] if tool_use_id == "c1"
        ));
        assert!(matches!(
            &loaded.notices[..],
            [ThreadNotice { event: AgentEvent::Notice { text }, .. }] if text.contains("no tool call")
        ));
        store.save(&mut loaded, saved).unwrap();
        let log = store.transitions("t1").unwrap();
        assert_eq!(log.last().map(|t| t.event), Some(RunEvent::Interrupted));
        assert_eq!(RunMachine::replay(&log), Ok(4));
    }

    #[test]
    fn old_pending_records_open_and_impossible_ones_are_dropped() {
        let call = json!({ "id": "c1", "name": "write_file", "input": {} });
        let record = |extra: serde_json::Value| {
            let mut base = json!({
                "calls": [call.clone()],
                "results": [],
                "approval": { "kind": "command", "argv": ["make"] },
            });
            base.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            serde_json::from_value::<PendingRecord>(base).unwrap()
        };
        assert!(matches!(
            Pending::try_from(record(json!({ "child_thread": "kid" }))),
            Ok(Pending::Child {
                child: ChildRef { call_id: None, .. },
                ..
            })
        ));
        assert!(matches!(
            Pending::try_from(record(json!({ "user_command": true }))),
            Ok(Pending::UserCommand { .. })
        ));
        assert!(matches!(
            Pending::try_from(record(json!({}))),
            Ok(Pending::Agent { .. })
        ));
        assert!(matches!(
            Pending::try_from(record(json!({ "turn_gate": true }))),
            Ok(Pending::TurnGate { .. })
        ));
        assert!(
            Pending::try_from(record(json!({ "turn_gate": true, "child_thread": "k" }))).is_err()
        );
        assert!(Pending::try_from(record(json!({ "calls": [] }))).is_err());
        assert!(
            Pending::try_from(record(
                json!({ "user_command": true, "child_thread": "kid" })
            ))
            .is_err()
        );
    }

    #[test]
    fn create_keeps_the_history_a_fork_starts_with() {
        let store = store();
        let mut thread = AgentThread::new("f1".to_string(), "a".to_string(), "g".to_string());
        thread.messages = vec![user("one"), assistant()];
        store.create(&header("f1"), &thread).unwrap();
        let (_, loaded, saved) = store.load("f1").unwrap();
        assert_eq!((loaded.messages.len(), saved), (2, 2));
        thread.messages.extend([user("two"), assistant()]);
        store.save(&mut thread, saved).unwrap();
        assert_eq!(store.load("f1").unwrap().1.messages, thread.messages);
    }

    #[test]
    fn torn_last_line_is_ignored_but_middle_corruption_fails() {
        let store = store();
        let mut thread = AgentThread::new("t2".to_string(), ".".to_string(), "g".to_string());
        store.create(&header("t2"), &thread).unwrap();
        thread.messages = vec![user("one"), assistant()];
        store.save(&mut thread, 0).unwrap();
        let path = store.path("t2");
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        file.write_all(b"{\"type\":\"message\",\"mess").unwrap();
        assert_eq!(store.load("t2").unwrap().1.messages.len(), 2);

        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(
            &path,
            text.replacen("\"type\":\"message\"", "\"type\":\"bogus\"", 1),
        )
        .unwrap();
        assert!(matches!(
            store.load("t2"),
            Err(StoreError::Corrupt { line: 3, .. })
        ));
    }

    /// A saved thread with two final messages and `torn` appended to its log.
    fn torn_log(store: &ThreadStore, id: &str, torn: &[u8]) -> (AgentThread, usize) {
        let mut thread = AgentThread::new(id.to_string(), ".".to_string(), "g".to_string());
        store.create(&header(id), &thread).unwrap();
        thread.messages = vec![user("one"), assistant()];
        let saved = store.save(&mut thread, 0).unwrap();
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(store.path(id))
            .unwrap();
        file.write_all(torn).unwrap();
        (thread, saved)
    }

    #[test]
    fn a_save_after_a_torn_last_line_keeps_the_thread_loadable() {
        let store = store();
        let (mut thread, saved) = torn_log(&store, "t7", b"{\"type\":\"message\",\"mess");
        thread.messages.extend([user("two"), assistant()]);
        let saved = store.save(&mut thread, saved).unwrap();
        let (_, loaded, loaded_saved) = store.load("t7").unwrap();
        assert_eq!(loaded.messages, thread.messages);
        assert_eq!(loaded_saved, saved);
        let text = std::fs::read_to_string(store.path("t7")).unwrap();
        assert!(!text.contains("\"mess{"), "the fragment is gone: {text}");
    }

    #[test]
    fn a_header_change_after_a_torn_last_line_keeps_the_thread_loadable() {
        let store = store();
        let (thread, _) = torn_log(&store, "t10", b"{\"type\":\"mess");
        let changed = ThreadHeader {
            title: Some("named".to_string()),
            ..header("t10")
        };
        store.set_header(&changed).unwrap();
        let (loaded_header, loaded, _) = store.load("t10").unwrap();
        assert_eq!(loaded_header, changed);
        assert_eq!(loaded.messages, thread.messages);
    }

    #[test]
    fn a_tear_inside_a_character_opens_and_saves() {
        let store = store();
        let record = "{\"type\":\"message\",\"text\":\"é";
        let torn = &record.as_bytes()[..record.len() - 1];
        let (mut thread, saved) = torn_log(&store, "t8", torn);
        assert_eq!(store.load("t8").unwrap().1.messages.len(), 2);
        assert_eq!(store.header("t8").unwrap(), header("t8"));
        assert_eq!(store.list().unwrap(), [header("t8")]);
        thread.messages.extend([user("two"), assistant()]);
        store.save(&mut thread, saved).unwrap();
        assert_eq!(store.load("t8").unwrap().1.messages, thread.messages);
    }

    #[test]
    fn a_complete_last_record_without_a_newline_is_kept() {
        let store = store();
        let (mut thread, saved) = torn_log(&store, "t9", b"");
        let path = store.path("t9");
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.trim_end()).unwrap();
        thread.messages.extend([user("two"), assistant()]);
        store.save(&mut thread, saved).unwrap();
        assert_eq!(store.load("t9").unwrap().1.messages, thread.messages);
    }

    #[test]
    fn a_thread_has_one_writer_until_the_lock_is_dropped() {
        let store = store();
        let thread = AgentThread::new("l1".to_string(), ".".to_string(), "g".to_string());
        store.create(&header("l1"), &thread).unwrap();
        let held = store.lock("l1").unwrap();
        let err = store.lock("l1").unwrap_err();
        assert!(matches!(err, StoreError::Locked { .. }), "{err}");
        assert_eq!(
            err.to_string(),
            "thread `l1` is open in another process",
            "the words the frontends show"
        );
        let shared = held.share().unwrap();
        drop(held);
        assert!(
            matches!(store.lock("l1"), Err(StoreError::Locked { .. })),
            "a shared handle keeps the lock"
        );
        drop(shared);
        let again = store.lock("l1").unwrap();
        drop(again);
        assert!(store.list().unwrap().len() == 1, "the lock file is no log");
    }

    #[test]
    fn locking_needs_a_saved_thread_and_a_real_id() {
        let store = store();
        std::fs::create_dir_all(&store.dir).unwrap();
        for id in ["missing", "../x", ""] {
            assert!(matches!(store.lock(id), Err(StoreError::NotFound { .. })));
        }
        assert_eq!(std::fs::read_dir(&store.dir).unwrap().count(), 0);
    }

    #[test]
    fn removing_a_thread_removes_its_lock_file() {
        let store = store();
        let thread = AgentThread::new("l2".to_string(), ".".to_string(), "g".to_string());
        store.create(&header("l2"), &thread).unwrap();
        drop(store.lock("l2").unwrap());
        assert!(store.lock_path("l2").is_file());
        store.remove("l2").unwrap();
        assert!(!store.lock_path("l2").exists());
    }

    #[test]
    fn a_failed_create_removes_the_new_worktree_and_branch() {
        use crate::agent::worktree::NewWorktree;
        use crate::agent::worktree::tests::{git, git_repo};
        let root = git_repo("create-fails");
        let worktree = WorktreeHelpers::create(NewWorktree {
            root: &root,
            thread_id: "w1",
            from: None,
        })
        .unwrap()
        .unwrap();
        // A file where the threads folder should be: writing the log fails.
        let data = UserState::ensure(&root).unwrap();
        std::fs::write(data.join("threads"), "").unwrap();
        let store = ThreadStore::new(&root);
        let header = ThreadHeader {
            worktree: Some(worktree.clone()),
            ..header("w1")
        };
        let thread = AgentThread::new("w1".to_string(), ".".to_string(), "g".to_string());
        assert!(store.create(&header, &thread).is_err());
        assert!(!WorktreeHelpers::exists(&root, &worktree));
        assert_eq!(git(&root, &["branch", "--list", "connor/w1"]), "");
    }

    #[test]
    fn create_twice_fails_and_list_returns_headers() {
        let store = store();
        let thread = AgentThread::new("t3".to_string(), ".".to_string(), "g".to_string());
        store.create(&header("t3"), &thread).unwrap();
        assert!(matches!(
            store.create(&header("t3"), &thread),
            Err(StoreError::Exists { .. })
        ));
        assert!(matches!(
            store.load("nope"),
            Err(StoreError::NotFound { .. })
        ));
        assert_eq!(store.list().unwrap(), [header("t3")]);
    }

    #[test]
    fn notices_are_logged_once_and_load_where_they_happened() {
        let store = store();
        let mut thread = AgentThread::new("n1".into(), ".".into(), "g".into());
        store.create(&header("n1"), &thread).unwrap();
        let text = |role, text: &str| Message {
            role,
            content: vec![ContentBlock::Text {
                text: text.to_string(),
            }],
            raw: None,
        };
        let notice = |text: &str| AgentEvent::Notice {
            text: text.to_string(),
        };
        thread.messages.push(text(Role::User, "hi"));
        thread.note(&notice("first"));
        // Usage is in the state record, not a notice line.
        thread.note(&AgentEvent::Usage {
            usage: Usage::default(),
            millis: 0,
        });
        thread.speed.add(80, 2_000);
        thread.messages.push(text(Role::Assistant, "ok"));
        thread.note(&AgentEvent::StepLimit { steps: 3 });
        let saved = store.save(&mut thread, 0).unwrap();
        // A second save writes no notice again.
        let saved = store.save(&mut thread, saved).unwrap();
        thread.note(&notice("later"));
        store.save(&mut thread, saved).unwrap();
        let (_, loaded, saved) = store.load("n1").unwrap();
        let at: Vec<(usize, &AgentEvent)> =
            loaded.notices.iter().map(|n| (n.at, &n.event)).collect();
        assert_eq!(
            at,
            [
                (1, &notice("first")),
                (2, &AgentEvent::StepLimit { steps: 3 }),
                (2, &notice("later"))
            ]
        );
        assert_eq!(loaded.notices_saved, 3);
        assert_eq!(loaded.speed.per_second(), Some(40.0));

        // Notices of messages that compaction removed are dropped on load.
        let mut compacted = loaded;
        compacted.compacted_messages = 2;
        compacted.messages.clear();
        store.save(&mut compacted, saved).unwrap();
        let (_, reloaded, _) = store.load("n1").unwrap();
        assert_eq!(reloaded.notices.len(), 2);
    }

    #[test]
    fn a_log_without_notice_records_still_loads_with_its_tokens() {
        let store = store();
        std::fs::create_dir_all(&store.dir).unwrap();
        let header = serde_json::to_string(&Record::Header(Box::new(header("old")))).unwrap();
        let message = r#"{"type":"message","message":{"role":"user","content":[{"type":"text","text":"[command] $ ls\nexit 0\na"}]}}"#;
        let state = r#"{"type":"state","scope":".","pending":null,"allowed_commands":[],"rules_digest":null,"context_tokens":257,"usage":{"input_tokens":200,"output_tokens":57,"cache_read_tokens":0,"cache_write_tokens":0},"tail":null}"#;
        std::fs::write(store.path("old"), format!("{header}\n{message}\n{state}\n")).unwrap();
        let (_, thread, saved) = store.load("old").unwrap();
        assert_eq!(saved, 1);
        assert!(thread.notices.is_empty());
        assert_eq!(
            (thread.context_tokens, thread.usage.output_tokens),
            (257, 57)
        );
        assert_eq!(thread.speed.per_second(), None, "an old log has no times");
    }

    #[test]
    fn set_header_changes_the_model_for_load_and_list() {
        let store = store();
        let mut thread = AgentThread::new("t4".to_string(), ".".to_string(), "g".to_string());
        store.create(&header("t4"), &thread).unwrap();
        store.save(&mut thread, 0).unwrap();
        let changed = ThreadHeader {
            provider: "openrouter".to_string(),
            model: "openai/gpt-5-nano".to_string(),
            ..header("t4")
        };
        store.set_header(&changed).unwrap();
        store.save(&mut thread, 0).unwrap();
        assert_eq!(store.load("t4").unwrap().0, changed);
        assert_eq!(store.list().unwrap(), [changed]);
        assert!(matches!(
            store.set_header(&header("missing")),
            Err(StoreError::NotFound { .. })
        ));
    }

    #[test]
    fn goal_and_title_headers_append_and_the_last_one_wins() {
        let store = store();
        let thread = AgentThread::new("t5".to_string(), "a".to_string(), "g".to_string());
        store.create(&header("t5"), &thread).unwrap();
        let retitled = ThreadHeader {
            goal: "ship /goal".to_string(),
            title: Some("Inspect commands".to_string()),
            ..header("t5")
        };
        store.set_header(&retitled).unwrap();
        let (loaded, thread, _) = store.load("t5").unwrap();
        assert_eq!(loaded, retitled);
        assert_eq!(thread.goal, "ship /goal", "the model sees the new goal");
        assert_eq!(
            store.header("t5").unwrap().title.as_deref(),
            Some("Inspect commands")
        );
        let text = std::fs::read_to_string(store.path("t5")).unwrap();
        assert_eq!(
            text.matches(HEADER_LINE).count(),
            2,
            "appended, not rewritten"
        );
        assert!(
            !serde_json::to_string(&header("t5"))
                .unwrap()
                .contains("title"),
            "no title = no field"
        );
    }

    #[test]
    fn titles_are_cleaned_and_labels_fall_back_to_the_goal() {
        assert_eq!(
            ThreadHeader::clean_title("  Fix\n the   gate "),
            Some("Fix the gate".to_string())
        );
        assert_eq!(ThreadHeader::clean_title(" - "), None);
        assert_eq!(ThreadHeader::clean_title(""), None);
        assert_eq!(
            ThreadHeader::clean_title(&"x".repeat(500)).map(|t| t.len()),
            Some(MAX_TITLE_CHARS)
        );
        let mut h = header("t6");
        assert_eq!(h.label(), Some("g"));
        h.title = Some("Named".to_string());
        assert_eq!(h.label(), Some("Named"));
        h.title = None;
        h.goal = "  ".to_string();
        assert_eq!(h.label(), None);
    }

    #[test]
    fn summaries_show_blocked_done_and_idle() {
        let store = store();
        let mut thread = AgentThread::new("t".into(), ".".into(), String::new());
        store.create(&header("t"), &thread).unwrap();
        let status = |store: &ThreadStore| store.summaries().unwrap()[0].status;
        assert_eq!(status(&store), ThreadRunStatus::Idle);
        thread.run.apply(RunEvent::Send).unwrap();
        thread.run.apply(RunEvent::EndTurn).unwrap();
        let saved = store.save(&mut thread, 0).unwrap();
        assert_eq!(status(&store), ThreadRunStatus::Done, "finished, not seen");
        std::thread::sleep(std::time::Duration::from_millis(5));
        store.mark_seen("t");
        assert_eq!(status(&store), ThreadRunStatus::Idle, "seen");
        thread.pending = Some(Pending::UserCommand {
            call: ToolCall {
                id: "c".into(),
                name: "run_command".into(),
                input: serde_json::json!({}),
            },
            approval: Approval::Command {
                argv: vec!["make".into()],
            },
        });
        store.save(&mut thread, saved).unwrap();
        assert_eq!(status(&store), ThreadRunStatus::Blocked);
    }

    #[test]
    fn a_run_that_ended_on_a_model_error_is_error_until_seen() {
        let store = store();
        let mut thread = AgentThread::new("t".into(), ".".into(), String::new());
        store.create(&header("t"), &thread).unwrap();
        thread.run.apply(RunEvent::Send).unwrap();
        thread.run.apply(RunEvent::ModelError).unwrap();
        store.save(&mut thread, 0).unwrap();
        let status = |store: &ThreadStore| store.summaries().unwrap()[0].status;
        assert_eq!(status(&store), ThreadRunStatus::Error);
        std::thread::sleep(std::time::Duration::from_millis(5));
        store.mark_seen("t");
        assert_eq!(status(&store), ThreadRunStatus::Idle, "seen");
    }

    #[test]
    fn a_note_does_not_hide_how_the_run_ended_and_a_seen_run_stays_seen() {
        let store = store();
        let mut thread = AgentThread::new("t".into(), ".".into(), String::new());
        store.create(&header("t"), &thread).unwrap();
        thread.run.apply(RunEvent::Send).unwrap();
        thread.run.apply(RunEvent::ModelError).unwrap();
        let saved = store.save(&mut thread, 0).unwrap();
        thread.add_context("stopped by lead");
        let saved = store.save(&mut thread, saved).unwrap();
        let status = |store: &ThreadStore| store.summaries().unwrap()[0].status;
        assert_eq!(status(&store), ThreadRunStatus::Error);
        std::thread::sleep(std::time::Duration::from_millis(5));
        store.mark_seen("t");
        std::thread::sleep(std::time::Duration::from_millis(5));
        thread.add_context("another note");
        store.save(&mut thread, saved).unwrap();
        assert_eq!(status(&store), ThreadRunStatus::Idle);
    }

    /// The log ends inside a run: with its process gone, the run failed.
    #[test]
    fn a_run_that_stopped_with_its_process_is_an_error() {
        let store = store();
        let mut thread = AgentThread::new("t".into(), ".".into(), String::new());
        store.create(&header("t"), &thread).unwrap();
        thread.run.apply(RunEvent::Send).unwrap();
        let saved = store.save(&mut thread, 0).unwrap();
        let status = |store: &ThreadStore| store.summaries().unwrap()[0].status;
        let lock = store.lock("t").unwrap();
        assert_eq!(status(&store), ThreadRunStatus::Idle, "it runs elsewhere");
        drop(lock);
        // The child of another test can hold a copy of the lock for a moment (`LOCK_RETRIES`).
        for _ in 0..LOCK_RETRIES {
            if status(&store) != ThreadRunStatus::Idle {
                break;
            }
            std::thread::sleep(LOCK_RETRY_WAIT);
        }
        assert_eq!(status(&store), ThreadRunStatus::Error);
        thread.parked_wait = Some(ParkedWait {
            call_id: "w".into(),
            ids: vec!["k".into()],
            all: false,
            started_ms: 1,
            deadline_ms: 2,
            timeout_secs: 1,
        });
        store.save(&mut thread, saved).unwrap();
        assert_eq!(status(&store), ThreadRunStatus::Idle, "it waits for Resume");
    }

    #[test]
    fn a_blocked_child_blocks_only_the_parents_that_wait_for_it() {
        use crate::agent::{CliRunState, CliStateReport};
        let store = store();
        let states = CliStates::new(&store.root);
        let approval = Approval::Command {
            argv: vec!["make".into()],
        };
        let call = || ToolCall {
            id: "c".into(),
            name: "run_command".into(),
            input: serde_json::json!({}),
        };
        let delegated = |id: &str, parent: &str| ThreadHeader {
            origin: ThreadOrigin::Delegated {
                parent: parent.into(),
                call: "call".into(),
            },
            ..header(id)
        };
        let forked = ThreadHeader {
            origin: ThreadOrigin::Forked { parent: "o".into() },
            ..header("f")
        };
        // `p`, a live CLI turn, waits for `m`, which has the request of `c`. `old` started
        // `c2` in a turn that is over; `o` was forked.
        for (header, pending) in [
            (header("p"), None),
            (
                delegated("m", "p"),
                Some(Pending::Child {
                    step: ToolStep {
                        head: call(),
                        rest: Vec::new(),
                        results: Vec::new(),
                        ahead: Vec::new(),
                    },
                    approval: approval.clone(),
                    child: ChildRef {
                        id: "c".into(),
                        call_id: None,
                    },
                }),
            ),
            (
                delegated("c", "m"),
                Some(Pending::UserCommand {
                    call: call(),
                    approval: approval.clone(),
                }),
            ),
            (header("old"), None),
            (
                delegated("c2", "old"),
                Some(Pending::UserCommand {
                    call: call(),
                    approval: approval.clone(),
                }),
            ),
            (header("o"), None),
            (
                forked,
                Some(Pending::UserCommand {
                    call: call(),
                    approval: approval.clone(),
                }),
            ),
        ] {
            let mut thread = AgentThread::new(header.id.clone(), ".".into(), String::new());
            store.create(&header, &thread).unwrap();
            thread.pending = pending;
            store.save(&mut thread, 0).unwrap();
        }
        states
            .apply("p", &CliStateReport::now(CliRunState::Working, None))
            .unwrap();
        states.set_waiting_children("p", &["m".into()]).unwrap();
        // Left behind by a turn that is over.
        states.set_waiting_children("old", &["c2".into()]).unwrap();
        let _live = store.lock("p").unwrap();
        let rows = store.summaries().unwrap();
        let status = |id: &str| rows.iter().find(|r| r.header.id == id).unwrap().status;
        for id in ["c", "m", "p", "c2", "f"] {
            assert_eq!(status(id), ThreadRunStatus::Blocked, "{id}");
        }
        assert_eq!(status("old"), ThreadRunStatus::Idle, "its turn is over");
        assert_eq!(status("o"), ThreadRunStatus::Idle, "a fork is separate");
    }

    #[test]
    fn summaries_carry_preview_last_activity_and_scope_newest_first() {
        let store = store();
        let empty = AgentThread::new("e1".into(), "apps/web".into(), String::new());
        store
            .create(
                &ThreadHeader {
                    goal: String::new(),
                    ..header("e1")
                },
                &empty,
            )
            .unwrap();
        let mut busy = AgentThread::new("b1".into(), ".".into(), String::new());
        store
            .create(
                &ThreadHeader {
                    goal: String::new(),
                    created_ms: 2,
                    ..header("b1")
                },
                &busy,
            )
            .unwrap();
        busy.push_user_blocks(vec![
            ContentBlock::Text {
                text: "[context] [file a.rs]\nfn a() {}".into(),
            },
            ContentBlock::Text {
                text: format!("  Fix\n the   parser {}", "x".repeat(200)),
            },
        ]);
        // Only the trailing (unsent) user message: the preview comes from the state tail.
        store.save(&mut busy, 0).unwrap();
        let rows = store.summaries().unwrap();
        let busy_row = rows.iter().find(|r| r.header.id == "b1").unwrap();
        let preview = busy_row.preview.as_deref().unwrap();
        assert!(preview.starts_with("Fix the parser xxx"), "{preview}");
        assert!(preview.ends_with('…'));
        assert_eq!(preview.chars().count(), MAX_PREVIEW_CHARS);
        assert_eq!(busy_row.label(), Some(preview), "no goal = the preview");
        let empty_row = rows.iter().find(|r| r.header.id == "e1").unwrap();
        assert_eq!(empty_row.preview, None);
        assert_eq!(busy_row.last_reply, None, "no reply yet");
        assert_eq!(empty_row.label(), None);
        assert_eq!(empty_row.scope.as_deref(), Some("apps/web"));
        assert!(empty_row.last_ms > 1_000_000, "a real save time");

        // A final message keeps the preview; newest activity sorts first.
        busy.messages.push(Message {
            role: Role::Assistant,
            content: vec![ContentBlock::Text { text: "ok".into() }],
            raw: None,
        });
        std::thread::sleep(std::time::Duration::from_millis(5));
        store.save(&mut busy, 0).unwrap();
        let rows = store.summaries().unwrap();
        assert_eq!(rows[0].header.id, "b1");
        assert!(rows[0].last_ms > rows[1].last_ms);
        assert!(rows[0].preview.as_deref().unwrap().starts_with("Fix the"));
        assert_eq!(
            rows[0].last_reply.as_deref(),
            Some("ok"),
            "the newest reply, from the tail"
        );
        let json = serde_json::to_value(&rows[1]).unwrap();
        assert_eq!(json["id"], "e1", "the header fields stay at the top level");
        assert!(json.get("preview").is_none());
    }

    #[test]
    fn old_logs_without_save_times_still_list_and_load() {
        let store = store();
        std::fs::create_dir_all(&store.dir).unwrap();
        let old = [
            json!({"type": "header", "id": "old", "goal": "", "provider": "anthropic",
                "model": "m", "created_ms": 5}),
            json!({"type": "message", "message": {"role": "user",
                "content": [{"type": "text", "text": "hello   there"}]}}),
            json!({"type": "message", "message": {"role": "assistant",
                "content": [{"type": "text", "text": "hi"}]}}),
            json!({"type": "state", "scope": "crates/x", "pending": null,
                "allowed_commands": [], "rules_digest": null, "tail": null}),
        ]
        .map(|v| v.to_string())
        .join("\n");
        std::fs::write(store.path("old"), old).unwrap();
        let (_, thread, _) = store.load("old").unwrap();
        assert_eq!(thread.messages.len(), 2);
        let rows = store.summaries().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].preview.as_deref(), Some("hello there"));
        assert_eq!(
            rows[0].last_reply.as_deref(),
            Some("hi"),
            "a saved reply when the tail is empty"
        );
        assert_eq!(rows[0].scope.as_deref(), Some("crates/x"));
        assert!(
            rows[0].last_ms > 5,
            "the file time stands in: {}",
            rows[0].last_ms
        );
    }
}
