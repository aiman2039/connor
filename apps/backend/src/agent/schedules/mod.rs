//! Scheduled runs (#784): user timers only. The user makes, edits, pauses and deletes
//! schedules (web, `connor tui` `/schedule`, `connor schedule`); no agent tool, repo file
//! or webhook makes one. Each schedule holds a scope, a prompt, an optional provider and
//! model, and a [`Timer`].
//!
//! Schedules live in `.connor-state/schedules.json` (git-ignored, this checkout only; agent
//! writes and sandboxed commands cannot touch `.connor-state/`), never in a repo file, so
//! a repo cannot schedule model calls. Only `connor serve` runs them: each due run starts a
//! new thread (see [`ScheduleBook::tick`] for the rules on missed runs and the cost cap).

mod store;
mod tick;
mod timer;

use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use store::{SCHEDULES_FILE, ScheduleBook, ScheduleMark, ScheduleStore};
pub use tick::{COST_WINDOW_MS, LATE_LIMIT_MS, TickInput};
pub use timer::{MIN_INTERVAL_MINUTES, Timer};

/// One schedule, as saved and as the API shows it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Schedule {
    /// 8 hex characters, made when the schedule is added.
    pub id: String,
    /// Unique among the schedules; the goal of each thread it starts.
    pub name: String,
    /// The folder (repo-relative) each run's thread is scoped to.
    pub scope: String,
    /// The first message of each run's thread.
    pub prompt: String,
    /// `None` = the server's default provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub provider: Option<String>,
    /// `None` = the provider's default model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub model: Option<String>,
    /// `every 30m`, `daily 09:00` or `weekly mon 09:00` (local time).
    #[cfg_attr(test, ts(type = "string"))]
    pub timer: Timer,
    /// A paused schedule does not run; resuming counts the next time from then.
    #[serde(default)]
    pub paused: bool,
    pub created_ms: u64,
    /// When it next comes due, in ms.
    pub next_ms: u64,
    /// The threads it started: the last 24 hours, and at least the newest few.
    #[serde(default)]
    pub runs: Vec<ScheduledRun>,
    /// What the last due time did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub last: Option<ScheduleOutcome>,
    /// Due times skipped because `connor serve` was not running.
    #[serde(default)]
    pub missed: u32,
}

/// A thread a schedule started.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ScheduledRun {
    pub thread: String,
    pub at_ms: u64,
}

/// What one due time did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ScheduleOutcome {
    pub at_ms: u64,
    pub kind: OutcomeKind,
    /// Why it was skipped or failed; empty when it started.
    #[serde(default)]
    pub detail: String,
    /// The thread it started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub thread: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum OutcomeKind {
    Started,
    Skipped,
    Failed,
}

/// What the user gives to add or replace a schedule (`POST`/`PUT /api/schedules`, the
/// CLI and the TUI).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(optional_fields))]
pub struct ScheduleInput {
    pub name: String,
    pub scope: String,
    pub prompt: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    pub timer: String,
}

/// The time "now" and the local time zone, given to every call that computes a due time,
/// so tests use a fixed clock.
#[derive(Clone, Debug)]
pub struct ScheduleClock {
    pub now_ms: u64,
    pub tz: TimeZone,
}

impl ScheduleClock {
    /// The system clock and time zone.
    pub fn system() -> Self {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        Self {
            now_ms,
            tz: TimeZone::system(),
        }
    }

    /// A fixed clock in UTC (tests and replays).
    pub fn utc(now_ms: u64) -> Self {
        Self {
            now_ms,
            tz: TimeZone::UTC,
        }
    }

    /// `ms` as a local `YYYY-MM-DD HH:MM` in this clock's time zone, for lists.
    pub fn local(&self, ms: u64) -> String {
        jiff::Timestamp::from_millisecond(ms as i64).map_or_else(
            |_| ms.to_string(),
            |ts| {
                ts.to_zoned(self.tz.clone())
                    .strftime("%Y-%m-%d %H:%M")
                    .to_string()
            },
        )
    }

    /// One line for terminal lists: id, name, timer, scope, next time or paused, and
    /// the last outcome.
    pub fn line(&self, schedule: &Schedule) -> String {
        let next = if schedule.paused {
            "paused".to_string()
        } else {
            format!("next {}", self.local(schedule.next_ms))
        };
        let model = match (&schedule.provider, &schedule.model) {
            (Some(p), Some(m)) => format!(" · {p}/{m}"),
            (Some(p), None) => format!(" · {p}"),
            (None, Some(m)) => format!(" · {m}"),
            (None, None) => String::new(),
        };
        let mut line = format!(
            "{}  {}  {} · {}{model} · {next}",
            schedule.id, schedule.name, schedule.timer, schedule.scope
        );
        if let Some(last) = &schedule.last {
            let what = match last.kind {
                OutcomeKind::Started => {
                    format!("started thread {}", last.thread.as_deref().unwrap_or("?"))
                }
                OutcomeKind::Skipped => format!("skipped: {}", last.detail),
                OutcomeKind::Failed => format!("failed: {}", last.detail),
            };
            line.push_str(&format!(" · last {} {what}", self.local(last.at_ms)));
        }
        line
    }
}

#[derive(Debug, Error)]
pub enum ScheduleError {
    #[error("{reason}")]
    Invalid { reason: String },
    #[error("no schedule `{key}`; `connor schedule list` shows them")]
    NotFound { key: String },
    #[error("cannot read or write {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("{path} is not valid: {reason}")]
    Corrupt { path: String, reason: String },
}
