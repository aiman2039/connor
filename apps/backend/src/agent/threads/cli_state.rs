//! State reports of threads that run on a CLI provider instance (`provider` =
//! `cli:<instance>`): the agent CLI's session id, for resuming, and its state (`working`,
//! `blocked`, `idle`), beside the log as `<id>.cli.json`.
//!
//! Each report carries a sequence number; a report not newer than the saved one is
//! dropped, so a late report cannot overwrite a newer state. Thread lists show `working`
//! or `blocked` from the report only while a process holds the thread's writer lock: a
//! crashed run does not stay `working`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::PoisonError;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use super::store::{ThreadRunStatus, ThreadStore};
use crate::scope::UserState;

/// The `provider` prefix of a thread header that runs on a CLI instance.
pub const CLI_PROVIDER_PREFIX: &str = "cli:";

/// Where a CLI thread's agent stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CliRunState {
    /// A turn is running.
    Working,
    /// The agent waits for a permission answer.
    Blocked,
    #[default]
    Idle,
}

/// What the agent's session runs on, as its own selectors say.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliModel {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// `None` = the agent offers no effort for this model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// The effort levels the agent offers for this model; empty = none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
}

/// The size and the cost of the agent's session, as the agent counts them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliUse {
    /// Tokens in the context now.
    pub context: u64,
    /// Tokens the context can hold; 0 = not known.
    #[serde(default)]
    pub window: u64,
    /// Millionths of a dollar for the whole session, turns before a restart included;
    /// `None` = the agent tells no cost (Codex).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub micro_usd: Option<u64>,
}

/// One state report from a CLI turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliStateReport {
    /// Increases with every report, across turns and processes.
    pub seq: u64,
    pub state: CliRunState,
    /// The agent's session id, once known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// The session's model and effort, once known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<CliModel>,
    /// The session's size and cost, once known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<CliUse>,
    /// The agent takes messages inside a turn.
    #[serde(default)]
    pub steers: bool,
}

/// Held while a lead's CLI run count (#783) is read and written.
static CLI_RUNS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The last sequence number handed out in this process.
static LAST_SEQ: AtomicU64 = AtomicU64::new(0);

impl CliStateReport {
    /// A report with the next sequence number: the time in microseconds, or one more than
    /// the last number when the clock did not move, so numbers rise across processes too.
    pub fn now(state: CliRunState, session_id: Option<String>) -> Self {
        let clock = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_micros()).unwrap_or(u64::MAX));
        let mut last = LAST_SEQ.load(Ordering::Relaxed);
        let seq = loop {
            let next = clock.max(last + 1);
            match LAST_SEQ.compare_exchange(last, next, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => break next,
                Err(seen) => last = seen,
            }
        };
        Self {
            seq,
            state,
            session_id,
            model: None,
            usage: None,
            steers: false,
        }
    }

    /// The same report with what the session runs on.
    pub fn with_model(self, model: Option<CliModel>) -> Self {
        Self { model, ..self }
    }

    /// The same report with the session's size and cost.
    pub fn with_usage(self, usage: Option<CliUse>) -> Self {
        Self { usage, ..self }
    }

    /// The same report with whether the agent takes messages inside a turn.
    pub fn with_steers(self, steers: bool) -> Self {
        Self { steers, ..self }
    }
}

/// What is saved for a CLI thread.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliThreadRecord {
    pub instance: String,
    /// The session to continue (`session/load`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default)]
    pub seq: u64,
    #[serde(default)]
    pub state: CliRunState,
    /// What the session ran on at the last report that said it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<CliModel>,
    /// The session's size and cost at the last report that said them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<CliUse>,
    /// What the thread's earlier sessions cost, in millionths of a dollar.
    #[serde(default)]
    pub earlier_micro_usd: u64,
    /// The agent takes messages inside a turn, as it said when its last turn started.
    #[serde(default)]
    pub steers: bool,
    /// What the session has of the lasting context (`acp::client::lasting`): a mark
    /// for each part's source.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub lasting: BTreeMap<String, String>,
}

impl CliThreadRecord {
    /// What all sessions of the thread cost; `None` when the agent told no cost.
    pub fn micro_usd(&self) -> Option<u64> {
        let now = self.usage.and_then(|u| u.micro_usd);
        (now.is_some() || self.earlier_micro_usd > 0)
            .then(|| self.earlier_micro_usd + now.unwrap_or_default())
    }

    /// A new session counts its cost from zero.
    fn enter(&mut self, session: &str) {
        if self.session_id.as_deref().is_some_and(|id| id != session) {
            self.earlier_micro_usd = self.micro_usd().unwrap_or_default();
            self.usage = None;
            self.lasting.clear();
        }
        self.session_id = Some(session.to_string());
    }

    /// The agent tells the cost only at the end of a turn: until then the last one stays.
    fn note_usage(&mut self, usage: CliUse) {
        let before = self.usage.and_then(|u| u.micro_usd);
        self.usage = Some(CliUse {
            micro_usd: usage.micro_usd.or(before),
            ..usage
        });
    }
}

/// The `<id>.cli.json` files of one thread store folder.
pub struct CliStates {
    dir: PathBuf,
}

impl CliStates {
    /// The folder of the main tree's thread logs.
    pub fn new(workspace_root: &Path) -> Self {
        Self {
            dir: UserState::dir(workspace_root).join("threads"),
        }
    }

    /// The instance of a `cli:<instance>` provider.
    pub fn instance_of(provider: &str) -> Option<&str> {
        provider
            .strip_prefix(CLI_PROVIDER_PREFIX)
            .filter(|i| !i.is_empty())
    }

    pub fn load(&self, id: &str) -> Option<CliThreadRecord> {
        Self::read(&self.path(id))
    }

    /// Starts the record of a new CLI thread.
    pub fn create(&self, id: &str, instance: &str) -> std::io::Result<()> {
        self.write(
            id,
            &CliThreadRecord {
                instance: instance.to_string(),
                ..CliThreadRecord::default()
            },
        )
    }

    /// Drops the agent's session so the next turn starts a new one (`/clear`); the cost so
    /// far stays in the record.
    pub fn clear_session(&self, id: &str) -> std::io::Result<()> {
        let Some(mut record) = self.load(id) else {
            return Ok(());
        };
        record.earlier_micro_usd = record.micro_usd().unwrap_or(record.earlier_micro_usd);
        record.usage = None;
        record.session_id = None;
        record.lasting.clear();
        self.write(id, &record)
    }

    /// Saves what the thread's session has of the lasting context now.
    pub fn set_lasting(&self, id: &str, sent: BTreeMap<String, String>) -> std::io::Result<()> {
        let mut record = self.load(id).unwrap_or_default();
        record.lasting = sent;
        self.write(id, &record)
    }

    /// Applies `report` unless an equal or newer one was applied. `Ok(false)` = dropped.
    pub fn apply(&self, id: &str, report: &CliStateReport) -> std::io::Result<bool> {
        let mut record = self.load(id).unwrap_or_default();
        if report.seq <= record.seq {
            return Ok(false);
        }
        record.seq = report.seq;
        record.state = report.state;
        if let Some(session) = &report.session_id {
            record.enter(session);
            record.steers = report.steers;
        }
        if let Some(model) = &report.model {
            record.model = Some(model.clone());
        }
        if let Some(usage) = report.usage {
            record.note_usage(usage);
        }
        self.write(id, &record)?;
        Ok(true)
    }

    /// `working` or `blocked` while a process holds the thread's writer lock and the last
    /// report says so; `None` otherwise (the log decides).
    pub(super) fn live_status(store: &ThreadStore, id: &str) -> Option<ThreadRunStatus> {
        let record = Self::read(&store.side_file(id, "cli.json"))?;
        let status = match record.state {
            CliRunState::Working => ThreadRunStatus::Working,
            CliRunState::Blocked => ThreadRunStatus::Blocked,
            CliRunState::Idle => return None,
        };
        Self::lock_held(&store.lock_path(id)).then_some(status)
    }

    /// The children that a live turn of thread `id` waits for (see
    /// [`Self::waiting_children`]).
    pub(super) fn delegating(store: &ThreadStore, id: &str) -> Vec<String> {
        std::fs::read(store.side_file(id, "delegating.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// The delegated children whose `delegate` MCP call (#670) waits, from
    /// `<id>.delegating.json`. Left over after a restart, they are the calls it cut short.
    pub fn waiting_children(&self, id: &str) -> Vec<String> {
        self.read_list(id, "delegating")
    }

    /// Saves the waiting children; an empty list removes the file.
    pub fn set_waiting_children(&self, id: &str, children: &[String]) -> std::io::Result<()> {
        self.write_list(id, "delegating", children)
    }

    /// The children a CLI lead's `wait_threads` MCP call (#783) waits on, from
    /// `<id>.lead_wait.json`. Left over after a restart, the call was cut short.
    pub fn lead_wait(&self, id: &str) -> Vec<String> {
        self.read_list(id, "lead_wait")
    }

    /// Saves the threads of the lead's wait; an empty list removes the file.
    pub fn set_lead_wait(&self, id: &str, threads: &[String]) -> std::io::Result<()> {
        self.write_list(id, "lead_wait", threads)
    }

    /// The runs of CLI children a lead started (#783), from `<lead>.cli_runs.json`.
    pub fn cli_runs(&self, lead: &str) -> u32 {
        std::fs::read(self.dir.join(format!("{lead}.cli_runs.json")))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Counts one more CLI child run of `lead` when fewer than `cap` ran: `Ok` with the
    /// runs counted now, `Err` with the runs so far when the cap is reached. A count that
    /// cannot be saved fails closed (`Err`).
    pub fn take_cli_run(&self, lead: &str, cap: u32) -> Result<u32, u32> {
        let _held = CLI_RUNS.lock().unwrap_or_else(PoisonError::into_inner);
        let runs = self.cli_runs(lead);
        if runs >= cap {
            return Err(runs);
        }
        self.write_runs(lead, runs + 1).map_err(|err| {
            tracing::warn!("cannot count the CLI runs of {lead}: {err}");
            runs
        })?;
        Ok(runs + 1)
    }

    /// Gives back a run [`Self::take_cli_run`] counted when the child did not start.
    pub fn give_back_cli_run(&self, lead: &str) {
        let _held = CLI_RUNS.lock().unwrap_or_else(PoisonError::into_inner);
        let runs = self.cli_runs(lead).saturating_sub(1);
        if let Err(err) = self.write_runs(lead, runs) {
            tracing::warn!("cannot count the CLI runs of {lead}: {err}");
        }
    }

    fn write_runs(&self, lead: &str, runs: u32) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let path = self.dir.join(format!("{lead}.cli_runs.json"));
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, runs.to_string())?;
        std::fs::rename(&tmp, &path)
    }

    fn read_list(&self, id: &str, kind: &str) -> Vec<String> {
        std::fs::read(self.dir.join(format!("{id}.{kind}.json")))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn write_list(&self, id: &str, kind: &str, children: &[String]) -> std::io::Result<()> {
        let path = self.dir.join(format!("{id}.{kind}.json"));
        if children.is_empty() {
            return match std::fs::remove_file(&path) {
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
                _ => Ok(()),
            };
        }
        std::fs::create_dir_all(&self.dir)?;
        let bytes = serde_json::to_vec(children).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, &path)
    }

    /// True while a process holds the writer lock at `path`.
    pub(super) fn lock_held(path: &Path) -> bool {
        let Ok(file) = std::fs::OpenOptions::new().write(true).open(path) else {
            return false;
        };
        matches!(file.try_lock(), Err(std::fs::TryLockError::WouldBlock))
    }

    fn path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.cli.json"))
    }

    fn read(path: &Path) -> Option<CliThreadRecord> {
        let bytes = std::fs::read(path).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn write(&self, id: &str, record: &CliThreadRecord) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let bytes = serde_json::to_vec_pretty(record).map_err(std::io::Error::other)?;
        let path = self.path(id);
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, &path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(seq: u64, state: CliRunState, session: Option<&str>) -> CliStateReport {
        CliStateReport {
            seq,
            state,
            session_id: session.map(str::to_string),
            model: None,
            usage: None,
            steers: false,
        }
    }

    #[test]
    fn the_cost_is_kept_during_a_turn_and_adds_up_over_sessions() {
        let mut record = CliThreadRecord::default();
        assert_eq!(record.micro_usd(), None);
        let usage = |context, micro_usd| CliUse {
            context,
            window: 200,
            micro_usd,
        };
        record.enter("a");
        record.note_usage(usage(10, Some(5)));
        // The session goes on: its cost is a running total.
        record.enter("a");
        record.note_usage(usage(20, None));
        assert_eq!(record.usage, Some(usage(20, Some(5))));
        record.note_usage(usage(20, Some(7)));
        assert_eq!(record.micro_usd(), Some(7));
        record.enter("b");
        assert_eq!((record.usage, record.micro_usd()), (None, Some(7)));
        record.note_usage(usage(3, Some(2)));
        assert_eq!(record.micro_usd(), Some(9));
    }

    #[test]
    fn older_reports_are_dropped_and_the_session_is_kept() {
        let repo = crate::scope::TestRepo::new("cli-state");
        let states = CliStates::new(&repo);
        states.create("t1", "claude-work").unwrap();
        assert!(
            states
                .apply("t1", &report(5, CliRunState::Working, Some("s1")))
                .unwrap()
        );
        assert!(
            states
                .apply("t1", &report(7, CliRunState::Blocked, None))
                .unwrap()
        );
        // A late report from before the newest one does not win.
        assert!(
            !states
                .apply("t1", &report(6, CliRunState::Idle, None))
                .unwrap()
        );
        assert!(
            !states
                .apply("t1", &report(7, CliRunState::Idle, None))
                .unwrap()
        );
        let record = states.load("t1").unwrap();
        assert_eq!(record.instance, "claude-work");
        assert_eq!(record.session_id.as_deref(), Some("s1"));
        assert_eq!(record.state, CliRunState::Blocked);
        assert_eq!(record.seq, 7);
        let first = CliStateReport::now(CliRunState::Working, None);
        let second = CliStateReport::now(CliRunState::Idle, None);
        assert!(second.seq > first.seq && first.seq > 7);
    }

    #[test]
    fn live_status_needs_the_writer_lock() {
        let repo = crate::scope::TestRepo::new("cli-state-live");
        let states = CliStates::new(&repo);
        states.create("t2", "codex").unwrap();
        states
            .apply("t2", &report(1, CliRunState::Blocked, None))
            .unwrap();
        let store = ThreadStore::new(&repo);
        // Nobody holds the lock: a crashed run is not shown as blocked.
        assert_eq!(CliStates::live_status(&store, "t2"), None);
        std::fs::create_dir_all(ThreadStore::locks_dir(&repo)).unwrap();
        let lock = std::fs::File::create(store.lock_path("t2")).unwrap();
        lock.try_lock().unwrap();
        assert_eq!(
            CliStates::live_status(&store, "t2"),
            Some(ThreadRunStatus::Blocked)
        );
        drop(lock);
        // A child process another test starts at this moment can hold a copy of the
        // handle until it runs its program: wait for the lock to end.
        let freed = (0..100).any(|_| {
            let free = CliStates::live_status(&store, "t2").is_none();
            if !free {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            free
        });
        assert!(freed, "the lock ended, so the status is no longer live");
        assert_eq!(CliStates::instance_of("cli:codex"), Some("codex"));
        assert_eq!(CliStates::instance_of("anthropic"), None);
    }
}
