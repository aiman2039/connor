//! The open thread and whether a run holds it, in one state.
//!
//! This is not a copy of the agent's `RunPhase`. A run that paused for approval is `Idle`
//! here: the thread is back, and `thread.run.phase()` says `Paused` and `thread.pending`
//! says what it waits for. `Running` only means the bridge owns the thread right now.

use connor_backend::agent::AgentThread;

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

#[cfg(test)]
mod tests {
    use super::*;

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
