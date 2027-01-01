//! The end of a turn: component checks and the turn-end gate (`connor check` on the
//! touched components), with its pause and the user's decision.

use super::*;

impl AgentRunner<'_> {
    /// The work at the end of a turn (phase `Finishing`): the `turn_end` hooks, the
    /// turn-end gate, then the component checks. A cancel in any of them cancels the run.
    pub(super) async fn finish_turn(
        &self,
        thread: &mut AgentThread,
        hooks: &[HookEntry],
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<GateStep, AgentError> {
        let last = Self::last_text(thread);
        let verdict = self
            .fire(
                thread,
                hooks,
                HookEvent::TurnEnd,
                None,
                json!({ "lastMessage": last }),
                on_event,
            )
            .await;
        match verdict.stop {
            Some(HookStop::Blocked(reason)) => {
                thread.push_user_blocks(vec![ContentBlock::Text {
                    text: format!("[hook] {reason}"),
                }]);
                return Ok(GateStep::Back);
            }
            Some(HookStop::Cancelled) => return Ok(GateStep::Cancelled),
            None => {}
        }
        let gate = self.turn_gate(thread, on_event).await?;
        if !matches!(gate, GateStep::Pass) {
            return Ok(gate);
        }
        self.run_checks(thread, on_event).await;
        Ok(if thread.cancel_requested() {
            GateStep::Cancelled
        } else {
            GateStep::Pass
        })
    }

    /// Runs the `checks` of every component this turn wrote into. Failures are queued as
    /// a `[check]` note at the start of the next user turn; the run still ends.
    pub(super) async fn run_checks(
        &self,
        thread: &mut AgentThread,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) {
        let touched = ChecksHelpers::touched(thread);
        if touched.is_empty() {
            return;
        }
        let (checks, warnings) = ChecksHelpers::for_paths(self.workspace_root, &touched);
        for text in warnings {
            Self::emit(thread, on_event, AgentEvent::Notice { text });
        }
        let mut runs = Vec::new();
        let cancel = thread.cancel.clone();
        'checks: for (component, list) in &checks {
            for check in list {
                let work = ChecksHelpers::run(self.workspace_root, component, check);
                let Some(run) = RunCancel::race(cancel.as_ref(), work).await else {
                    break 'checks;
                };
                Self::emit(thread, on_event, AgentEvent::Check { run: run.clone() });
                runs.push(run);
            }
        }
        let failed: Vec<_> = runs.iter().filter(|r| !r.ok).collect();
        if !failed.is_empty() {
            thread.push_user_blocks(vec![ContentBlock::Text {
                text: ChecksHelpers::note(&failed),
            }]);
        }
    }

    /// The gate's baseline for this turn, taken once, before the first call that can
    /// change files. A cancelled run keeps no baseline; its turn never reaches the gate.
    pub(super) async fn capture_gate_baseline(&self, thread: &mut AgentThread, call: &ToolCall) {
        if thread.turn_gate.is_some()
            || thread.plan
            || !TurnGateHelpers::may_change_files(call)
            || !TurnGateHelpers::state(self.workspace_root).is_on()
        {
            return;
        }
        let root = self.workspace_root.to_path_buf();
        let scip = ScipIndex::new();
        let work = tokio::task::spawn_blocking(move || TurnGateHelpers::baseline(&root, &scip));
        let Some(joined) = RunCancel::race(thread.cancel.clone().as_ref(), work).await else {
            return;
        };
        thread.turn_gate = Some(TurnGateState {
            baseline: joined.ok().flatten(),
            sent_back: 0,
        });
    }

    /// The turn-end gate: passes, sends the model back, or pauses for the user. Runs only
    /// when a call that can change files ran this turn.
    pub(super) async fn turn_gate(
        &self,
        thread: &mut AgentThread,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<GateStep, AgentError> {
        let Some(state) = thread.turn_gate.clone() else {
            return Ok(GateStep::Pass);
        };
        let touched = TurnGateHelpers::touched(self.workspace_root, thread);
        if touched.is_empty() {
            return Ok(GateStep::Pass);
        }
        let input = GateInput {
            workspace_root: self.workspace_root.to_path_buf(),
            scip: ScipIndex::new(),
            touched,
            baseline: state.baseline.clone(),
        };
        let work = tokio::task::spawn_blocking(move || TurnGateHelpers::evaluate(input));
        let Some(joined) = RunCancel::race(thread.cancel.clone().as_ref(), work).await else {
            return Ok(GateStep::Cancelled);
        };
        let verdict = joined.unwrap_or_else(|err| {
            GateVerdict::Unverified(format!("the check stopped early: {err}"))
        });
        match verdict {
            GateVerdict::Pass => Ok(GateStep::Pass),
            GateVerdict::Findings(findings) if TurnGateHelpers::may_send_back(&state) => {
                Self::send_back(thread, &findings, on_event);
                Ok(GateStep::Back)
            }
            GateVerdict::Findings(findings) => {
                let reason = TurnGateHelpers::list(&findings);
                self.pause_turn_gate(thread, reason, on_event)
                    .map(GateStep::Paused)
            }
            GateVerdict::Unverified(reason) => self
                .pause_turn_gate(thread, reason, on_event)
                .map(GateStep::Paused),
        }
    }

    /// Sends the model back with the findings, counted against the send-back limit.
    pub(super) fn send_back(
        thread: &mut AgentThread,
        findings: &[String],
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) {
        if let Some(state) = thread.turn_gate.as_mut() {
            state.sent_back += 1;
        }
        Self::emit(
            thread,
            on_event,
            AgentEvent::Notice {
                text: format!(
                    "turn-end gate: {} new finding(s) in the changed components; the model goes on",
                    findings.len()
                ),
            },
        );
        thread.push_user_blocks(vec![ContentBlock::Text {
            text: TurnGateHelpers::note(&TurnGateHelpers::list(findings)),
        }]);
    }

    /// Holds the turn until the user overrides the gate or sends the model back.
    pub(super) fn pause_turn_gate(
        &self,
        thread: &mut AgentThread,
        reason: String,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<Approval, AgentError> {
        let call = ToolCall {
            id: format!("gate_{}", crate::scope::NewId::next()),
            name: "turn_gate".to_string(),
            input: json!({}),
        };
        let approval = Approval::TurnGate { reason };
        self.pause(thread, Pending::TurnGate { call, approval }, on_event)
    }

    /// The user's answer to a held turn: an allow overrides the gate and ends the turn; a
    /// deny sends the model back with the findings.
    pub(super) async fn decide_turn_gate(
        &self,
        thread: &mut AgentThread,
        approval: Approval,
        decision: Decision,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<RunEnd, AgentError> {
        if decision == Decision::Deny {
            let Approval::TurnGate { reason } = approval else {
                return Err(AgentError::NothingPending);
            };
            thread.push_user_blocks(vec![ContentBlock::Text {
                text: TurnGateHelpers::note(&reason),
            }]);
            Self::step(thread, RunEvent::Results, on_event)?;
            let mcp = self.mcp(thread, on_event).await;
            return self.drive(thread, &mcp, on_event).await;
        }
        Self::emit(
            thread,
            on_event,
            AgentEvent::Notice {
                text: "turn-end gate overridden by the user".to_string(),
            },
        );
        self.run_checks(thread, on_event).await;
        // The run ends here: no item stays `in_progress`.
        Self::rest_todos(thread, on_event);
        if thread.cancel_requested() {
            return Self::end_cancelled(thread, on_event);
        }
        Self::emit(
            thread,
            on_event,
            AgentEvent::Done {
                stop: StopReason::EndTurn,
            },
        );
        Self::step(thread, RunEvent::GateOverride, on_event)?;
        Ok(RunEnd::Done(StopReason::EndTurn))
    }
}
