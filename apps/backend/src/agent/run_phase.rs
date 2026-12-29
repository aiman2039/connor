//! The run state machine: one [`RunPhase`], one transition table, [`RUN_TRANSITIONS`].
//!
//! The `.connor.md` of this component declares the same machine (`machine agent_run`);
//! `connor check` compares both and searches it. The runner refuses a transition that is
//! not in the table.
//!
//! What each type says, so they do not repeat each other:
//! - [`RunPhase`]: *where* a run is. `Paused` holds no data; `Ended` does not say how.
//! - `AgentThread::pending`: *what* a paused run waits for.
//! - `RunEnd`: *how* a run call returned.

use serde::{Deserialize, Serialize};

/// The `enum` endpoint of `machine agent_run` in this component's `.connor.md`: the
/// frontend finds the machine diagram of [`RunPhase`] by it.
pub const RUN_PHASE_ENUM: &str = "apps/backend/src/agent.RunPhase";

/// Where a run is. At rest a thread is `Idle` (nothing pending) or `Paused`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunPhase {
    #[default]
    Idle,
    CallingModel,
    RunningTools,
    Paused,
    /// The model stopped: the `turn_end` hooks, the turn-end gate and the component
    /// checks run.
    Finishing,
    Ended,
}

/// What moves a run from one phase to another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunEvent {
    /// A user message starts a run.
    Send,
    /// A `!cmd` starts a run.
    Command,
    /// A `user_prompt_submit` hook blocked the message.
    HookBlock,
    /// The model replied with tool calls.
    ToolUse,
    /// The model ended its turn without tool calls: the work at the turn end starts.
    Finish,
    /// The turn is over: its end work is done, or the model stopped early (max tokens,
    /// refusal).
    EndTurn,
    /// A `turn_end` hook or the turn-end gate blocked the end of the turn: the model goes on.
    TurnEndBlock,
    /// The model call or its compaction failed.
    ModelError,
    /// The frontend cancelled the run.
    Cancel,
    /// The run used its model calls.
    StepLimit,
    /// Every call of the tool step has a result.
    Results,
    /// A tool call waits for the user.
    NeedsApproval,
    /// The user's decision on the paused call.
    Decision,
    /// A `!cmd` finished; its result is a note, no model call follows.
    CommandDone,
    /// The user overrode the turn-end gate: the run ends, no model call follows.
    GateOverride,
    /// The next run found the previous one stopped mid-step (a restart, a crash).
    Interrupted,
    /// The user resumes a lead's `wait_threads` call that a restart interrupted (#657).
    ResumeWait,
}

/// The one table of legal transitions: `(from, event, to)`.
pub const RUN_TRANSITIONS: &[(RunPhase, RunEvent, RunPhase)] = &[
    (RunPhase::Idle, RunEvent::Send, RunPhase::CallingModel),
    (RunPhase::Idle, RunEvent::HookBlock, RunPhase::Ended),
    (RunPhase::Idle, RunEvent::Cancel, RunPhase::Ended),
    (RunPhase::Idle, RunEvent::Command, RunPhase::RunningTools),
    (RunPhase::Idle, RunEvent::ResumeWait, RunPhase::RunningTools),
    (
        RunPhase::CallingModel,
        RunEvent::ToolUse,
        RunPhase::RunningTools,
    ),
    (
        RunPhase::CallingModel,
        RunEvent::Finish,
        RunPhase::Finishing,
    ),
    (RunPhase::CallingModel, RunEvent::EndTurn, RunPhase::Ended),
    (
        RunPhase::Finishing,
        RunEvent::TurnEndBlock,
        RunPhase::CallingModel,
    ),
    (
        RunPhase::Finishing,
        RunEvent::NeedsApproval,
        RunPhase::Paused,
    ),
    (RunPhase::Finishing, RunEvent::EndTurn, RunPhase::Ended),
    (RunPhase::Finishing, RunEvent::Cancel, RunPhase::Ended),
    (RunPhase::Finishing, RunEvent::Interrupted, RunPhase::Ended),
    // Only in logs from before `Finishing`; the runner does not take it now.
    (
        RunPhase::CallingModel,
        RunEvent::TurnEndBlock,
        RunPhase::CallingModel,
    ),
    (
        RunPhase::CallingModel,
        RunEvent::ModelError,
        RunPhase::Ended,
    ),
    (RunPhase::CallingModel, RunEvent::Cancel, RunPhase::Ended),
    (RunPhase::CallingModel, RunEvent::StepLimit, RunPhase::Ended),
    (
        RunPhase::RunningTools,
        RunEvent::Results,
        RunPhase::CallingModel,
    ),
    (
        RunPhase::RunningTools,
        RunEvent::NeedsApproval,
        RunPhase::Paused,
    ),
    (
        RunPhase::RunningTools,
        RunEvent::CommandDone,
        RunPhase::Ended,
    ),
    (RunPhase::RunningTools, RunEvent::Cancel, RunPhase::Ended),
    (
        RunPhase::RunningTools,
        RunEvent::GateOverride,
        RunPhase::Ended,
    ),
    // Only in logs from before `Finishing`, as above.
    (
        RunPhase::CallingModel,
        RunEvent::NeedsApproval,
        RunPhase::Paused,
    ),
    (
        RunPhase::CallingModel,
        RunEvent::Interrupted,
        RunPhase::Ended,
    ),
    (
        RunPhase::RunningTools,
        RunEvent::Interrupted,
        RunPhase::Ended,
    ),
    (RunPhase::Paused, RunEvent::Decision, RunPhase::RunningTools),
    (RunPhase::Paused, RunEvent::Cancel, RunPhase::Ended),
    (RunPhase::Paused, RunEvent::Interrupted, RunPhase::Ended),
];

/// A transition the table does not allow.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("illegal run transition: `{event:?}` in phase `{from:?}`")]
pub struct IllegalTransition {
    pub from: RunPhase,
    pub event: RunEvent,
}

/// One taken transition, as the thread log keeps it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunTransition {
    pub from: RunPhase,
    pub event: RunEvent,
    pub to: RunPhase,
}

/// How the newest run of a thread ended, read from its newest transition. The user looking
/// at the thread does not change it, as it does the state of a list row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RunOutcome {
    Done,
    StepLimit,
    /// A `user_prompt_submit` hook blocked the message.
    HookBlocked,
    Cancelled,
    /// The model call failed.
    Failed,
    /// The process stopped during the run.
    Interrupted,
}

impl RunOutcome {
    /// `None` when the run waits for the user. A phase inside a run counts as interrupted:
    /// ask only when no run is in progress.
    pub(in crate::agent) fn of(last: RunTransition) -> Option<Self> {
        match last.to {
            RunPhase::Paused => None,
            RunPhase::Ended => Some(match last.event {
                RunEvent::StepLimit => Self::StepLimit,
                RunEvent::HookBlock => Self::HookBlocked,
                RunEvent::Cancel => Self::Cancelled,
                RunEvent::ModelError => Self::Failed,
                RunEvent::Interrupted => Self::Interrupted,
                _ => Self::Done,
            }),
            RunPhase::Idle
            | RunPhase::CallingModel
            | RunPhase::RunningTools
            | RunPhase::Finishing => Some(Self::Interrupted),
        }
    }

    /// What a lead or a delegating agent reads.
    pub(in crate::agent) fn label(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::StepLimit => "stopped at the step limit",
            Self::HookBlocked => "not started: a hook blocked the message",
            Self::Cancelled => "stopped",
            Self::Failed => "error: the model call failed",
            Self::Interrupted => "interrupted: Connor stopped during the run",
        }
    }
}

/// The phase of a thread's run for the frontends: the thread status and the run stream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunPhaseView {
    /// The `enum` endpoint of the spec machine the phase belongs to ([`RUN_PHASE_ENUM`]).
    pub machine: String,
    pub phase: RunPhase,
    /// The transition that led to `phase`; `None` before the first one.
    pub last: Option<RunTransition>,
}

/// Why [`RunMachine::replay`] refused a log.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ReplayError {
    #[error("entry {at}: {source}")]
    Illegal {
        at: usize,
        source: IllegalTransition,
    },
    #[error("entry {at}: `{got:?}` does not follow `{expected:?}`")]
    Broken {
        at: usize,
        expected: RunPhase,
        got: RunPhase,
    },
}

/// The phase of the current run, and the transitions the thread log has not saved yet.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunMachine {
    phase: RunPhase,
    /// The transition that led to `phase` (also a restored one; `log` has only new ones).
    last: Option<RunTransition>,
    log: Vec<RunTransition>,
    logged: usize,
}

impl RunMachine {
    /// The phase a run call starts from: `Paused` when a call waits, else `Idle`.
    pub fn start(&mut self, paused: bool) {
        self.phase = if paused {
            RunPhase::Paused
        } else {
            RunPhase::Idle
        };
    }

    pub fn phase(&self) -> RunPhase {
        self.phase
    }

    /// How the newest run ended; `None` before the first run and while one waits for the
    /// user. For a thread with no run in progress (see [`RunOutcome::of`]).
    pub(in crate::agent) fn outcome(&self) -> Option<RunOutcome> {
        RunOutcome::of(self.last?)
    }

    /// The phase and the transition that led to it, for the frontends.
    pub fn view(&self) -> RunPhaseView {
        RunPhaseView {
            machine: RUN_PHASE_ENUM.to_string(),
            phase: self.phase,
            last: self.last,
        }
    }

    /// The phase `event` leads to from the current phase, or the refusal.
    pub fn check(&self, event: RunEvent) -> Result<RunPhase, IllegalTransition> {
        Self::target(self.phase, event).ok_or(IllegalTransition {
            from: self.phase,
            event,
        })
    }

    /// Applies `event`, or refuses it and leaves the phase unchanged.
    pub fn apply(&mut self, event: RunEvent) -> Result<(), IllegalTransition> {
        let from = self.phase;
        let to = self.check(event)?;
        self.phase = to;
        let transition = RunTransition { from, event, to };
        self.last = Some(transition);
        self.log.push(transition);
        Ok(())
    }

    /// The last saved transition of a loaded thread (see `ThreadStore::load`): its phase.
    pub fn restore(&mut self, last: RunTransition) {
        self.phase = last.to;
        self.last = Some(last);
    }

    /// The transitions not yet in the thread log.
    pub fn unsaved(&self) -> &[RunTransition] {
        &self.log[self.logged..]
    }

    /// Marks every transition as saved in the thread log.
    pub fn mark_saved(&mut self) {
        self.logged = self.log.len();
    }

    fn target(from: RunPhase, event: RunEvent) -> Option<RunPhase> {
        RUN_TRANSITIONS
            .iter()
            .find(|(a, e, _)| *a == from && *e == event)
            .map(|(_, _, to)| *to)
    }

    /// Checks a logged sequence against the table. A run that ended is followed by a new
    /// run from `Idle`; every other transition continues from the previous one. Returns
    /// the number of transitions read.
    pub fn replay(log: &[RunTransition]) -> Result<usize, ReplayError> {
        let mut previous: Option<RunPhase> = None;
        for (at, entry) in log.iter().enumerate() {
            let expected = match previous {
                Some(RunPhase::Ended) => Some(RunPhase::Idle),
                other => other,
            };
            if let Some(expected) = expected
                && entry.from != expected
            {
                return Err(ReplayError::Broken {
                    at,
                    expected,
                    got: entry.from,
                });
            }
            let refuse = |source| ReplayError::Illegal { at, source };
            let to = Self::target(entry.from, entry.event).ok_or(refuse(IllegalTransition {
                from: entry.from,
                event: entry.event,
            }))?;
            if to != entry.to {
                return Err(ReplayError::Broken {
                    at,
                    expected: to,
                    got: entry.to,
                });
            }
            previous = Some(entry.to);
        }
        Ok(log.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_run_with_a_pause_follows_the_table() {
        let mut machine = RunMachine::default();
        for event in [
            RunEvent::Send,
            RunEvent::ToolUse,
            RunEvent::NeedsApproval,
            RunEvent::Decision,
            RunEvent::Results,
            RunEvent::Finish,
            RunEvent::EndTurn,
        ] {
            machine.apply(event).unwrap();
        }
        assert_eq!(machine.phase(), RunPhase::Ended);
        assert_eq!(machine.unsaved().len(), 7);
        assert_eq!(RunMachine::replay(machine.unsaved()), Ok(7));
    }

    #[test]
    fn a_log_from_before_the_finishing_phase_still_replays() {
        let log: Vec<RunTransition> = serde_json::from_value(serde_json::json!([
            { "from": "idle", "event": "send", "to": "calling_model" },
            { "from": "calling_model", "event": "turn_end_block", "to": "calling_model" },
            { "from": "calling_model", "event": "needs_approval", "to": "paused" },
            { "from": "paused", "event": "decision", "to": "running_tools" },
            { "from": "running_tools", "event": "gate_override", "to": "ended" },
            { "from": "idle", "event": "send", "to": "calling_model" },
            { "from": "calling_model", "event": "end_turn", "to": "ended" },
        ]))
        .unwrap();
        assert_eq!(RunMachine::replay(&log), Ok(7));
    }

    #[test]
    fn the_view_carries_the_phase_and_the_last_transition() {
        let mut machine = RunMachine::default();
        assert_eq!(machine.view().last, None);
        machine.apply(RunEvent::Send).unwrap();
        machine.apply(RunEvent::ToolUse).unwrap();
        let view = machine.view();
        assert_eq!(view.machine, RUN_PHASE_ENUM);
        assert_eq!(view.phase, RunPhase::RunningTools);
        assert_eq!(
            view.last,
            Some(t(
                RunPhase::CallingModel,
                RunEvent::ToolUse,
                RunPhase::RunningTools
            ))
        );
        let mut loaded = RunMachine::default();
        loaded.restore(t(
            RunPhase::RunningTools,
            RunEvent::NeedsApproval,
            RunPhase::Paused,
        ));
        assert_eq!(loaded.view().phase, RunPhase::Paused);
        assert_eq!(
            loaded.view().last.map(|l| l.event),
            Some(RunEvent::NeedsApproval)
        );
    }

    #[test]
    fn the_spec_machine_names_the_run_phase_enum() {
        let spec = include_str!("../../src/agent/.connor.md");
        assert!(
            spec.contains(&format!("enum {RUN_PHASE_ENUM}\n")),
            "`machine agent_run` must say `enum {RUN_PHASE_ENUM}`"
        );
    }

    #[test]
    fn an_illegal_transition_is_refused_and_keeps_the_phase() {
        let mut machine = RunMachine::default();
        machine.apply(RunEvent::Send).unwrap();
        assert_eq!(
            machine.apply(RunEvent::Decision),
            Err(IllegalTransition {
                from: RunPhase::CallingModel,
                event: RunEvent::Decision
            })
        );
        assert_eq!(machine.phase(), RunPhase::CallingModel);
        assert_eq!(machine.unsaved().len(), 1, "a refused event is not logged");
    }

    fn t(from: RunPhase, event: RunEvent, to: RunPhase) -> RunTransition {
        RunTransition { from, event, to }
    }

    #[test]
    fn replay_refuses_a_log_the_table_cannot_produce() {
        use RunEvent as E;
        use RunPhase as P;
        // A pause, then a new run starts from the pause.
        let log = [
            t(P::Idle, E::Send, P::CallingModel),
            t(P::CallingModel, E::ToolUse, P::RunningTools),
            t(P::RunningTools, E::NeedsApproval, P::Paused),
            t(P::Paused, E::Decision, P::RunningTools),
            t(P::RunningTools, E::Results, P::CallingModel),
            t(P::CallingModel, E::EndTurn, P::Ended),
            t(P::Idle, E::Send, P::CallingModel),
            t(P::CallingModel, E::EndTurn, P::Ended),
        ];
        assert_eq!(RunMachine::replay(&log), Ok(8));
        let bad = [t(P::Idle, E::EndTurn, P::Ended)];
        assert!(matches!(
            RunMachine::replay(&bad),
            Err(ReplayError::Illegal { at: 0, .. })
        ));
        let gap = [
            t(P::Idle, E::Send, P::CallingModel),
            t(P::RunningTools, E::Results, P::CallingModel),
        ];
        assert!(matches!(
            RunMachine::replay(&gap),
            Err(ReplayError::Broken { at: 1, .. })
        ));
    }
}
