//! One ACP session = one Connor thread, and one prompt turn on it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use agent_client_protocol::schema::v1::{
    McpServer, PermissionOption, PermissionOptionKind, PromptResponse, RequestPermissionRequest,
    SessionId, SessionNotification, SessionUpdate, StopReason as AcpStop, ToolCallUpdate,
    ToolCallUpdateFields,
};
use agent_client_protocol::{Client, ConnectionTo, Error};
use serde_json::json;
use tokio::sync::mpsc;

use super::client::{CliAsk, CliEvent, CliThreadTurn};
use super::events::{ChunkJoiner, EventMapper};
use super::models::SessionModels;
use super::prompt::{PermissionView, PromptInput, PromptText};
use super::server::Shared;
use crate::agent::{
    AgentError, AgentEvent, AgentRunner, AgentThread, Approval, AttachmentStore, CliStates,
    DecideInput, Decision, DisplayHelpers, DisplayItem, NewImage, NewQueued, NewWorktree,
    QueuedFrom, RunCancel, RunEnd, RunLimits, StoreError, ThreadHeader, ThreadLock, ThreadQueue,
    ThreadSaver, ThreadStore, WorktreeHelpers,
};
use crate::llm::{ContentBlock as LlmBlock, Role, StopReason, SystemHost};
use crate::scope::{RepoTrust, ScopeHelpers, UserState};

/// A session's thread, behind a lock that one prompt holds at a time. The cancel flag
/// sits outside the lock so `session/cancel` reaches a running prompt.
pub(super) struct SessionSlot {
    cancel: RunCancel,
    /// Counts each `session/cancel`: a prompt that came before the last one does not run.
    cancels: AtomicU64,
    /// The repo root and the thread id, so a prompt that comes while another runs can add
    /// its message to the thread's queue without the state lock.
    pub root: PathBuf,
    pub id: String,
    pub state: tokio::sync::Mutex<SessionState>,
}

pub(super) struct SessionState {
    /// Where the agent works: the thread's worktree, or `root`.
    pub thread_root: PathBuf,
    /// The repo root: its thread store holds the thread.
    pub root: PathBuf,
    /// Saves the thread: after each step of a run and at its end.
    pub saver: ThreadSaver,
    /// Keeps other processes from writing this thread while the session lives.
    pub _lock: ThreadLock,
    pub header: ThreadHeader,
    pub thread: AgentThread,
    /// The worktree note was sent.
    pub announced: bool,
}

impl SessionSlot {
    pub(super) fn new(mut state: SessionState) -> Self {
        let cancel = RunCancel::new();
        state.thread.cancel = Some(cancel.clone());
        let (root, id) = (state.root.clone(), state.header.id.clone());
        Self {
            cancel,
            cancels: AtomicU64::new(0),
            root,
            id,
            state: tokio::sync::Mutex::new(state),
        }
    }

    /// Puts `state` (the same thread, loaded again) in place of `live`. The slot stays, so a
    /// prompt that already has it cannot work on the old state.
    pub(super) fn reload(&self, live: &mut SessionState, mut state: SessionState) {
        state.thread.cancel = Some(self.cancel.clone());
        *live = state;
    }

    pub(super) fn cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    /// `session/cancel`: stops the running prompt and ends those that wait for it. The
    /// count goes first, so a prompt that clears the flag too early sees the count.
    pub(super) fn cancel(&self) {
        self.cancels.fetch_add(1, Ordering::SeqCst);
        self.cancel.cancel();
    }

    pub(super) fn cancels(&self) -> u64 {
        self.cancels.load(Ordering::SeqCst)
    }
}

/// Opens threads for `session/new` and `session/load`.
pub(super) struct SessionHelpers;

impl SessionHelpers {
    /// A new thread for `cwd`: root = git top-level (else `cwd`), scope = `cwd` relative
    /// to the root, empty goal, its own worktree unless worktrees are off.
    pub(super) fn create(shared: &Shared, cwd: &Path) -> Result<SessionState, Error> {
        let (root, scope) = Self::locate(cwd)?;
        Self::require_trust(&root)?;
        Self::prepare(&root);
        let (provider, model) = match &shared.instance {
            Some(id) => SessionModels::instance(id)?,
            None if shared.has_client() => (
                shared.settings.provider.as_str().to_string(),
                shared.settings.model.clone(),
            ),
            None => match (SessionModels::first_instance(), shared.client()) {
                (Some(found), _) => found,
                (None, Err(no_key)) => return Err(no_key),
                (None, Ok(_)) => return Err(Error::internal_error()),
            },
        };
        let id = crate::scope::NewId::next();
        let worktree = WorktreeHelpers::create(NewWorktree {
            root: &root,
            thread_id: &id,
            from: None,
        })
        .map_err(Self::internal)?;
        let header = ThreadHeader {
            title: None,
            id: id.clone(),
            goal: String::new(),
            provider,
            model,
            effort: None,
            created_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            origin: crate::agent::ThreadOrigin::Root,
            worktree,
            archived: false,
            orchestrate: false,
            wake_on_child_done: false,
            prompted_by_call: None,
        };
        let thread = AgentThread::new(id, scope, String::new());
        let store = ThreadStore::new(&root);
        store.create(&header, &thread).map_err(Self::internal)?;
        if let Some(instance) = CliStates::instance_of(&header.provider) {
            CliStates::new(&root)
                .create(&header.id, instance)
                .map_err(Self::internal)?;
        }
        let _lock = store.lock(&header.id).map_err(Self::internal)?;
        let thread_root = WorktreeHelpers::thread_root(&root, header.worktree.as_ref())
            .map_err(Self::internal)?;
        Ok(SessionState {
            thread_root,
            root,
            saver: ThreadSaver::new(store, 0).steered(),
            _lock,
            header,
            thread,
            announced: false,
        })
    }

    /// The saved thread `id` of the repo that holds `cwd`. `live`: the state of this
    /// session when it is already open here; its lock on the thread is shared, so the
    /// session keeps it also when the load fails.
    pub(super) fn load(
        shared: &Shared,
        cwd: &Path,
        id: &str,
        live: Option<&SessionState>,
    ) -> Result<SessionState, Error> {
        let (root, _) = Self::locate(cwd)?;
        Self::require_trust(&root)?;
        Self::prepare(&root);
        let store = ThreadStore::new(&root);
        let not_found = |err: StoreError| {
            Error::resource_not_found(None).data(json!(format!("thread `{id}`: {err}")))
        };
        let _lock = match live.filter(|live| live.root == root) {
            Some(live) => live._lock.share().map_err(Self::internal)?,
            None => store.lock(id).map_err(|err| match err {
                StoreError::Locked { .. } => Self::invalid(err.to_string()),
                other => not_found(other),
            })?,
        };
        let (header, thread, saved) = store.load(id).map_err(not_found)?;
        if CliStates::instance_of(&header.provider).is_none() {
            shared.client()?;
        }
        if CliStates::instance_of(&header.provider).is_none()
            && header.provider != shared.settings.provider.as_str()
        {
            return Err(Self::invalid(format!(
                "thread `{id}` uses provider {}, but Connor runs {}",
                header.provider,
                shared.settings.label()
            )));
        }
        let thread_root = WorktreeHelpers::thread_root(&root, header.worktree.as_ref())
            .map_err(Self::internal)?;
        Ok(SessionState {
            thread_root,
            root,
            saver: ThreadSaver::new(store, saved).steered(),
            _lock,
            header,
            thread,
            announced: false,
        })
    }

    /// Editor MCP servers are not used: Connor's MCP servers come from `.connor.jsonc`.
    pub(super) fn ignore_mcp(servers: &[McpServer]) {
        if !servers.is_empty() {
            tracing::info!(
                "ignoring {} MCP server(s) from the editor; configure MCP servers in .connor.jsonc",
                servers.len()
            );
        }
    }

    /// The saved transcript as updates (for `session/load`), as a live run showed it
    /// (see [`DisplayHelpers`]).
    pub(super) fn transcript(state: &SessionState) -> Vec<SessionUpdate> {
        let mut mapper = EventMapper::new(state.thread_root.clone(), false);
        let mut joiner = ChunkJoiner::default();
        let mut updates = Vec::new();
        for item in DisplayHelpers::items(&state.thread) {
            let item_updates = match item {
                DisplayItem::Block { role, block, .. } => {
                    Self::block_update(&mut mapper, role, block)
                        .into_iter()
                        .collect()
                }
                DisplayItem::Command(run) => vec![
                    Some(EventMapper::user_message(format!("! {}", run.command))),
                    mapper.map(AgentEvent::ToolCall {
                        id: run.id.clone(),
                        name: "run_command".to_string(),
                        input: run.input(),
                    }),
                    mapper.map(AgentEvent::ToolResult {
                        id: run.id.clone(),
                        content: run.output.to_string(),
                        is_error: run.is_error,
                    }),
                ]
                .into_iter()
                .flatten()
                .collect(),
                DisplayItem::Attached(text) => vec![EventMapper::thought(text)],
                DisplayItem::Context(text) => {
                    vec![EventMapper::user_message(format!("[context] {text}"))]
                }
                DisplayItem::Event(event) => mapper.map(event.clone()).into_iter().collect(),
            };
            updates.extend(item_updates.into_iter().map(|u| joiner.join(u)));
        }
        updates
    }

    fn block_update(
        mapper: &mut EventMapper,
        role: Role,
        block: &LlmBlock,
    ) -> Option<SessionUpdate> {
        match (role, block) {
            (Role::User, LlmBlock::Text { text }) => Some(EventMapper::user_message(text.clone())),
            (Role::Assistant, LlmBlock::Text { text }) => {
                mapper.map(AgentEvent::Message { text: text.clone() })
            }
            (_, LlmBlock::ToolUse { id, name, input }) => mapper.map(AgentEvent::ToolCall {
                id: id.clone(),
                name: name.clone(),
                input: input.clone(),
            }),
            (
                _,
                LlmBlock::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                },
            ) => mapper.map(AgentEvent::ToolResult {
                id: tool_use_id.clone(),
                content: content.clone(),
                is_error: *is_error,
            }),
            (_, LlmBlock::Image(image)) => Some(EventMapper::user_message(image.label())),
        }
    }

    /// `(canonical repo root, scope)` for an absolute `cwd`.
    fn locate(cwd: &Path) -> Result<(PathBuf, String), Error> {
        if !cwd.is_absolute() {
            return Err(Self::invalid(format!(
                "cwd `{}` is not an absolute path",
                cwd.display()
            )));
        }
        let cwd = cwd
            .canonicalize()
            .map_err(|err| Self::invalid(format!("cwd `{}`: {err}", cwd.display())))?;
        let root = Self::git_toplevel(&cwd)
            .and_then(|top| top.canonicalize().ok())
            .unwrap_or_else(|| cwd.clone());
        let rel = cwd.strip_prefix(&root).unwrap_or(Path::new(""));
        let scope = ScopeHelpers::normalize_rel_folder(&rel.to_string_lossy().replace('\\', "/"));
        Ok((root, scope))
    }

    /// Moves the session data of older versions to the home folder; a failure only warns.
    fn prepare(root: &Path) {
        match UserState::prepare(root) {
            Ok(done) => done
                .warnings()
                .iter()
                .for_each(|warning| tracing::warn!("{warning}")),
            Err(err) => tracing::warn!("cannot prepare the session data of the repo: {err}"),
        }
    }

    /// Refuses a repo that is not trusted: stdin and stdout carry the protocol, so ACP
    /// cannot ask, and no session means no repo code runs.
    fn require_trust(root: &Path) -> Result<(), Error> {
        if RepoTrust::is_trusted(root) {
            return Ok(());
        }
        let reason = format!(
            "{} `connor acp` cannot ask in the editor: to trust this repo, run `connor check` in it in a terminal, or add `--trust` to the `connor acp` command.",
            RepoTrust::refusal(root)
        );
        let mut error = Error::invalid_params().data(json!(reason));
        error.message = reason;
        Err(error)
    }

    fn git_toplevel(cwd: &Path) -> Option<PathBuf> {
        crate::scope::GitHelpers::output(cwd, ["rev-parse", "--show-toplevel"])
            .ok()
            .filter(|out| out.status.success())
            .map(|out| PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()))
    }

    fn invalid(reason: String) -> Error {
        Error::invalid_params().data(json!(reason))
    }

    fn internal(err: impl std::fmt::Display) -> Error {
        Error::internal_error().data(json!(err.to_string()))
    }
}

/// Sends the updates of one prompt turn.
struct UpdateStream {
    cx: ConnectionTo<Client>,
    session_id: SessionId,
    mapper: EventMapper,
    joiner: ChunkJoiner,
}

impl UpdateStream {
    fn event(&mut self, event: AgentEvent) {
        let piece = matches!(
            event,
            AgentEvent::MessageDelta { .. } | AgentEvent::ReasoningDelta { .. }
        );
        if matches!(event, AgentEvent::Phase(_)) {
            self.joiner.end_stream();
        }
        match self.mapper.map(event) {
            Some(update) if piece => {
                let update = self.joiner.piece(update);
                self.notify(update);
            }
            Some(update) => self.send(update),
            None => {}
        }
    }

    /// An event of an agent CLI. It has no phases: a whole message ends its pieces.
    fn cli_event(&mut self, event: AgentEvent) {
        let ends = matches!(event, AgentEvent::Message { .. });
        self.event(event);
        if ends {
            self.mapper.end_message();
            self.joiner.end_stream();
        }
    }

    fn send(&mut self, update: SessionUpdate) {
        let update = self.joiner.join(update);
        self.notify(update);
    }

    fn notify(&mut self, update: SessionUpdate) {
        let notification = SessionNotification::new(self.session_id.clone(), update);
        if let Err(err) = self.cx.send_notification(notification) {
            tracing::warn!("cannot send session/update: {err}");
        }
    }
}

/// One `session/prompt`: runs the thread until the turn ends, asking the editor for each
/// permission on the way.
pub(super) struct PromptRun<'a> {
    pub shared: &'a Shared,
    pub slot: &'a SessionSlot,
    pub cx: ConnectionTo<Client>,
    pub session_id: SessionId,
    /// [`SessionSlot::cancels`] when the prompt came.
    pub cancels: u64,
}

impl PromptRun<'_> {
    pub(super) async fn run(
        self,
        prompt: &[agent_client_protocol::schema::v1::ContentBlock],
    ) -> Result<PromptResponse, Error> {
        let input = PromptText::join(prompt)?;
        let Ok(mut state) = self.slot.state.try_lock() else {
            return self.run_while_busy(input).await;
        };
        self.run_state(&mut state, &input).await
    }

    /// A prompt of the editor that comes while this session runs a turn: its text joins the
    /// thread's queue, which the running turn takes at its next step. The answer waits for
    /// the end of that turn; a message the turn did not take runs now as a prompt of its own,
    /// unless the user cancelled while it waited.
    async fn run_while_busy(&self, input: PromptInput) -> Result<PromptResponse, Error> {
        if !input.images.is_empty() {
            return Err(
                Error::invalid_request().data(json!("a prompt is already running in this session"))
            );
        }
        let store = ThreadStore::new(&self.slot.root);
        let item = {
            let queue = ThreadQueue::open(&store);
            queue
                .push(
                    &self.slot.id,
                    NewQueued::new(input.text.clone(), QueuedFrom::User),
                )
                .map_err(|err| Error::internal_error().data(json!(err.to_string())))?
        };
        // The lock is free when the running turn has ended.
        let mut state = self.slot.state.lock().await;
        let waits = {
            let queue = ThreadQueue::open(&store);
            queue
                .items(&self.slot.id)
                .is_ok_and(|items| items.iter().any(|q| q.id == item.id))
        };
        if !waits {
            let stop = if self.outdated() {
                AcpStop::Cancelled
            } else {
                AcpStop::EndTurn
            };
            return Ok(PromptResponse::new(stop));
        }
        {
            let queue = ThreadQueue::open(&store);
            let _ = queue.remove(&self.slot.id, item.id);
        }
        self.run_state(&mut state, &input).await
    }

    /// A `session/cancel` came after this prompt.
    fn outdated(&self) -> bool {
        self.slot.cancels() != self.cancels
    }

    async fn run_state(
        &self,
        state: &mut SessionState,
        input: &PromptInput,
    ) -> Result<PromptResponse, Error> {
        self.slot.cancel.reset();
        // After the reset: a cancel that comes later sets the flag again.
        if self.outdated() {
            return Ok(PromptResponse::new(AcpStop::Cancelled));
        }
        let mut stream = UpdateStream {
            cx: self.cx.clone(),
            session_id: self.session_id.clone(),
            mapper: EventMapper::new(state.thread_root.clone(), true),
            joiner: ChunkJoiner::default(),
        };
        Self::announce(state, &mut stream);
        if CliStates::instance_of(&state.header.provider).is_some() {
            Self::attach_images(state, &input.images)?;
            return self.run_cli(state, &input.text, &mut stream).await;
        }
        self.shared.client()?;
        self.settle_pending(state, &mut stream).await?;
        let end = if self.slot.cancelled() {
            RunEnd::Cancelled
        } else {
            Self::attach_images(state, &input.images)?;
            let first = self.send(state, &input.text, &mut stream).await?;
            self.settle(state, &mut stream, first).await?
        };
        Ok(PromptResponse::new(self.stop_reason(&end, &mut stream)))
    }

    /// One turn of the vendor's agent CLI of a CLI instance.
    async fn run_cli(
        &self,
        state: &mut SessionState,
        text: &str,
        stream: &mut UpdateStream,
    ) -> Result<PromptResponse, Error> {
        let (events, mut inbox) = mpsc::unbounded_channel();
        let turn = CliThreadTurn {
            workspace_root: &state.root,
            thread_root: &state.thread_root,
            header: &state.header,
            thread: &mut state.thread,
            text,
            cancel: Some(&self.slot.cancel),
            host: &SystemHost,
            mcp: None,
            // The editor's messages reach the turn during a tool call, and the turn stays
            // open while a command the agent moved to the background runs.
            background: true,
        }
        .run(events);
        let show = async {
            while let Some(event) = inbox.recv().await {
                match event {
                    CliEvent::Agent(event) => stream.cli_event(event),
                    CliEvent::Ask { ask, reply } => {
                        let _ = reply.send(self.ask_cli(&ask, stream).await);
                    }
                    CliEvent::State(_) => {}
                }
            }
        };
        let (end, ()) = tokio::join!(turn, show);
        Self::save(state)?;
        let end = end.map_err(|err| {
            let mut error = SessionHelpers::internal(&err);
            error.message = err.to_string();
            error
        })?;
        let stop = if end.cancelled || self.slot.cancelled() {
            AcpStop::Cancelled
        } else {
            match end.stop {
                StopReason::MaxTokens | StopReason::ContextFull => AcpStop::MaxTokens,
                StopReason::Refusal(_) => AcpStop::Refusal,
                StopReason::EndTurn | StopReason::ToolUse => AcpStop::EndTurn,
            }
        };
        Ok(PromptResponse::new(stop))
    }

    /// The agent CLI's permission request, asked of the editor. The CLI never gets "always",
    /// so it is not offered.
    async fn ask_cli(&self, ask: &CliAsk, stream: &mut UpdateStream) -> Decision {
        let approval = ask.approval();
        let options = PermissionView::options(&approval)
            .into_iter()
            .filter(|o| o.kind != PermissionOptionKind::AllowAlways)
            .collect();
        self.request(&ask.tool_call_id, &approval, options, stream)
            .await
    }

    fn runner<'r>(
        &'r self,
        thread_root: &'r Path,
        model: &'r str,
        saver: &'r ThreadSaver,
    ) -> Result<AgentRunner<'r>, Error> {
        Ok(AgentRunner {
            client: self.shared.client()?,
            workspace_root: thread_root,
            config: &self.shared.config,
            model,
            limits: RunLimits {
                max_steps: self.shared.max_steps,
                compact_at_tokens: self.shared.compact_at_tokens,
                ..RunLimits::default()
            },
            saver: Some(saver),
            threads: None,
        })
    }

    /// Says once per session where the thread works.
    fn announce(state: &mut SessionState, stream: &mut UpdateStream) {
        if state.announced {
            return;
        }
        state.announced = true;
        let text = match &state.header.worktree {
            Some(w) => format!(
                "Connor thread {} works in the worktree `{}` on branch `{}` (scope `{}`). Connor never merges: use `git merge {}` or open a pull request.",
                state.header.id, w.path, w.branch, state.thread.scope, w.branch
            ),
            None => format!(
                "Connor thread {} works in the main tree (scope `{}`).",
                state.header.id, state.thread.scope
            ),
        };
        stream.send(EventMapper::thought(text));
    }

    /// Saves the prompt's images and adds them to the message about to be sent.
    fn attach_images(
        state: &mut SessionState,
        images: &[(Option<String>, Vec<u8>)],
    ) -> Result<(), Error> {
        if images.is_empty() || state.thread.pending.is_some() {
            return Ok(());
        }
        let new: Vec<NewImage<'_>> = images
            .iter()
            .map(|(name, bytes)| NewImage {
                name: name.as_deref(),
                bytes,
            })
            .collect();
        AttachmentStore::new(&state.thread_root)
            .attach(&mut state.thread, &new)
            .map(|_| ())
            .map_err(|err| Error::invalid_params().data(json!(err.to_string())))
    }

    async fn send(
        &self,
        state: &mut SessionState,
        text: &str,
        stream: &mut UpdateStream,
    ) -> Result<Result<RunEnd, AgentError>, Error> {
        let SessionState {
            thread_root,
            saver,
            header,
            thread,
            ..
        } = state;
        let runner = self.runner(thread_root, &header.model, saver)?;
        Ok(runner.send(thread, text, &mut |e| stream.event(e)).await)
    }

    /// A thread loaded while paused first needs the old permission answered.
    async fn settle_pending(
        &self,
        state: &mut SessionState,
        stream: &mut UpdateStream,
    ) -> Result<(), Error> {
        let Some(pending) = &state.thread.pending else {
            return Ok(());
        };
        let approval = pending.approval().clone();
        self.settle(state, stream, Ok(RunEnd::Paused(approval)))
            .await
            .map(|_| ())
    }

    /// Saves, then answers permission requests until the run ends.
    async fn settle(
        &self,
        state: &mut SessionState,
        stream: &mut UpdateStream,
        mut end: Result<RunEnd, AgentError>,
    ) -> Result<RunEnd, Error> {
        loop {
            Self::save(state)?;
            let approval = match end.map_err(SessionHelpers::internal)? {
                RunEnd::Paused(approval) => approval,
                other => return Ok(other),
            };
            let decision = self.ask(state, &approval, stream).await;
            let SessionState {
                thread_root,
                saver,
                header,
                thread,
                ..
            } = &mut *state;
            let runner = self.runner(thread_root, &header.model, saver)?;
            let input = DecideInput {
                header,
                thread,
                decision,
            };
            end = runner.decide(input, &mut |e| stream.event(e)).await;
        }
    }

    /// `session/request_permission` for the paused call. Denies when the turn was
    /// cancelled, whatever the editor answered.
    async fn ask(
        &self,
        state: &SessionState,
        approval: &Approval,
        stream: &mut UpdateStream,
    ) -> Decision {
        let call_id = state
            .thread
            .pending
            .as_ref()
            .map_or_default(|p| p.head().id.clone());
        let options = PermissionView::options(approval);
        self.request(&call_id, approval, options, stream).await
    }

    async fn request(
        &self,
        call_id: &str,
        approval: &Approval,
        options: Vec<PermissionOption>,
        stream: &mut UpdateStream,
    ) -> Decision {
        let request = RequestPermissionRequest::new(
            self.session_id.clone(),
            ToolCallUpdate::new(
                call_id.to_string(),
                ToolCallUpdateFields::new().title(PermissionView::title(approval)),
            ),
            options,
        );
        let response = self.cx.send_request(request).block_task().await;
        let decision = if self.slot.cancelled() {
            Decision::Deny
        } else {
            PermissionView::decision(response)
        };
        if decision != Decision::Deny {
            stream.send(EventMapper::started(call_id));
        }
        decision
    }

    fn save(state: &mut SessionState) -> Result<(), Error> {
        state
            .saver
            .save(&mut state.thread)
            .map_err(SessionHelpers::internal)
    }

    fn stop_reason(&self, end: &RunEnd, stream: &mut UpdateStream) -> AcpStop {
        if self.slot.cancelled() {
            return AcpStop::Cancelled;
        }
        match end {
            RunEnd::Done(StopReason::MaxTokens | StopReason::ContextFull) => AcpStop::MaxTokens,
            RunEnd::Done(StopReason::Refusal(_)) => AcpStop::Refusal,
            RunEnd::StepLimit => AcpStop::MaxTurnRequests,
            RunEnd::Cancelled => AcpStop::Cancelled,
            RunEnd::Blocked(reason) => {
                stream.send(EventMapper::message(format!(
                    "The message was not sent: {reason}"
                )));
                AcpStop::EndTurn
            }
            RunEnd::Done(_) | RunEnd::Paused(_) => AcpStop::EndTurn,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::Message;

    #[test]
    fn load_replays_commands_mentions_and_notices_as_a_live_run_showed_them() {
        let root = crate::scope::TestRepo::new("acp-load");
        let mut thread = AgentThread::new("t".into(), ".".into(), String::new());
        thread.add_command_note(&["ls".into(), "a".into()], "exit 0\nf.txt\n");
        thread.add_context("[file a/f.txt]\nhello");
        thread.messages[0].content.push(LlmBlock::Text {
            text: "look at @a/f.txt".into(),
        });
        thread.messages.push(Message {
            role: Role::Assistant,
            content: vec![LlmBlock::Text {
                text: "read it".into(),
            }],
            raw: None,
        });
        thread.note(&AgentEvent::StepLimit { steps: 3 });
        let header = ThreadHeader {
            id: "t".into(),
            goal: String::new(),
            title: None,
            provider: "anthropic".into(),
            model: "m".into(),
            effort: None,
            created_ms: 0,
            origin: crate::agent::ThreadOrigin::Root,
            worktree: None,
            archived: false,
            orchestrate: false,
            wake_on_child_done: false,
            prompted_by_call: None,
        };
        let store = ThreadStore::new(&root);
        store.create(&header, &thread).unwrap();
        let state = SessionState {
            thread_root: root.to_path_buf(),
            root: root.to_path_buf(),
            _lock: store.lock("t").unwrap(),
            saver: ThreadSaver::new(store, 0),
            header,
            thread,
            announced: false,
        };
        let updates: Vec<String> = SessionHelpers::transcript(&state)
            .iter()
            .map(|u| format!("{u:?}"))
            .collect();
        let kinds: Vec<&str> = updates
            .iter()
            .map(|u| u.split('(').next().unwrap_or_default())
            .collect();
        assert_eq!(
            kinds,
            [
                "UserMessageChunk",
                "ToolCall",
                "ToolCallUpdate",
                "AgentThoughtChunk",
                "UserMessageChunk",
                "AgentMessageChunk",
                "AgentThoughtChunk"
            ]
        );
        assert!(updates[0].contains("! ls a"), "{}", updates[0]);
        assert!(updates[3].contains("attached: 1 file (a/f.txt)"));
        assert!(updates[6].contains("Stopped after 3 model calls"));
        assert!(!updates.iter().any(|u| u.contains("[command]")));
    }
}
