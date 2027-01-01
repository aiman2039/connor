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

mod background;
mod gate;
mod lasting;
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
    CancelNotification, ClientCapabilities, CloseSessionRequest, ContentBlock, HttpHeader,
    ImageContent, Implementation, InitializeRequest, LoadSessionRequest, McpServer, McpServerHttp,
    NewSessionRequest, PermissionOption, PermissionOptionKind, PromptRequest,
    RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse,
    SelectedPermissionOutcome, SessionConfigOption, SessionId, SessionNotification, SessionUpdate,
    SetSessionConfigOptionRequest, SetSessionModeRequest, StopReason as AcpStop, TextContent,
    Usage as AcpUsage,
};
use agent_client_protocol::{Agent, Client, ConnectionTo, UntypedMessage};
use tokio::sync::{Notify, mpsc, oneshot, watch};

use background::{BackgroundWork, LIST_WAIT};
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
use crate::llm::{CliLaunch, ImageRef, StopReason, Usage};

/// Time for the adapter to start a session.
const START_TIMEOUT: Duration = Duration::from_mins(1);
/// How often and after what time a session that is still in use is asked for again.
const BUSY_TRIES: u32 = 20;
const BUSY_WAIT: Duration = Duration::from_millis(500);
/// Time for the agent to close its session at the end of a turn.
const CLOSE_WAIT: Duration = Duration::from_secs(3);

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
    /// Images that go with the prompt (`@image` of the user), with their `data`.
    pub images: &'a [ImageRef],
    /// Stops the turn: Connor sends `session/cancel` and waits for the agent to end it.
    pub cancel: Option<&'a RunCancel>,
    /// The repo whose session data keeps the quota windows the adapter reports
    /// (`llm::CliQuotas`); `None` keeps nothing.
    pub quota_root: Option<&'a std::path::Path>,
    /// Connor's MCP server for the session; `None` = the session gets no MCP server.
    pub mcp: Option<&'a CliMcp>,
    /// The user's queued messages, which the turn takes; `None` = it takes none.
    pub inbox: Option<&'a CliInbox>,
    /// The turn stays open while the agent has work in the background ([`background`]);
    /// `false`: the end of the turn stops that work.
    pub background: bool,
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
    /// The agent can close a session.
    closes: AtomicBool,
    /// The agent takes images in a prompt.
    images: AtomicBool,
    /// A tool call runs or waits for an answer.
    in_tool: watch::Sender<bool>,
    /// What the agent says while it takes a message: it shows after that message.
    held: Mutex<Option<Vec<AgentEvent>>>,
    /// `None`: the end of the turn stops what the agent left running.
    work: Option<Mutex<BackgroundWork>>,
    /// `work` has news.
    work_news: Notify,
}

/// What follows a reply of the agent that ended its turn.
enum AfterTurn {
    End,
    /// The background work of a worker had no news for this long.
    Idle(Duration),
    /// Connor's note about work that ended, and the messages of the user.
    Prompt(Option<String>, Vec<QueuedMessage>),
}

impl Shared {
    fn mapper(&self) -> std::sync::MutexGuard<'_, UpdateMapper> {
        self.mapper.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn work(&self) -> Option<std::sync::MutexGuard<'_, BackgroundWork>> {
        let work = self.work.as_ref()?;
        Some(work.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// The agent's text so far, as a message.
    fn flush(&self) {
        let said = self.mapper().flush();
        if let Some(said) = said {
            self.emit(said);
        }
    }

    fn emit(&self, event: AgentEvent) {
        if let Some(mut work) = self.work() {
            work.keep_output(&event);
        }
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

type FirstPrompt = oneshot::Receiver<(String, Vec<ImageRef>, CliInbox)>;

impl CliTurn<'_> {
    /// Runs the turn; events go to `events` while it runs.
    pub async fn run(
        self,
        events: mpsc::UnboundedSender<CliEvent>,
    ) -> Result<CliTurnEnd, CliError> {
        self.connect(events, None).await
    }

    async fn connect(
        self,
        events: mpsc::UnboundedSender<CliEvent>,
        first: Option<(FirstPrompt, watch::Sender<bool>)>,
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
            closes: AtomicBool::new(false),
            images: AtomicBool::new(false),
            in_tool: watch::Sender::new(false),
            held: Mutex::new(None),
            work: self.background.then(Mutex::default),
            work_news: Notify::new(),
        });
        let on_update = Arc::clone(&shared);
        let on_permission = Arc::clone(&shared);
        let on_end = Arc::clone(&shared);
        let result = Client
            .builder()
            .name("connor")
            .on_receive_notification(
                async move |notification: UntypedMessage, cx: ConnectionTo<Agent>| {
                    Self::on_notification(&on_update, notification, &cx)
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
                let session = tokio::time::timeout(START_TIMEOUT, self.start(&shared, &cx)).await;
                let session = match session {
                    Ok(Ok(session)) => session,
                    Ok(Err(err)) => return Ok(Err(err)),
                    Err(_) => {
                        return Ok(Err(CliError::Start {
                            reason: format!(
                                "no session after {} s (is the CLI signed in?)",
                                START_TIMEOUT.as_secs()
                            ),
                        }));
                    }
                };
                if let Some((first, ready)) = first {
                    ready.send_replace(true);
                    let Ok((prompt, images, inbox)) = first.await else {
                        Self::close(&shared, &cx, &session).await;
                        return Ok(Err(CliError::Start {
                            reason: "thread closed".into(),
                        }));
                    };
                    let turn = CliTurn {
                        prompt: &prompt,
                        images: &images,
                        inbox: Some(&inbox),
                        ..self
                    };
                    return Ok(turn.converse(&shared, &cx, session).await);
                }
                Ok(self.converse(&shared, &cx, session).await)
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
        session: SessionId,
    ) -> Result<CliTurnEnd, CliError> {
        shared.report(CliRunState::Working, Some(session.0.to_string()));
        // An agent that takes no messages inside a turn gets one message per turn.
        let mut inbox = self.inbox.filter(|_| shared.steers.load(Ordering::Relaxed));
        let waiting = inbox.map_or_default(|inbox| inbox.waiting(false));
        let texts = std::iter::once(self.prompt.to_string()).chain(self.worded(&waiting));
        let mut prompt = Self::prompt_of(&session, texts);
        // After the user's own message, before the queued ones.
        prompt.prompt.splice(1..1, self.image_blocks(shared));
        if let Some(inbox) = inbox.filter(|_| !waiting.is_empty()) {
            inbox.taken(&waiting);
            shared.release(waiting);
        }
        let mut cancel = self.cancel;
        let ((stop, cancelled), idle) = loop {
            let ended = self
                .one_turn(shared, cx, (&session, prompt), (&mut inbox, &mut cancel))
                .await?;
            // A cancelled turn stops everything.
            let next = if ended.1 || cancel.is_none() {
                AfterTurn::End
            } else {
                self.after_turn(shared, cx, &session).await
            };
            let (note, items) = match next {
                AfterTurn::Prompt(note, items) => (note, items),
                AfterTurn::End => {
                    self.check_mode(shared)?;
                    break (ended, None);
                }
                AfterTurn::Idle(limit) => {
                    self.check_mode(shared)?;
                    break (ended, Some(limit));
                }
            };
            inbox = self.inbox.filter(|_| shared.steers.load(Ordering::Relaxed));
            let texts = note.into_iter().chain(self.worded(&items));
            prompt = Self::prompt_of(&session, texts);
            if let Some(inbox) = self.inbox.filter(|_| !items.is_empty()) {
                inbox.taken(&items);
                shared.release(items);
            }
        };
        self.stop_work(shared, cx, &session, idle).await;
        Self::close(shared, cx, &session).await;
        shared.report(CliRunState::Idle, Some(session.0.to_string()));
        shared.emit(AgentEvent::Done { stop: stop.clone() });
        Ok(CliTurnEnd {
            session_id: session.0.to_string(),
            stop,
            cancelled,
        })
    }

    /// The user's queued messages as the agent gets them.
    fn worded(&self, items: &[QueuedMessage]) -> Vec<String> {
        self.inbox.map_or_default(|inbox| inbox.worded(items))
    }

    /// Tells the agent that this process is done with the session, so that the next turn can
    /// load it at once: the process of Codex lives on for a while and would keep it.
    async fn close(shared: &Shared, cx: &ConnectionTo<Agent>, session: &SessionId) {
        if !shared.closes.load(Ordering::Relaxed) {
            return;
        }
        let closed = cx.send_request(CloseSessionRequest::new(session.clone()));
        match tokio::time::timeout(CLOSE_WAIT, closed.block_task()).await {
            Ok(Ok(_)) => {}
            Ok(Err(err)) => tracing::warn!("the agent did not close its session: {err}"),
            Err(_) => tracing::warn!("the agent did not close its session in time"),
        }
    }

    /// The images as the agent gets them; one that it cannot take is named instead.
    fn image_blocks(&self, shared: &Shared) -> Vec<ContentBlock> {
        let takes = shared.images.load(Ordering::Relaxed);
        let block = |image: &ImageRef| match &image.data {
            Some(data) if takes => {
                ContentBlock::Image(ImageContent::new(data.to_string(), &image.media_type))
            }
            _ => ContentBlock::Text(TextContent::new(format!(
                "[context] The user attached the image `{}`, which could not be sent to you.",
                image.name.as_deref().unwrap_or("image")
            ))),
        };
        self.images.iter().map(block).collect()
    }

    fn prompt_of(session: &SessionId, texts: impl Iterator<Item = String>) -> PromptRequest {
        let blocks = texts.map(|text| ContentBlock::Text(TextContent::new(text)));
        PromptRequest::new(session.clone(), blocks.collect::<Vec<_>>())
    }

    /// The agent left the pinned mode: the turn was stopped.
    fn check_mode(&self, shared: &Shared) -> Result<(), CliError> {
        match shared.mapper().left_mode.clone() {
            None => Ok(()),
            Some(mode) => Err(CliError::Mode {
                reason: format!(
                    "the agent switched from the pinned mode `{}` to `{mode}`; the turn was stopped",
                    self.launch.mode
                ),
            }),
        }
    }

    /// Sends one prompt and waits for the end of the agent's turn: how it ended, and whether
    /// it was cancelled.
    async fn one_turn(
        &self,
        shared: &Shared,
        cx: &ConnectionTo<Agent>,
        (session, prompt): (&SessionId, PromptRequest),
        (inbox, cancel): (&mut Option<&CliInbox>, &mut Option<&RunCancel>),
    ) -> Result<(StopReason, bool), CliError> {
        let goes_on = shared.work().and_then(|mut work| work.turn_ends(false));
        if let Some(event) = goes_on {
            shared.emit(event);
        }
        shared.mapper().clock.start(Instant::now());
        let sent = cx.send_request(prompt).block_task();
        tokio::pin!(sent);
        let response = loop {
            let cancelled = async {
                match *cancel {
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
                    (*cancel, *inbox) = (None, None);
                }
                items = CliInbox::next(*inbox, self.wait_for_tools(shared), false) => {
                    shared.hold();
                    let taken = match *inbox {
                        Some(to) => to.send(cx, session, &items).await,
                        None => false,
                    };
                    if taken {
                        shared.release(items);
                    } else {
                        // They start the next turn.
                        shared.release(Vec::new());
                        *inbox = None;
                    }
                }
            }
        }
        .map_err(Self::protocol)?;
        shared.flush();
        if let Some(usage) = &response.usage {
            shared.emit_usage(usage);
        }
        self.check_mode(shared)?;
        Ok(match response.stop_reason {
            AcpStop::EndTurn => (StopReason::EndTurn, false),
            AcpStop::MaxTokens => (StopReason::MaxTokens, false),
            AcpStop::Refusal => (StopReason::Refusal(String::new()), false),
            AcpStop::MaxTurnRequests => (StopReason::EndTurn, false),
            _ => (StopReason::EndTurn, true),
        })
    }

    /// Whether a message waits for the running tool call. Without background work it does:
    /// `claude-agent-acp` moves a command that runs to the background when a message comes,
    /// and the end of the turn would then stop that command. With it, that is how the agent
    /// answers while the command goes on.
    fn wait_for_tools(&self, shared: &Shared) -> watch::Receiver<bool> {
        if self.background {
            watch::Sender::new(false).subscribe()
        } else {
            shared.in_tool.subscribe()
        }
    }

    /// The agent ended its turn: waits while it has work in the background, or works on its
    /// own, for the next thing to tell it. A cancel ends the wait.
    async fn after_turn(
        &self,
        shared: &Shared,
        cx: &ConnectionTo<Agent>,
        session: &SessionId,
    ) -> AfterTurn {
        let goes_on = shared.work().and_then(|mut work| work.turn_ends(true));
        let open = goes_on.is_some();
        if let Some(event) = goes_on {
            shared.emit(event);
        }
        // A call without a result: Codex lists what it left running after its turn.
        if self.background && !open && shared.mapper().clock.in_tool() {
            let listed = async {
                while shared.work().is_some_and(|work| work.is_idle()) {
                    shared.work_news.notified().await;
                }
            };
            let _ = tokio::time::timeout(LIST_WAIT, listed).await;
        }
        if shared.work().is_none_or(|work| work.is_idle()) {
            return AfterTurn::End;
        }
        let steers = shared.steers.load(Ordering::Relaxed);
        loop {
            let (settles, quiet_at, in_turn, last) = {
                let Some(work) = shared.work() else {
                    return AfterTurn::End;
                };
                let in_turn = work.in_turn();
                (
                    work.can_settle(),
                    work.quiet_at(),
                    in_turn,
                    work.last_news(),
                )
            };
            let idle_limit = self
                .inbox
                .and_then(CliInbox::idle)
                .filter(|_| !in_turn && !settles);
            if shared.mapper().left_mode.is_some() {
                return AfterTurn::End;
            }
            let cancelled = async {
                match self.cancel {
                    Some(cancel) => cancel.cancelled().await,
                    None => std::future::pending().await,
                }
            };
            // A question to the user is not quiet.
            let quiet = async {
                tokio::time::sleep_until(quiet_at).await;
                drop(shared.asking.lock().await);
            };
            let idle = async {
                let Some(limit) = idle_limit else {
                    return std::future::pending().await;
                };
                tokio::time::sleep_until(last + limit).await;
                drop(shared.asking.lock().await);
                limit
            };
            tokio::select! {
                biased;
                () = cancelled => {
                    shared.flush();
                    return AfterTurn::End;
                }
                items = CliInbox::next(self.inbox, self.wait_for_tools(shared), !in_turn) => {
                    // It works on its own: the message joins that turn.
                    if in_turn && steers && let Some(to) = self.inbox {
                        shared.hold();
                        if to.send(cx, session, &items).await {
                            shared.release(items);
                            continue;
                        }
                        shared.release(Vec::new());
                    }
                    shared.flush();
                    let note = shared.work().and_then(|mut work| work.take_note());
                    return AfterTurn::Prompt(note, items);
                }
                () = shared.work_news.notified() => {}
                limit = idle => {
                    if shared.work().is_some_and(|work| work.last_news() > last) {
                        continue;
                    }
                    shared.flush();
                    return AfterTurn::Idle(limit);
                }
                () = quiet, if settles => {
                    let news = shared.work().is_some_and(|work| work.quiet_at() > quiet_at);
                    if news {
                        continue;
                    }
                    shared.flush();
                    let (settled, idle, note) = {
                        let Some(mut work) = shared.work() else {
                            return AfterTurn::End;
                        };
                        (work.settle(), work.is_idle(), work.take_note())
                    };
                    if let Some(event) = settled {
                        shared.emit(event);
                    }
                    if let Some(note) = note {
                        return AfterTurn::Prompt(Some(note), Vec::new());
                    }
                    if idle {
                        return AfterTurn::End;
                    }
                }
            }
        }
    }

    /// Stops what still runs in the background; `idle`: because it had no news for so long.
    async fn stop_work(
        &self,
        shared: &Shared,
        cx: &ConnectionTo<Agent>,
        session: &SessionId,
        idle: Option<Duration>,
    ) {
        let tasks = shared.work().map_or_default(|mut work| work.drain());
        if tasks.is_empty() {
            return;
        }
        BackgroundWork::stop(cx, session, &tasks).await;
        shared.emit(AgentEvent::Background {
            tasks: Vec::new(),
            waits: false,
        });
        let names: Vec<_> = tasks.iter().map(|t| format!("`{}`", t.name)).collect();
        let why = idle.map_or_default(|limit| {
            format!(
                " (no activity for {} min; it does not run any more)",
                limit.as_secs().div_ceil(60)
            )
        });
        shared.emit(AgentEvent::Notice {
            text: format!("stopped in the background: {}{why}", names.join(", ")),
        });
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
                    .client_info(Implementation::new("connor", env!("CARGO_PKG_VERSION")))
                    .client_capabilities(if self.background {
                        BackgroundWork::capabilities()
                    } else {
                        ClientCapabilities::default()
                    }),
            )
            .block_task()
            .await
            .map_err(Self::protocol)?;
        shared
            .steers
            .store(CliInbox::offered(&init), Ordering::Relaxed);
        let closes = init.agent_capabilities.session_capabilities.close.is_some();
        shared.closes.store(closes, Ordering::Relaxed);
        let images = init.agent_capabilities.prompt_capabilities.image;
        shared.images.store(images, Ordering::Relaxed);
        let cwd = self.scope.cwd().to_path_buf();
        let servers = self.mcp_servers(shared, init.agent_capabilities.mcp_capabilities.http);
        let (session, modes, options) = if let Some(id) = self.resume {
            if !init.agent_capabilities.load_session {
                return Err(CliError::Start {
                    reason: "the adapter cannot continue a session (no `loadSession`)".to_string(),
                });
            }
            let session = SessionId::new(id);
            shared.mapper().replaying = true;
            let request = LoadSessionRequest::new(session.clone(), cwd).mcp_servers(servers);
            let mut tries = 0;
            let loaded = loop {
                let loaded = cx.send_request(request.clone()).block_task().await;
                // The Codex process of the turn before can need a moment to end.
                let busy = |err: &agent_client_protocol::Error| {
                    format!("{err:?}").contains("thread_active_writer")
                };
                if tries == BUSY_TRIES || !loaded.as_ref().is_err_and(busy) {
                    break loaded;
                }
                tries += 1;
                tokio::time::sleep(BUSY_WAIT).await;
            };
            shared.mapper().replaying = false;
            let loaded = loaded.map_err(Self::protocol)?;
            let options = loaded.config_options.unwrap_or_default();
            shared.mapper().note_options(&options);
            let modes = ModeState::from_reply(loaded.modes, Some(options.as_slice()));
            (session, modes, options)
        } else {
            let created = cx
                .send_request(NewSessionRequest::new(cwd).mcp_servers(servers))
                .block_task()
                .await
                .map_err(Self::protocol)?;
            let options = created.config_options.unwrap_or_default();
            shared.mapper().note_options(&options);
            let modes = ModeState::from_reply(created.modes, Some(options.as_slice()));
            (created.session_id, modes, options)
        };
        self.pin_mode(cx, &session, modes).await?;
        let mut options = options;
        if let Some(next) = self
            .pick_model(cx, &session, ModeState::model_from_options(&options))
            .await?
        {
            // Another model can have another effort.
            shared.mapper().note_options(&next);
            options = next;
        }
        if let Some(next) = self
            .pick_effort(cx, &session, ModeState::effort_from_options(&options))
            .await?
        {
            shared.mapper().note_options(&next);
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

    /// Selects the thread's effort through the session's effort selector: refused when the
    /// agent has none or does not offer the level. Returns the session's options after a
    /// change.
    async fn pick_effort(
        &self,
        cx: &ConnectionTo<Agent>,
        session: &SessionId,
        selector: Option<ModeState>,
    ) -> Result<Option<Vec<SessionConfigOption>>, CliError> {
        let start = |reason: String| CliError::Start { reason };
        let Some(wanted) = self.launch.effort.as_deref() else {
            return Ok(None);
        };
        let Some(selector) = selector else {
            return Err(start(format!(
                "the agent CLI has no effort setting, so effort `{wanted}` cannot be set; clear it with /effort or run on another provider"
            )));
        };
        if !selector.offered.iter().any(|e| e == wanted) {
            return Err(start(format!(
                "the agent does not offer effort `{wanted}` (it offers {}); run /effort to pick a level",
                selector.offered.join(", ")
            )));
        }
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

    /// `session/update`, also the kinds that ACP does not define. Any other notification, and
    /// an update that nobody knows, says nothing to Connor.
    fn on_notification(
        shared: &Shared,
        notification: UntypedMessage,
        cx: &ConnectionTo<Agent>,
    ) -> Result<(), agent_client_protocol::Error> {
        if notification.method != "session/update" {
            return Ok(());
        }
        let update = &notification.params["update"];
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        if kind.starts_with("async_task_") {
            let noted = shared.work().and_then(|mut work| work.note(update));
            if let Some((event, call)) = noted {
                if let Some(call) = call {
                    shared.mapper().clock.detach(&call, Instant::now());
                    shared.note_tools();
                }
                shared.emit(event);
            }
            // The agent's own turn may have ended with it.
            if kind == "async_task_state_update" {
                shared.flush();
            }
            shared.work_news.notify_one();
            return Ok(());
        }
        match serde_json::from_value::<SessionNotification>(notification.params) {
            Ok(update) => Self::on_update(shared, update, cx),
            Err(err) => {
                tracing::debug!("an update of the agent is not known: {err}");
                Ok(())
            }
        }
    }

    fn on_update(
        shared: &Shared,
        notification: SessionNotification,
        cx: &ConnectionTo<Agent>,
    ) -> Result<(), agent_client_protocol::Error> {
        let (events, left, grown) = {
            let mut mapper = shared.mapper();
            let before = mapper.usage;
            let name = match &notification.update {
                SessionUpdate::ToolCallUpdate(call) => mapper.title(&call.tool_call_id.0),
                _ => String::new(),
            };
            let work = shared.work().filter(|_| !mapper.replaying);
            let news = work.and_then(|mut work| work.hear(&notification.update, &name));
            let mut events = mapper.update(notification.update);
            events.extend(news);
            (events, mapper.left_mode.is_some(), mapper.usage != before)
        };
        if grown {
            shared.report_usage();
        }
        for event in events {
            shared.emit(event);
        }
        shared.note_tools();
        shared.work_news.notify_one();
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
