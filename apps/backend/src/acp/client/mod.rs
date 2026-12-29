//! Connor as an ACP *client*: runs one turn of a vendor's agent CLI through its
//! user-installed ACP adapter (`claude-agent-acp`, `codex-acp`, `opencode acp`), for a provider instance
//! ([`crate::llm::ProviderInstances`]).
//!
//! One adapter process per turn, in the thread's scope folder:
//! `initialize` → `session/new` (or `session/load` to continue) → the pinned approval
//! mode → `session/prompt`. Agent text, tool calls and tool results become
//! [`AgentEvent`]s. Every `session/request_permission` goes through Connor's scope check
//! ([`CliScope`]): allowed, refused, or asked of the user ([`CliEvent::Ask`]). A request
//! nobody answers is refused, and "allow always" is never sent to the agent.
//!
//! Fails closed: an adapter that reports no session mode (neither `modes` nor a mode
//! selector in `configOptions`), does not offer the pinned mode, or leaves it during the
//! turn is stopped.
//! No `fs/*` or `terminal/*` capability is offered, so the agent's own tools do the work
//! and ask through `session/request_permission`.

mod gate;
mod mapper;
mod mode;
mod one_shot;
mod probe;
mod steer;
mod thread;
mod transport;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::schema::v1::{
    CancelNotification, ContentBlock, HttpHeader, Implementation, InitializeRequest,
    LoadSessionRequest, McpServer, McpServerHttp, NewSessionRequest, PermissionOption,
    PermissionOptionKind, PromptRequest, RequestPermissionOutcome, RequestPermissionRequest,
    RequestPermissionResponse, SelectedPermissionOutcome, SessionConfigOption, SessionId,
    SessionNotification, SetSessionConfigOptionRequest, SetSessionModeRequest,
    StopReason as AcpStop, TextContent, Usage as AcpUsage,
};
use agent_client_protocol::{Agent, Client, ConnectionTo};
use tokio::sync::{mpsc, oneshot, watch};

pub use gate::{CliAsk, CliScope};
use gate::{ToolInfo, Verdict};
use mapper::UpdateMapper;
use mode::ModeState;
pub use one_shot::CliOneShot;
pub use probe::CliModelProbe;
pub use steer::CliInbox;
pub use thread::CliThreadTurn;
use transport::AdapterProcess;

use crate::agent::{
    AgentEvent, CliRunState, CliStateReport, Decision, PermissionAnswer, QueuedMessage, RunCancel,
};
use crate::llm::{CliLaunch, StopReason, Usage};

/// Time for the adapter to start a session.
const START_TIMEOUT: Duration = Duration::from_mins(1);

/// What a CLI turn reports while it runs.
#[derive(Debug)]
pub enum CliEvent {
    Agent(AgentEvent),
    /// Answer on `reply`; a dropped `reply` denies.
    Ask {
        ask: CliAsk,
        reply: oneshot::Sender<Decision>,
    },
    /// The agent's state changed: `working` with the session id once the session is up,
    /// `blocked` while a permission waits for the user, `idle` when the turn ends.
    State(CliStateReport),
}

#[derive(Debug, thiserror::Error)]
pub enum CliError {
    #[error("cannot start the adapter: {reason}")]
    Start { reason: String },
    /// Connor cannot keep every write and command behind its approval.
    #[error("refused to run: {reason}")]
    Mode { reason: String },
    #[error("the adapter failed: {reason}")]
    Protocol { reason: String },
}

/// An MCP server Connor gives the agent's session (#670): the per-turn `delegate` tool of
/// `connor tui`, on 127.0.0.1 with a per-turn secret in `headers`. Passed only to an
/// adapter that takes HTTP MCP servers (`mcpCapabilities.http`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliMcp {
    pub name: String,
    pub url: String,
    /// Sent on each request, e.g. `Authorization: Bearer <secret>`.
    pub headers: Vec<(String, String)>,
}

/// One turn on a CLI instance.
pub struct CliTurn<'a> {
    pub launch: &'a CliLaunch,
    pub scope: &'a CliScope,
    /// The ACP session to continue (`session/load`); `None` starts a new one.
    pub resume: Option<&'a str>,
    pub prompt: &'a str,
    /// Stops the turn: Connor sends `session/cancel` and waits for the agent to end it.
    pub cancel: Option<&'a RunCancel>,
    /// The repo whose session data keeps the quota windows the adapter reports
    /// (`llm::CliQuotas`); `None` keeps nothing.
    pub quota_root: Option<&'a std::path::Path>,
    /// Connor's MCP server for the session; `None` = the session gets no MCP server.
    pub mcp: Option<&'a CliMcp>,
    /// The user's queued messages, which the turn takes; `None` = it takes none.
    pub inbox: Option<&'a CliInbox>,
}

/// How the turn ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliTurnEnd {
    /// Pass it as [`CliTurn::resume`] to continue the conversation.
    pub session_id: String,
    pub stop: StopReason,
    /// The turn was cancelled (by the agent, or by Connor when the agent left its mode).
    pub cancelled: bool,
}

/// State the connection handlers share.
struct Shared {
    mapper: Mutex<UpdateMapper>,
    scope: CliScope,
    cancel: Option<RunCancel>,
    events: mpsc::UnboundedSender<CliEvent>,
    /// Held while one request is with the user: an agent with parallel tool calls may ask
    /// again before the answer, and the frontends show one request at a time.
    asking: tokio::sync::Mutex<()>,
    /// The state of the last report.
    state: Mutex<CliRunState>,
    /// The agent takes messages inside a turn.
    steers: AtomicBool,
    /// A tool call runs or waits for an answer.
    in_tool: watch::Sender<bool>,
    /// What the agent says while it takes a message: it shows after that message.
    held: Mutex<Option<Vec<AgentEvent>>>,
}

impl Shared {
    fn mapper(&self) -> std::sync::MutexGuard<'_, UpdateMapper> {
        self.mapper.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn emit(&self, event: AgentEvent) {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(held) = held.as_mut() {
            held.push(event);
            return;
        }
        let _ = self.events.send(CliEvent::Agent(event));
    }

    /// Shows what the agent said so far, and holds what it says from now on.
    fn hold(&self) {
        let said = self.mapper().flush();
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(said) = said {
            let _ = self.events.send(CliEvent::Agent(said));
        }
        *held = Some(Vec::new());
    }

    /// Shows the messages the agent took (none: it took nothing), then what it said since
    /// [`Self::hold`].
    fn release(&self, taken: Vec<QueuedMessage>) {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let messages = taken
            .into_iter()
            .map(|item| AgentEvent::UserMessage { text: item.text });
        for event in messages.chain(held.take().unwrap_or_default()) {
            let _ = self.events.send(CliEvent::Agent(event));
        }
    }

    fn report(&self, state: CliRunState, session_id: Option<String>) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = state;
        let (model, usage) = {
            let mapper = self.mapper();
            (mapper.model.clone(), mapper.usage)
        };
        let report = CliStateReport::now(state, session_id)
            .with_model(model)
            .with_usage(usage)
            .with_steers(self.steers.load(Ordering::Relaxed));
        let _ = self.events.send(CliEvent::State(report));
    }

    /// The session's size or cost changed; its state did not.
    fn report_usage(&self) {
        let state = *self.state.lock().unwrap_or_else(PoisonError::into_inner);
        self.report(state, None);
    }

    /// Says when the first tool call starts and the last one ends.
    fn note_tools(&self) {
        let busy = self.mapper().clock.in_tool();
        self.in_tool
            .send_if_modified(|now| std::mem::replace(now, busy) != busy);
    }

    /// The tokens of the turn, and the time its model worked. ACP counts cached tokens
    /// apart from the input, as Anthropic does.
    fn emit_usage(&self, usage: &AcpUsage) {
        let millis = self.mapper().clock.stop(Instant::now());
        self.emit(AgentEvent::Usage {
            usage: Usage {
                input_tokens: usage.input_tokens,
                output_tokens: usage.output_tokens,
                cache_read_tokens: usage.cached_read_tokens.unwrap_or_default(),
                cache_write_tokens: usage.cached_write_tokens.unwrap_or_default(),
            },
            millis,
        });
    }
}

impl CliTurn<'_> {
    /// Runs the turn; events go to `events` while it runs.
    pub async fn run(
        self,
        events: mpsc::UnboundedSender<CliEvent>,
    ) -> Result<CliTurnEnd, CliError> {
        let (process, lines) = AdapterProcess::spawn(self.launch, self.scope.cwd())?;
        let shared = Arc::new(Shared {
            cancel: self.cancel.cloned(),
            mapper: Mutex::new(UpdateMapper::new(&self.launch.mode, self.scope.root())),
            scope: self.scope.clone(),
            events,
            asking: tokio::sync::Mutex::new(()),
            state: Mutex::new(CliRunState::Working),
            steers: AtomicBool::new(false),
            in_tool: watch::Sender::new(false),
            held: Mutex::new(None),
        });
        let on_update = Arc::clone(&shared);
        let on_permission = Arc::clone(&shared);
        let on_end = Arc::clone(&shared);
        let result = Client
            .builder()
            .name("connor")
            .on_receive_notification(
                async move |notification: SessionNotification, cx: ConnectionTo<Agent>| {
                    Self::on_update(&on_update, notification, &cx)
                },
                agent_client_protocol::on_receive_notification!(),
            )
            .on_receive_request(
                async move |request: RequestPermissionRequest,
                            responder,
                            cx: ConnectionTo<Agent>| {
                    let options = request.options.clone();
                    let shared = Arc::clone(&on_permission);
                    match Self::judge(&on_permission, &request) {
                        Ok(decision) => responder.respond(Self::outcome(decision, &options)),
                        Err(request) => cx.spawn(async move {
                            let next = shared.asking.lock();
                            let decision = match RunCancel::race(shared.cancel.as_ref(), next).await
                            {
                                Some(_asking) => {
                                    let decision = Self::ask(&shared, request).await;
                                    shared.report(CliRunState::Working, None);
                                    decision
                                }
                                None => Decision::Deny,
                            };
                            responder.respond(Self::outcome(decision, &options))
                        }),
                    }
                },
                agent_client_protocol::on_receive_request!(),
            )
            .connect_with(lines, async |cx: ConnectionTo<Agent>| {
                Ok(self.converse(&shared, &cx).await)
            })
            .await;
        let end = match result {
            Ok(end) => end,
            Err(err) => Err(CliError::Protocol {
                reason: err.to_string(),
            }),
        };
        if end.is_err() {
            on_end.report(CliRunState::Idle, None);
        }
        self.keep_quota(&on_end);
        end.map_err(|err| Self::with_stderr(err, &process))
    }

    /// Saves the quota windows of this turn, also after an error (a used-up limit).
    fn keep_quota(&self, shared: &Shared) {
        let windows = std::mem::take(&mut shared.mapper().quota);
        if let Some(root) = self.quota_root
            && let Err(err) =
                crate::llm::CliQuotas::new(root).record(&self.launch.instance, &windows)
        {
            tracing::warn!("cannot save the quota of {}: {err}", self.launch.instance);
        }
    }

    async fn converse(
        &self,
        shared: &Shared,
        cx: &ConnectionTo<Agent>,
    ) -> Result<CliTurnEnd, CliError> {
        let session = tokio::time::timeout(START_TIMEOUT, self.start(shared, cx))
            .await
            .map_err(|_| CliError::Start {
                reason: format!(
                    "no session after {} s (is the CLI signed in?)",
                    START_TIMEOUT.as_secs()
                ),
            })??;
        shared.report(CliRunState::Working, Some(session.0.to_string()));
        // An agent that takes no messages inside a turn gets one message per turn.
        let mut inbox = self.inbox.filter(|_| shared.steers.load(Ordering::Relaxed));
        let waiting = inbox.map_or_default(CliInbox::waiting);
        let texts = std::iter::once(self.prompt).chain(waiting.iter().map(|q| q.text.as_str()));
        let prompt = PromptRequest::new(
            session.clone(),
            texts
                .map(|text| ContentBlock::Text(TextContent::new(text)))
                .collect::<Vec<_>>(),
        );
        if let Some(inbox) = inbox.filter(|_| !waiting.is_empty()) {
            inbox.taken(&waiting);
            shared.release(waiting);
        }
        shared.mapper().clock.start(Instant::now());
        let sent = cx.send_request(prompt).block_task();
        tokio::pin!(sent);
        let mut cancel = self.cancel;
        let response = loop {
            let cancelled = async {
                match cancel {
                    Some(cancel) => cancel.cancelled().await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                biased;
                response = &mut sent => break response,
                () = cancelled => {
                    cx.send_notification(CancelNotification::new(session.clone()))
                        .map_err(Self::protocol)?;
                    (cancel, inbox) = (None, None);
                }
                items = CliInbox::next(inbox, shared.in_tool.subscribe()) => {
                    shared.hold();
                    let taken = match inbox {
                        Some(to) => to.send(cx, &session, &items).await,
                        None => false,
                    };
                    if taken {
                        shared.release(items);
                    } else {
                        // They start the next turn.
                        shared.release(Vec::new());
                        inbox = None;
                    }
                }
            }
        }
        .map_err(Self::protocol)?;
        let (message, left) = {
            let mut mapper = shared.mapper();
            (mapper.flush(), mapper.left_mode.clone())
        };
        if let Some(message) = message {
            shared.emit(message);
        }
        if let Some(usage) = &response.usage {
            shared.emit_usage(usage);
        }
        if let Some(mode) = left {
            return Err(CliError::Mode {
                reason: format!(
                    "the agent switched from the pinned mode `{}` to `{mode}`; the turn was stopped",
                    self.launch.mode
                ),
            });
        }
        let (stop, cancelled) = match response.stop_reason {
            AcpStop::EndTurn => (StopReason::EndTurn, false),
            AcpStop::MaxTokens => (StopReason::MaxTokens, false),
            AcpStop::Refusal => (StopReason::Refusal(String::new()), false),
            AcpStop::MaxTurnRequests => (StopReason::EndTurn, false),
            _ => (StopReason::EndTurn, true),
        };
        shared.report(CliRunState::Idle, Some(session.0.to_string()));
        shared.emit(AgentEvent::Done { stop: stop.clone() });
        Ok(CliTurnEnd {
            session_id: session.0.to_string(),
            stop,
            cancelled,
        })
    }

    /// `initialize`, then a new or loaded session in the pinned mode.
    async fn start(
        &self,
        shared: &Shared,
        cx: &ConnectionTo<Agent>,
    ) -> Result<SessionId, CliError> {
        let init = cx
            .send_request(
                InitializeRequest::new(ProtocolVersion::V1)
                    .client_info(Implementation::new("connor", env!("CARGO_PKG_VERSION"))),
            )
            .block_task()
            .await
            .map_err(Self::protocol)?;
        shared
            .steers
            .store(CliInbox::offered(&init), Ordering::Relaxed);
        let cwd = self.scope.cwd().to_path_buf();
        let servers = self.mcp_servers(shared, init.agent_capabilities.mcp_capabilities.http);
        let (session, modes, model) = if let Some(id) = self.resume {
            if !init.agent_capabilities.load_session {
                return Err(CliError::Start {
                    reason: "the adapter cannot continue a session (no `loadSession`)".to_string(),
                });
            }
            let session = SessionId::new(id);
            shared.mapper().replaying = true;
            let loaded = cx
                .send_request(LoadSessionRequest::new(session.clone(), cwd).mcp_servers(servers))
                .block_task()
                .await;
            shared.mapper().replaying = false;
            let loaded = loaded.map_err(Self::protocol)?;
            shared
                .mapper()
                .note_options(loaded.config_options.as_deref().unwrap_or_default());
            let model = loaded
                .config_options
                .as_deref()
                .and_then(ModeState::model_from_options);
            let modes = ModeState::from_reply(loaded.modes, loaded.config_options.as_deref());
            (session, modes, model)
        } else {
            let created = cx
                .send_request(NewSessionRequest::new(cwd).mcp_servers(servers))
                .block_task()
                .await
                .map_err(Self::protocol)?;
            shared
                .mapper()
                .note_options(created.config_options.as_deref().unwrap_or_default());
            let model = created
                .config_options
                .as_deref()
                .and_then(ModeState::model_from_options);
            let modes = ModeState::from_reply(created.modes, created.config_options.as_deref());
            (created.session_id, modes, model)
        };
        self.pin_mode(cx, &session, modes).await?;
        if let Some(options) = self.pick_model(cx, &session, model).await? {
            // Another model can have another effort.
            shared.mapper().note_options(&options);
        }
        Ok(session)
    }

    /// The session's MCP servers: Connor's, when the adapter takes HTTP servers. Without
    /// it the agent works as before, and a notice says that `delegate` is not offered.
    fn mcp_servers(&self, shared: &Shared, http: bool) -> Vec<McpServer> {
        let Some(mcp) = self.mcp else {
            return Vec::new();
        };
        if !http {
            shared.emit(AgentEvent::Notice {
                text: format!(
                    "the `{}` adapter takes no HTTP MCP servers, so this turn has no `delegate`",
                    self.launch.instance
                ),
            });
            return Vec::new();
        }
        let headers = mcp
            .headers
            .iter()
            .map(|(name, value)| HttpHeader::new(name.clone(), value.clone()))
            .collect();
        vec![McpServer::Http(
            McpServerHttp::new(mcp.name.clone(), mcp.url.clone()).headers(headers),
        )]
    }

    /// Puts the session in the pinned mode, or refuses when it cannot.
    async fn pin_mode(
        &self,
        cx: &ConnectionTo<Agent>,
        session: &SessionId,
        modes: Option<ModeState>,
    ) -> Result<(), CliError> {
        let pinned = self.launch.mode.as_str();
        let Some(modes) = modes else {
            return Err(CliError::Mode {
                reason: format!(
                    "the adapter reports no session modes, so Connor cannot pin `{pinned}` and keep writes behind its approval"
                ),
            });
        };
        if !modes.offered.iter().any(|m| m == pinned) {
            return Err(CliError::Mode {
                reason: format!(
                    "the adapter does not offer mode `{pinned}` (it offers {}); set `mode` for the instance",
                    modes.offered.join(", ")
                ),
            });
        }
        if modes.current == pinned {
            return Ok(());
        }
        let set = if let Some(id) = modes.config_id {
            let request = SetSessionConfigOptionRequest::new(session.clone(), id, pinned);
            cx.send_request(request).block_task().await.map(|_| ())
        } else {
            let request = SetSessionModeRequest::new(session.clone(), pinned.to_string());
            cx.send_request(request).block_task().await.map(|_| ())
        };
        set.map_err(Self::protocol)
    }

    /// Selects the instance's model through the session's model selector: its `model`
    /// (refused when the adapter has no selector or does not offer it), else the first
    /// preferred model the agent offers, else the agent's own. Returns the session's
    /// options after a change.
    async fn pick_model(
        &self,
        cx: &ConnectionTo<Agent>,
        session: &SessionId,
        selector: Option<ModeState>,
    ) -> Result<Option<Vec<SessionConfigOption>>, CliError> {
        let start = |reason: String| CliError::Start { reason };
        let wanted = match (self.launch.model.as_deref(), &selector) {
            (Some(wanted), None) => {
                return Err(start(format!(
                    "the adapter has no model selector, so model `{wanted}` cannot be set; remove `model` from the instance"
                )));
            }
            (Some(wanted), Some(selector)) => {
                if !selector.offered.iter().any(|m| m == wanted) {
                    return Err(start(format!(
                        "the agent does not offer model `{wanted}` (it offers {}); set `model` for the instance",
                        selector.offered.join(", ")
                    )));
                }
                wanted
            }
            (None, Some(selector)) => {
                let preferred = self.launch.preferred_models.iter();
                match preferred.into_iter().find(|m| selector.offered.contains(m)) {
                    Some(model) => model.as_str(),
                    None => return Ok(None),
                }
            }
            (None, None) => return Ok(None),
        };
        let Some(selector) = selector else {
            return Ok(None);
        };
        let Some(id) = selector.config_id.filter(|_| selector.current != wanted) else {
            return Ok(None);
        };
        cx.send_request(SetSessionConfigOptionRequest::new(
            session.clone(),
            id,
            wanted,
        ))
        .block_task()
        .await
        .map(|set| Some(set.config_options))
        .map_err(Self::protocol)
    }

    fn on_update(
        shared: &Shared,
        notification: SessionNotification,
        cx: &ConnectionTo<Agent>,
    ) -> Result<(), agent_client_protocol::Error> {
        let (events, left, grown) = {
            let mut mapper = shared.mapper();
            let before = mapper.usage;
            let events = mapper.update(notification.update);
            (events, mapper.left_mode.is_some(), mapper.usage != before)
        };
        if grown {
            shared.report_usage();
        }
        for event in events {
            shared.emit(event);
        }
        shared.note_tools();
        if left {
            cx.send_notification(CancelNotification::new(notification.session_id))?;
        }
        Ok(())
    }

    /// The answer of the `permission_request` hooks, else the user's. A dropped sender
    /// (nobody answered) denies.
    async fn ask(shared: &Shared, (ask, info): (CliAsk, ToolInfo)) -> Decision {
        let hooks = shared.scope.ask_hooks(&ask, &info);
        // A cancelled turn asks nobody.
        let Some((answer, events)) = RunCancel::race(shared.cancel.as_ref(), hooks).await else {
            return Decision::Deny;
        };
        for event in events {
            shared.emit(event);
        }
        match answer {
            PermissionAnswer::Allow => return Decision::AllowOnce,
            PermissionAnswer::Deny(_) => return Decision::Deny,
            PermissionAnswer::Ask => {}
        }
        let (reply, answer) = oneshot::channel();
        shared.report(CliRunState::Blocked, None);
        shared.scope.notify(&ask);
        // No listener: the dropped sender denies.
        let _ = shared.events.send(CliEvent::Ask { ask, reply });
        // A cancel denies too: the frontend may no longer answer (its terminal closed).
        match RunCancel::race(shared.cancel.as_ref(), answer).await {
            Some(Ok(decision)) => decision,
            Some(Err(_)) | None => Decision::Deny,
        }
    }

    /// The verdict now, or the request to ask about.
    fn judge(
        shared: &Shared,
        request: &RequestPermissionRequest,
    ) -> Result<Decision, (CliAsk, ToolInfo)> {
        let id = request.tool_call.tool_call_id.0.to_string();
        let (info, left, started) = {
            let mut mapper = shared.mapper();
            (
                mapper.tool(&id, &request.tool_call.fields),
                mapper.left_mode.is_some(),
                mapper.announce(&id),
            )
        };
        shared.note_tools();
        // The user sees the call before the question about it.
        if let Some(started) = started {
            shared.emit(started);
        }
        if left {
            return Ok(Decision::Deny);
        }
        match shared.scope.judge(&id, &info) {
            Verdict::Allow => Ok(Decision::AllowOnce),
            Verdict::Deny(reason) => {
                shared.emit(AgentEvent::Notice {
                    text: format!("refused `{}`: {reason}", info.title),
                });
                Ok(Decision::Deny)
            }
            Verdict::Ask(ask) => Err((ask, info)),
        }
    }

    /// The agent's option for the decision. "Always" is sent as "once": a standing rule
    /// inside the CLI would skip Connor's check next time. No matching option cancels.
    fn outcome(decision: Decision, options: &[PermissionOption]) -> RequestPermissionResponse {
        let wanted = match decision {
            Decision::AllowOnce | Decision::AllowAlways => PermissionOptionKind::AllowOnce,
            Decision::Deny => PermissionOptionKind::RejectOnce,
        };
        let outcome = options.iter().find(|o| o.kind == wanted).map_or(
            RequestPermissionOutcome::Cancelled,
            |o| {
                RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(
                    o.option_id.clone(),
                ))
            },
        );
        RequestPermissionResponse::new(outcome)
    }

    fn protocol(err: agent_client_protocol::Error) -> CliError {
        CliError::Protocol {
            reason: err.to_string(),
        }
    }

    /// Adds the adapter's stderr (a missing login shows there).
    fn with_stderr(err: CliError, process: &AdapterProcess) -> CliError {
        let tail = process.stderr_tail();
        if tail.is_empty() {
            return err;
        }
        let add = |reason: String| format!("{reason}\nadapter stderr:\n{tail}");
        match err {
            CliError::Start { reason } => CliError::Start {
                reason: add(reason),
            },
            CliError::Mode { reason } => CliError::Mode {
                reason: add(reason),
            },
            CliError::Protocol { reason } => CliError::Protocol {
                reason: add(reason),
            },
        }
    }
}
