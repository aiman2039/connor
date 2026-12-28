//! The open thread and whether a run holds it, in one state; and how far a quit is.
//!
//! This is not a copy of the agent's `RunPhase`. A run that paused for approval is `Idle`
//! here: the thread is back, and `thread.run.phase()` says `Paused` and `thread.pending`
//! says what it waits for. `Running` only means the bridge owns the thread right now.

use std::time::{Duration, Instant};

use connor_backend::agent::AgentThread;

/// How long a quit waits for the cancelled runs before it ends without them.
const QUIT_LIMIT: Duration = Duration::from_secs(10);

/// Why a running thread was asked to stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CancelCause {
    /// Esc or Ctrl+C.
    User,
    /// The user quit while the run was going.
    Quit,
}

/// Who holds the open thread.
#[derive(Debug)]
pub(super) enum RunState {
    /// No run; the thread is here.
    Idle(Box<AgentThread>),
    /// A background run holds the thread.
    Running { cancel: Option<CancelCause> },
}

impl RunState {
    pub(super) fn idle(thread: AgentThread) -> Self {
        Self::Idle(Box::new(thread))
    }

    pub(super) fn thread(&self) -> Option<&AgentThread> {
        match self {
            Self::Idle(thread) => Some(thread),
            Self::Running { .. } => None,
        }
    }

    pub(super) fn thread_mut(&mut self) -> Option<&mut AgentThread> {
        match self {
            Self::Idle(thread) => Some(thread),
            Self::Running { .. } => None,
        }
    }

    /// Gives the thread to a run; `None` when a run already holds it.
    pub(super) fn begin(&mut self) -> Option<AgentThread> {
        match std::mem::replace(self, Self::Running { cancel: None }) {
            Self::Idle(thread) => Some(*thread),
            running @ Self::Running { .. } => {
                *self = running;
                None
            }
        }
    }

    pub(super) fn running(&self) -> bool {
        matches!(self, Self::Running { .. })
    }

    pub(super) fn cancelling(&self) -> bool {
        matches!(self, Self::Running { cancel: Some(_) })
    }

    /// Asks a running thread to stop; `false` when no run holds it. A quit replaces a
    /// user's cancel, since the process will end after this run.
    pub(super) fn cancel(&mut self, cause: CancelCause) -> bool {
        match self {
            Self::Running { cancel } => {
                if cancel.is_none() || cause == CancelCause::Quit {
                    *cancel = Some(cause);
                }
                true
            }
            Self::Idle(_) => false,
        }
    }
}

/// How the UI ends after a quit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiEnd {
    /// No run is left.
    Idle,
    /// A run is left that did not stop: the process ends without it.
    Forced,
}

/// Whether the user quit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Quit {
    #[default]
    No,
    /// The runs were cancelled then; they stop and save.
    Waiting { since: Instant },
    /// The user quit again while they stopped.
    Now,
}

impl Quit {
    pub(super) fn asked(self) -> bool {
        self != Self::No
    }

    /// The next state for a quit at `now`.
    pub(super) fn again(self, now: Instant) -> Self {
        match self {
            Self::No => Self::Waiting { since: now },
            Self::Waiting { .. } | Self::Now => Self::Now,
        }
    }

    /// How the UI ends now, if it does; `busy` = a run is left.
    pub(super) fn end(self, busy: bool, now: Instant) -> Option<UiEnd> {
        match self {
            Self::No => None,
            _ if !busy => Some(UiEnd::Idle),
            Self::Waiting { since } if now.saturating_duration_since(since) < QUIT_LIMIT => None,
            Self::Waiting { .. } | Self::Now => Some(UiEnd::Forced),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quit_waits_for_the_runs_until_it_is_repeated_or_the_limit_passes() {
        let start = Instant::now();
        let quit = Quit::No.again(start);
        assert_eq!(Quit::No.end(false, start), None);
        assert_eq!(quit.end(false, start), Some(UiEnd::Idle));
        assert_eq!(quit.end(true, start), None);
        assert_eq!(quit.end(true, start + QUIT_LIMIT), Some(UiEnd::Forced));
        let again = quit.again(start);
        assert_eq!(again.end(true, start), Some(UiEnd::Forced));
        assert_eq!(again.end(false, start), Some(UiEnd::Idle));
    }

    fn idle() -> RunState {
        RunState::idle(AgentThread::new("t".into(), ".".into(), String::new()))
    }

    #[test]
    fn begin_takes_the_thread_once() {
        let mut state = idle();
        assert!(state.begin().is_some());
        assert!(state.running());
        assert!(state.thread().is_none());
        assert!(state.begin().is_none(), "a run already holds it");
    }

    #[test]
    fn only_a_running_thread_can_be_cancelled() {
        let mut state = idle();
        assert!(!state.cancel(CancelCause::User));
        assert!(!state.cancelling());
        assert!(state.begin().is_some());
        assert!(state.cancel(CancelCause::User));
        assert!(state.cancelling());
        state.cancel(CancelCause::Quit);
        assert_eq!(
            match state {
                RunState::Running { cancel } => cancel,
                RunState::Idle(_) => None,
            },
            Some(CancelCause::Quit)
        );
    }
}
