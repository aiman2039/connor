//! One user message of a saved thread that runs on a CLI instance (`provider` =
//! `cli:<instance>`), for every frontend: `connor tui` and `connor chat`.
//!
//! The turn continues the agent's own session from the thread's state record, keeps the
//! user and agent text in the thread, saves each state report, applies the run
//! transitions (`Send`, then `EndTurn`, `Cancel` or `ModelError`) and runs the turn-end
//! gate. What differs from Connor's own loop:
//! - The gate sends the agent back once with the `[gate]` note. If the findings remain,
//!   they are a notice: a CLI turn does not pause on the gate, because the agent session
//!   cannot wait for a decision once its turn has ended.
//! - Of the hooks only `permission_request` and `notification` run, and component checks,
//!   `!cmd` and `/compact` do not apply: the agent's own tools run inside the CLI. Plan mode applies through the permission
//!   gate ([`CliScope::in_plan_mode`]) and a note at the start of the prompt. `delegate` comes over MCP when
//!   the frontend passes [`CliThreadTurn::mcp`] (#670, `connor tui`).

use std::path::{Path, PathBuf};

use tokio::sync::{mpsc, oneshot};

use super::lasting::LastingNote;
use super::steer::WORKER_IDLE;
use super::{CliError, CliEvent, CliInbox, CliMcp, CliScope, CliTurn, CliTurnEnd};
use crate::agent::{
    AgentEvent, AgentThread, AttachmentStore, CliStates, GateInput, GateVerdict, PermissionMode,
    RunCancel, RunEvent, ThreadHeader, ThreadOrigin, TodoHelpers, TurnGateHelpers, WorktreeHelpers,
};
use crate::llm::{
    ContentBlock, ImageRef, InstanceHost, Message, ProviderInstances, RateLimit, Role,
};
use crate::scip::ScipIndex;

/// Starts the prompt of a CLI turn in plan mode.
const PLAN_NOTE: &str = "[plan mode] Connor's plan mode is on. Read and investigate, but do not change anything: Connor refuses edits, commands that are not a single read-only command (`rg`, `ls`, `git status`, `git diff`, `git log`, `git show`), fetches and other tools without asking the user. Use your read and search tools.";
/// With Connor's MCP server in the session: the plan goes to the `propose_plan` tool.
const PLAN_WITH_TOOL: &str = "Finish by calling the `propose_plan` tool of the `connor` MCP server with a title, the steps in order, the repo-relative files each step touches, and how to verify; then say in one or two lines what the plan does. The user reviews the plan in Connor and approves it there. The `todo` tool of the same server keeps your checklist.";
/// Without it: the plan is the reply.
const PLAN_AS_TEXT: &str = "Finish with a plan: the steps, the files to change, and how to verify.";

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
    /// Connor's MCP server with the `delegate` tool for this turn (#670); `None` = no
    /// `delegate`.
    pub mcp: Option<&'a CliMcp>,
    /// The run stays open while the agent has work in the background
    /// ([`CliTurn::background`]).
    pub background: bool,
}

type FirstMessage = (
    oneshot::Receiver<(AgentThread, String)>,
    tokio::sync::watch::Sender<bool>,
);

struct Waiting<'a> {
    prompt: oneshot::Sender<(String, Vec<ImageRef>, CliInbox)>,
    events: mpsc::UnboundedReceiver<CliEvent>,
    turn: std::pin::Pin<Box<dyn Future<Output = Result<CliTurnEnd, CliError>> + Send + 'a>>,
}

impl CliThreadTurn<'_> {
    /// Runs the message; `events` gets agent events, asks and state reports, and is
    /// dropped when the turn ends.
    pub async fn run(
        self,
        events: mpsc::UnboundedSender<CliEvent>,
    ) -> Result<CliTurnEnd, CliError> {
        self.run_when(events, None).await
    }

    /// Open the adapter while the user types. The caller retains the writer lock and
    /// supplies the current thread and message only when the user submits.
    pub async fn run_when(
        self,
        events: mpsc::UnboundedSender<CliEvent>,
        first: Option<FirstMessage>,
    ) -> Result<CliTurnEnd, CliError> {
        let start = |reason: String| CliError::Start { reason };
        let setup = (|| -> Result<(crate::llm::CliLaunch, CliScope, CliStates), CliError> {
            let instance = CliStates::instance_of(&self.header.provider)
                .ok_or_else(|| start(format!("thread {} is not a CLI thread", self.header.id)))?;
            let instances = ProviderInstances::load().map_err(|err| start(err.to_string()))?;
            let mut launch = instances
                .get(instance)
                .ok_or_else(|| start(format!("no instance `{instance}` in the providers file")))?
                .launch(self.host)
                .map_err(|reason| {
                    start(format!("instance `{instance}` is unavailable: {reason}"))
                })?;
            if launch.driver == crate::llm::InstanceDriver::CursorCli {
                if !crate::scope::RepoTrust::is_trusted(self.workspace_root) {
                    return Err(start("Cursor needs a trusted repository".to_string()));
                }
                launch.trust_cursor();
                if self.thread.plan {
                    launch.mode = "plan".to_string();
                }
            }
            // The thread's model, when one was picked: the header holds the driver otherwise.
            if self.header.model != launch.driver.as_str() {
                launch.model = Some(self.header.model.clone());
            }
            // `/effort` on a CLI thread: the level to select in the session.
            launch.effort.clone_from(&self.header.effort);
            let scope = CliScope::new(self.thread_root, &self.thread.scope)
                .map_err(|err| start(format!("scope `{}`: {err}", self.thread.scope)))?
                .in_plan_mode(self.thread.plan)
                .with_hooks(self.thread)
                .auto_allow(PermissionMode::current() == PermissionMode::Auto);
            let states = CliStates::new(self.workspace_root);
            if states.load(&self.header.id).is_none() {
                states
                    .create(&self.header.id, instance)
                    .map_err(|err| start(format!("cannot save the CLI state: {err}")))?;
            }
            Ok((launch, scope, states))
        })();
        let session = setup
            .as_ref()
            .ok()
            .and_then(|(_, _, states)| states.load(&self.header.id))
            .and_then(|r| r.session_id);
        let mut waiting = None;
        let submitted;
        let text = if let Some((mut first, ready)) = first {
            let input = if let Ok((launch, scope, _)) = &setup {
                let (tx, rx) = mpsc::unbounded_channel();
                let (prompt, receive) = oneshot::channel();
                let mut turn = Box::pin(
                    CliTurn {
                        launch,
                        scope,
                        resume: session.as_deref(),
                        prompt: "",
                        images: &[],
                        cancel: self.cancel,
                        quota_root: Some(self.workspace_root),
                        mcp: self.mcp,
                        inbox: None,
                        background: self.background,
                    }
                    .connect(tx, Some((receive, ready))),
                );
                tokio::select! {
                    input = &mut first => {
                        waiting = Some(Waiting { prompt, events: rx, turn });
                        input
                    }
                    // A failed idle connection gets a normal start on submission.
                    _ = &mut turn => first.await,
                }
            } else {
                first.await
            };
            let (current, message) = input.map_err(|_| start("thread closed".into()))?;
            if current.id != self.thread.id
                || current.scope != self.thread.scope
                || current.plan != self.thread.plan
            {
                return Err(start("the thread or its scope changed during setup".into()));
            }
            *self.thread = current;
            submitted = message;
            &submitted
        } else {
            self.text
        };
        let (launch, scope, states) = match &setup {
            Ok(setup) => setup,
            Err(err) => {
                // A start failure is a failed run: list rows show `error`, not `idle`.
                self.thread.run.start(false);
                let _ = self.thread.run.apply(RunEvent::Send);
                let _ = self.thread.run.apply(RunEvent::ModelError);
                let CliError::Start { reason } = err else {
                    return Err(start(err.to_string()));
                };
                return Err(start(reason.clone()));
            }
        };
        let baseline = Gate::baseline(self.thread_root).await;
        self.thread.rate_limit = None;
        // A saved list of an older version or an interrupted run: the turn starts, so an
        // item left `in_progress` is `pending` again until the agent marks one.
        if TodoHelpers::rest(&mut self.thread.todos) {
            let items = self.thread.todos.clone();
            let _ = events.send(CliEvent::Agent(AgentEvent::Todo { items }));
        }
        self.thread.run.start(false);
        self.thread
            .run
            .apply(RunEvent::Send)
            .map_err(|err| start(err.to_string()))?;
        self.thread.begin_turn();
        // The notes for this message only (`/context`, `@path` files, review comments).
        let notes = self.thread.pending_context();
        let mut images = self.thread.pending_images();
        AttachmentStore::new(self.workspace_root).fill(&mut images);
        self.thread.messages.push(Message {
            role: Role::User,
            content: vec![ContentBlock::Text {
                text: text.to_string(),
            }],
            raw: None,
        });
        // A new worktree lacks the uncommitted spec files of the main checkout (#648).
        if let Some(text) = WorktreeHelpers::take_spec_notice(self.thread_root) {
            let notice = AgentEvent::Notice { text };
            self.thread.note(&notice);
            let _ = events.send(CliEvent::Agent(notice));
        }
        if let Some(text) = self.thread.prompt_parts.memory_refused(self.thread_root) {
            let notice = AgentEvent::Notice { text };
            self.thread.note(&notice);
            let _ = events.send(CliEvent::Agent(notice));
        }
        // A command of the agent CLI goes alone; what else waits goes with the next message.
        let command = LastingNote::is_command(text);
        let pass = Pass {
            launch,
            scope,
            states,
            id: &self.header.id,
            quota_root: self.workspace_root,
            cancel: self.cancel,
            events: &events,
            mcp: self.mcp,
            background: self.background,
            worker: self.header.origin != ThreadOrigin::Root,
            lasting: LastingNote::of(self.thread_root, self.thread),
            thread_root: self.thread_root,
        };
        // A thread that moved here with history (#544): the new session's first prompt
        // starts with the handoff. It stays for the next turn when no session started.
        let seed = self.thread.handoff_seed.take_if(|_| !command);
        let mut parts: Vec<String> = Vec::new();
        parts.extend(seed.clone());
        if !command {
            parts.extend(pass.news());
            // A handoff holds the notes that waited then.
            let known = |note: &String| seed.as_ref().is_some_and(|s| s.contains(note.as_str()));
            let new = notes.as_ref().filter(|note| !known(note));
            parts.extend(new.map(|note| format!("[context] {note}")));
        }
        parts.push(LastingNote::around(pass.lasting.wrap(), text));
        let prompt = parts.join("\n\n");
        // Plan mode: the gate refuses changes, and the agent is told what to do instead.
        let prompt = if self.thread.plan && !command {
            let finish = if self.mcp.is_some() {
                PLAN_WITH_TOOL
            } else {
                PLAN_AS_TEXT
            };
            format!("{PLAN_NOTE} {finish}\n\n{prompt}")
        } else {
            prompt
        };
        let sent: &[ImageRef] = if command { &[] } else { &images };
        let mut end = pass.run(self.thread, (&prompt, sent), waiting).await;
        if end.is_err() {
            self.thread.handoff_seed = seed.or(self.thread.handoff_seed.take());
        } else if !command {
            pass.keep_sent();
        }
        if let Some(notes) = notes.filter(|_| end.is_err() || command) {
            self.thread.add_context(&notes);
        }
        if end.is_err() || command {
            self.thread.add_images(&images);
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
        let limit = Self::limit_of(&end, self.thread);
        if let Some(limit) = &limit {
            let notice = AgentEvent::Notice {
                text: limit.notice(limit.at_ms),
            };
            self.thread.note(&notice);
            let _ = events.send(CliEvent::Agent(notice));
            self.thread.rate_limit = Some(limit.clone());
        }
        let event = match &end {
            _ if limit.is_some() => RunEvent::ModelError,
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

impl CliThreadTurn<'_> {
    /// A rate limit the agent reported: in the error, or as its whole reply.
    fn limit_of(end: &Result<CliTurnEnd, CliError>, thread: &AgentThread) -> Option<RateLimit> {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        match end {
            Err(err) => RateLimit::from_text(&err.to_string(), now_ms),
            Ok(end) if end.cancelled => None,
            Ok(_) => {
                let last = thread
                    .messages
                    .last()
                    .filter(|m| m.role == Role::Assistant)?;
                last.content.iter().find_map(|block| match block {
                    ContentBlock::Text { text } => RateLimit::from_agent_reply(text, now_ms),
                    _ => None,
                })
            }
        }
    }
}

/// What a turn leaves in the thread log, in order.
enum Said {
    Text(Role, String),
    /// A tool call or its result: shown when the thread opens again, never sent to a model.
    Tool(AgentEvent),
}

/// One prompt to the agent in the thread's session.
struct Pass<'p> {
    launch: &'p crate::llm::CliLaunch,
    scope: &'p CliScope,
    states: &'p CliStates,
    id: &'p str,
    /// Where the adapter's quota windows are kept (#669).
    quota_root: &'p std::path::Path,
    cancel: Option<&'p RunCancel>,
    events: &'p mpsc::UnboundedSender<CliEvent>,
    mcp: Option<&'p CliMcp>,
    background: bool,
    /// A lead started the thread.
    worker: bool,
    lasting: LastingNote,
    /// Where `@path` files are.
    thread_root: &'p Path,
}

impl Pass<'_> {
    /// The lasting context that the agent's session does not have yet.
    fn news(&self) -> Option<String> {
        let record = self.states.load(self.id).unwrap_or_default();
        self.lasting.news(&record.lasting)
    }

    fn keep_sent(&self) {
        if let Err(err) = self.states.set_lasting(self.id, self.lasting.sent()) {
            tracing::warn!("cannot save the CLI state of {}: {err}", self.id);
        }
    }

    /// Sends `prompt`; forwards events, saves state reports and keeps the agent's text.
    async fn run(
        &self,
        thread: &mut AgentThread,
        (prompt, images): (&str, &[ImageRef]),
        waiting: Option<Waiting<'_>>,
    ) -> Result<CliTurnEnd, CliError> {
        let state = self.states.load(self.id).unwrap_or_default();
        let session = state.session_id;
        let model = self
            .launch
            .model
            .clone()
            .or_else(|| state.model.and_then(|m| m.model));
        let inbox = CliInbox::new(self.quota_root, self.id)
            .with_wrap(self.lasting.wrap().clone())
            .with_files(self.thread_root)
            .without(thread.steered.clone());
        let inbox = if self.worker {
            inbox.for_worker(WORKER_IDLE)
        } else {
            inbox
        };
        let (turn, mut rx) = if let Some(Waiting {
            prompt: send,
            events,
            turn,
        }) = waiting
        {
            let _ = send.send((prompt.to_owned(), images.to_vec(), inbox));
            (turn, events)
        } else {
            let (tx, rx) = mpsc::unbounded_channel();
            let turn = async move {
                CliTurn {
                    launch: self.launch,
                    scope: self.scope,
                    resume: session.as_deref(),
                    prompt,
                    images,
                    cancel: self.cancel,
                    quota_root: Some(self.quota_root),
                    mcp: self.mcp,
                    inbox: Some(&inbox),
                    background: self.background,
                }
                .run(tx)
                .await
            };
            (
                Box::pin(turn) as std::pin::Pin<Box<dyn Future<Output = _> + Send + '_>>,
                rx,
            )
        };
        let forward = async {
            let mut said = Vec::new();
            let mut spent = Vec::new();
            let mut context = None;
            while let Some(event) = rx.recv().await {
                match &event {
                    CliEvent::Agent(AgentEvent::Message { text }) => {
                        said.push(Said::Text(Role::Assistant, text.clone()));
                    }
                    CliEvent::Agent(AgentEvent::UserMessage { text }) => {
                        said.push(Said::Text(Role::User, text.clone()));
                    }
                    CliEvent::Agent(
                        event @ (AgentEvent::ToolCall { .. } | AgentEvent::ToolResult { .. }),
                    ) => said.push(Said::Tool(event.clone())),
                    CliEvent::Agent(AgentEvent::Usage { usage, millis }) => {
                        spent.push((*usage, *millis));
                    }
                    CliEvent::State(report) => {
                        context = report.usage.map(|u| u.context).or(context);
                        if let Err(err) = self.states.apply(self.id, report) {
                            tracing::warn!("cannot save the CLI state of {}: {err}", self.id);
                        }
                    }
                    _ => {}
                }
                let _ = self.events.send(event);
            }
            (said, spent, context)
        };
        let (end, (said, spent, context)) = tokio::join!(turn, forward);
        for (usage, millis) in spent {
            thread.usage.add(usage);
            thread.speed.add(usage.output_tokens, millis);
        }
        if let Some(context) = context {
            thread.context_tokens = context;
        }
        let start = thread.messages.len();
        for said in said {
            match said {
                Said::Text(role, text) => thread.messages.push(Message {
                    role,
                    content: vec![ContentBlock::Text { text }],
                    raw: None,
                }),
                Said::Tool(event) => thread.note_tool(event),
            }
        }
        let error = match &end {
            Err(e) => Some(e.to_string()),
            Ok(turn) if turn.cancelled => Some("Cancelled".to_string()),
            Ok(_) => None,
        };
        crate::agent::ThreadStore::new(self.quota_root).record_call(
            self.id,
            serde_json::json!({
                "cli":true,"prompt":prompt,"error":error,"model":model,
                "index":thread.compacted_messages+start,
                "end":thread.compacted_messages+thread.messages.len(),
                "input":thread.messages.get(start.saturating_sub(1)).map(|m|&m.content),
                "events":thread.messages.iter().skip(start).map(|m|serde_json::json!({"role":m.role,"content":m.content})).collect::<Vec<_>>()
            }),
        );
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
        let second = pass
            .run(thread, (&TurnGateHelpers::note(&reason), &[]), None)
            .await?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::StopReason;

    fn said(text: &str) -> AgentThread {
        let mut thread = AgentThread::new("t".into(), ".".into(), String::new());
        thread.messages.push(Message {
            role: Role::Assistant,
            content: vec![ContentBlock::Text { text: text.into() }],
            raw: None,
        });
        thread
    }

    fn ended(cancelled: bool) -> Result<CliTurnEnd, CliError> {
        Ok(CliTurnEnd {
            session_id: "s".into(),
            stop: StopReason::EndTurn,
            cancelled,
        })
    }

    #[test]
    fn a_cli_limit_comes_from_the_error_or_a_reply_that_says_the_limit_is_used_up() {
        let none = said("ok");
        let err = Err(CliError::Protocol {
            reason: "Claude AI usage limit reached|1794322800".into(),
        });
        let limit = CliThreadTurn::limit_of(&err, &none).unwrap();
        assert_eq!(limit.reset_ms, Some(1_794_322_800_000));
        let other = Err(CliError::Protocol {
            reason: "broken pipe".into(),
        });
        assert_eq!(CliThreadTurn::limit_of(&other, &none), None);
        let used_up = said("You've hit your limit · resets 3pm");
        assert!(CliThreadTurn::limit_of(&ended(false), &used_up).is_some());
        assert_eq!(CliThreadTurn::limit_of(&ended(true), &used_up), None);
        let talk = said("I added a rate limit to the handler.");
        assert_eq!(CliThreadTurn::limit_of(&ended(false), &talk), None);
    }
}
