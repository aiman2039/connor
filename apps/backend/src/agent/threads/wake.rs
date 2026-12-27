//! Wake on child done (#780): a per-lead switch, off by default, that only the user sets
//! (`POST /api/agent/threads/{id}/wake`, `/wake on|off` in the web and `connor tui`, the
//! `/wake` in `connor tui`). No tool sets it.
//!
//! When it is on and one of the lead's spawned children ends (done, error or stopped),
//! the process that ran the child adds a note to the lead's queue (`QueuedFrom::Wake`,
//! one item: notes that come while it waits join it). After [`LeadWake::SETTLE`] it
//! starts that item as a lead run when [`LeadWake::ready`]: so children that end close
//! together give one run, and a lead that runs takes the item when its run ends done
//! (the #781 queue rule). The lead holds no run open while it waits.
//!
//! The wake never starts when the user must act first: a request waits for an approval,
//! the lead has an interrupted wait, another message waits before the wake item (a queue
//! kept after a restart, an error or a cancel), or the children's cost cap is reached.
//! The note then waits in the queue for the user, as after a restart: nothing drains
//! at start-up.

use std::time::Duration;

use super::queue::{QueuedFrom, ThreadQueue};
use super::store::{StoreError, ThreadHeader, ThreadOrigin, ThreadStore, ThreadSummary};
use crate::agent::AgentRunner;
use crate::agent::thread::RunEnd;

/// The first line of a wake item; each ended child adds one line below it.
const WAKE_HEAD: &str =
    "[wake on child done] Threads you started ended (read them with `read_thread`):";
/// An error note keeps at most this many characters of the error.
const ERROR_CHARS: usize = 200;

/// How a child's run ended, for its wake note. A pause for an approval or a hook block
/// is not an end: the child still waits for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChildEnd {
    Done,
    /// Stopped at the step limit.
    StepLimit,
    /// The run failed (the error's first line).
    Error(String),
    /// The user (or a lead's stop) cancelled the run.
    Stopped,
}

impl ChildEnd {
    /// The end of a run from its result; `None` when the child did not end.
    pub fn of<E: std::fmt::Display>(result: &Result<RunEnd, E>) -> Option<Self> {
        match result {
            Ok(RunEnd::Done(_)) => Some(Self::Done),
            Ok(RunEnd::StepLimit) => Some(Self::StepLimit),
            Ok(RunEnd::Cancelled) => Some(Self::Stopped),
            Ok(RunEnd::Paused(_) | RunEnd::Blocked(_)) => None,
            Err(err) => Some(Self::Error(err.to_string())),
        }
    }

    fn text(&self) -> String {
        match self {
            Self::Done => "done".to_string(),
            Self::StepLimit => "stopped at the step limit".to_string(),
            Self::Stopped => "stopped".to_string(),
            Self::Error(err) => {
                let first = err.lines().next().unwrap_or_default();
                let cut: String = first.chars().take(ERROR_CHARS).collect();
                format!("error: {cut}")
            }
        }
    }
}

pub struct LeadWake;

impl LeadWake {
    /// How long a child's end waits before it wakes the lead: other children that end in
    /// this time join the same run.
    pub const SETTLE: Duration = Duration::from_secs(2);

    /// Turns the switch of lead `id` on or off. Refused for a thread that is not a lead.
    /// Only a header record is appended, so a run of the lead may go on.
    pub fn set(store: &ThreadStore, id: &str, on: bool) -> Result<ThreadHeader, StoreError> {
        let header = store.header(id)?;
        if !header.orchestrate || header.origin != ThreadOrigin::Root {
            return Err(StoreError::NotLead { id: id.to_string() });
        }
        let header = ThreadHeader {
            wake_on_child_done: on,
            ..header
        };
        store.set_header(&header)?;
        Ok(header)
    }

    /// The note line of `child`, which ended so.
    pub fn note(child: &ThreadHeader, end: &ChildEnd) -> String {
        let name = child.title.as_deref().unwrap_or(&child.goal);
        format!("- thread `{}` ({name}): {}", child.id, end.text())
    }

    /// The end of the run of thread `child`: when it is a spawned child of a lead with
    /// the switch on, adds its note to the lead's queue and returns the lead's id (the
    /// caller tries to start it after [`Self::SETTLE`]). `None` otherwise.
    pub fn child_ended(
        store: &ThreadStore,
        child: &str,
        end: &ChildEnd,
    ) -> Result<Option<String>, StoreError> {
        let header = store.header(child)?;
        let ThreadOrigin::Spawned { parent, .. } = &header.origin else {
            return Ok(None);
        };
        if !store.header(parent)?.wake_on_child_done {
            return Ok(None);
        }
        ThreadQueue::open(store).push_wake(parent, WAKE_HEAD, &Self::note(&header, end))?;
        Ok(Some(parent.clone()))
    }

    /// True when the lead `lead`, which has no run (the caller holds its run lock), may
    /// start its wake item now: the switch is on, no request waits for the user, no
    /// interrupted wait waits for Resume, the first queued item is the wake item, and
    /// [`Self::within_cap`].
    pub fn ready(
        store: &ThreadStore,
        lead: &str,
        rows: &[ThreadSummary],
    ) -> Result<bool, StoreError> {
        let (header, thread, _) = store.load(lead)?;
        if !header.wake_on_child_done || thread.pending.is_some() || thread.parked_wait.is_some() {
            return Ok(false);
        }
        let first = ThreadQueue::open(store).items(lead)?.into_iter().next();
        if first.is_none_or(|q| q.from != QueuedFrom::Wake) {
            return Ok(false);
        }
        Ok(Self::within_cap(rows, lead))
    }

    /// False once the children of `lead` spent the user's cost cap (`threads.costCap`;
    /// `rows`: the thread list): a wake item then waits for the user, also at the end of
    /// a lead run.
    pub fn within_cap(rows: &[ThreadSummary], lead: &str) -> bool {
        !AgentRunner::cost_cap_reached(rows, lead)
    }
}

#[cfg(test)]
#[path = "wake_tests.rs"]
mod tests;
