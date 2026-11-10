//! One user message of a saved thread that runs on a CLI instance (`provider` =
//! `cli:<instance>`), for every frontend: `connor serve` (web UI), `connor tui` and
//! `connor chat`.
//!
//! The turn continues the agent's own session from the thread's state record, keeps the
//! user and agent text in the thread, saves each state report, applies the run
//! transitions (`Send`, then `EndTurn`, `Cancel` or `ModelError`) and runs the turn-end
//! gate. What differs from Connor's own loop:
//! - The gate sends the agent back once with the `[gate]` note. If the findings remain,
//!   they are a notice: a CLI turn does not pause on the gate, because the agent session
//!   cannot wait for a decision once its turn has ended.
//! - `pre_tool` / `post_tool` hooks, component checks, `!cmd`, `/compact`, plan mode and
//!   `delegate` do not apply: the agent's own tools run inside the CLI.

use std::path::{Path, PathBuf};

use tokio::sync::mpsc;

use super::{CliError, CliEvent, CliScope, CliTurn, CliTurnEnd};
use crate::agent::{
    AgentEvent, AgentThread, CliStates, GateInput, GateVerdict, RunCancel, RunEvent, ThreadHeader,
    TurnGateHelpers, WorktreeHelpers,
};
use crate::llm::{ContentBlock, InstanceHost, Message, ProviderInstances, Role};
use crate::scip::ScipIndex;

/// One message to a CLI thread. The caller holds the thread's writer lock and saves the
/// thread afterwards.
pub struct CliThreadTurn<'a> {
    /// The main tree (thread logs and state records live here).
    pub workspace_root: &'a Path,
    /// The thread's worktree, or the main tree.
    pub thread_root: &'a Path,
    pub header: &'a ThreadHeader,
    pub thread: &'a mut AgentThread,
    pub text: &'a str,
    pub cancel: Option<&'a RunCancel>,
    pub host: &'a (dyn InstanceHost + Sync),
}

impl CliThreadTurn<'_> {
    /// Runs the message; `events` gets agent events, asks and state reports, and is
    /// dropped when the turn ends.
    pub async fn run(
        self,
        events: mpsc::UnboundedSender<CliEvent>,
    ) -> Result<CliTurnEnd, CliError> {
        let start = |reason: String| CliError::Start { reason };
        let instance = CliStates::instance_of(&self.header.provider)
            .ok_or_else(|| start(format!("thread {} is not a CLI thread", self.header.id)))?;
        let instances = ProviderInstances::load().map_err(|err| start(err.to_string()))?;
        let launch = instances
            .get(instance)
            .ok_or_else(|| start(format!("no instance `{instance}` in the providers file")))?
            .launch(self.host)
            .map_err(|reason| start(format!("instance `{instance}` is unavailable: {reason}")))?;
        let scope = CliScope::new(self.thread_root, &self.thread.scope)
            .map_err(|err| start(format!("scope `{}`: {err}", self.thread.scope)))?;
        let states = CliStates::new(self.workspace_root);
        if states.load(&self.header.id).is_none() {
            states
                .create(&self.header.id, instance)
                .map_err(|err| start(format!("cannot save the CLI state: {err}")))?;
        }
        let baseline = Gate::baseline(self.thread_root).await;
        self.thread.run.start(false);
        self.thread
            .run
            .apply(RunEvent::Send)
            .map_err(|err| start(err.to_string()))?;
        self.thread.messages.push(Message {
            role: Role::User,
            content: vec![ContentBlock::Text {
                text: self.text.to_string(),
            }],
            raw: None,
        });
        let pass = Pass {
            launch: &launch,
            scope: &scope,
            states: &states,
            id: &self.header.id,
            cancel: self.cancel,
            events: &events,
        };
        // A thread that moved here with history (#544): the new session's first prompt
        // starts with the handoff. It stays for the next turn when no session started.
        let seed = self.thread.handoff_seed.take();
        let prompt = match &seed {
            Some(seed) => format!("{seed}\n\n{}", self.text),
            None => self.text.to_string(),
        };
        let mut end = pass.run(self.thread, &prompt).await;
        if end.is_err()
            && states
                .load(&self.header.id)
                .and_then(|r| r.session_id)
                .is_none()
        {
            self.thread.handoff_seed = seed;
        }
        if let (Ok(first), Some(baseline)) = (&end, baseline)
            && !first.cancelled
        {
            end = Gate {
                thread_root: self.thread_root.to_path_buf(),
                baseline,
            }
            .check(&pass, self.thread, first.clone())
            .await;
        }
        let event = match &end {
            Ok(end) if end.cancelled => RunEvent::Cancel,
            Ok(_) => RunEvent::EndTurn,
            Err(_) => RunEvent::ModelError,
        };
        self.thread
            .run
            .apply(event)
            .map_err(|err| start(err.to_string()))?;
        end
    }
}

/// One prompt to the agent in the thread's session.
struct Pass<'p> {
    launch: &'p crate::llm::CliLaunch,
    scope: &'p CliScope,
    states: &'p CliStates,
    id: &'p str,
    cancel: Option<&'p RunCancel>,
    events: &'p mpsc::UnboundedSender<CliEvent>,
}

impl Pass<'_> {
    /// Sends `prompt`; forwards events, saves state reports and keeps the agent's text.
    async fn run(&self, thread: &mut AgentThread, prompt: &str) -> Result<CliTurnEnd, CliError> {
        let session = self.states.load(self.id).and_then(|r| r.session_id);
        let (tx, mut rx) = mpsc::unbounded_channel();
        let turn = CliTurn {
            launch: self.launch,
            scope: self.scope,
            resume: session.as_deref(),
            prompt,
            cancel: self.cancel,
        }
        .run(tx);
        let forward = async {
            let mut said = Vec::new();
            while let Some(event) = rx.recv().await {
                match &event {
                    CliEvent::Agent(AgentEvent::Message { text }) => said.push(text.clone()),
                    CliEvent::State(report) => {
                        if let Err(err) = self.states.apply(self.id, report) {
                            tracing::warn!("cannot save the CLI state of {}: {err}", self.id);
                        }
                    }
                    _ => {}
                }
                let _ = self.events.send(event);
            }
            said
        };
        let (end, said) = tokio::join!(turn, forward);
        thread.messages.extend(said.into_iter().map(|text| Message {
            role: Role::Assistant,
            content: vec![ContentBlock::Text { text }],
            raw: None,
        }));
        end
    }

    fn notice(&self, text: String) {
        let _ = self
            .events
            .send(CliEvent::Agent(AgentEvent::Notice { text }));
    }
}

/// The turn-end gate for a CLI turn.
struct Gate {
    thread_root: PathBuf,
    baseline: Option<std::collections::BTreeSet<String>>,
}

impl Gate {
    /// The findings before the turn, when the gate is on in this repo (`Some(None)` = the
    /// check failed: every finding counts as new).
    async fn baseline(thread_root: &Path) -> Option<Option<std::collections::BTreeSet<String>>> {
        if !TurnGateHelpers::state(thread_root).is_on() {
            return None;
        }
        let root = thread_root.to_path_buf();
        let work = tokio::task::spawn_blocking(move || {
            TurnGateHelpers::baseline(&root, &ScipIndex::new())
        });
        Some(work.await.ok().flatten())
    }

    /// Checks the turn's changes; new findings send the agent back once, and findings
    /// that remain become a notice.
    async fn check(
        self,
        pass: &Pass<'_>,
        thread: &mut AgentThread,
        first: CliTurnEnd,
    ) -> Result<CliTurnEnd, CliError> {
        let Some(reason) = self.findings().await else {
            return Ok(first);
        };
        pass.notice(format!("[gate] the agent goes back once:\n{reason}"));
        thread.messages.push(Message {
            role: Role::User,
            content: vec![ContentBlock::Text {
                text: TurnGateHelpers::note(&reason),
            }],
            raw: None,
        });
        let second = pass.run(thread, &TurnGateHelpers::note(&reason)).await?;
        if !second.cancelled
            && let Some(left) = self.findings().await
        {
            pass.notice(format!(
                "[gate] still found after the agent went back (a CLI turn does not pause on the gate):\n{left}"
            ));
        }
        Ok(second)
    }

    /// New error findings in the changed files, or why the check could not verify them.
    async fn findings(&self) -> Option<String> {
        let touched = WorktreeHelpers::changed_paths(&self.thread_root).unwrap_or_default();
        if touched.is_empty() {
            return None;
        }
        let input = GateInput {
            workspace_root: self.thread_root.clone(),
            scip: ScipIndex::new(),
            touched,
            baseline: self.baseline.clone(),
        };
        let verdict = tokio::task::spawn_blocking(move || TurnGateHelpers::evaluate(input))
            .await
            .unwrap_or_else(|err| GateVerdict::Unverified(err.to_string()));
        match verdict {
            GateVerdict::Pass => None,
            GateVerdict::Findings(found) => Some(TurnGateHelpers::list(&found)),
            GateVerdict::Unverified(reason) => Some(reason),
        }
    }
}
