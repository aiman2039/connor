//! `delegate` on a CLI-backed thread (#670). A CLI agent calls only its own tools and the
//! MCP servers of its session, so each CLI turn on this server gets one MCP server that
//! offers only `delegate { component, task }`.
//!
//! - It listens on 127.0.0.1 on a free port, for this turn only, and every request needs
//!   the turn's secret (`Authorization: Bearer <secret>`, 256 random bits); a browser
//!   `Origin` is refused. The adapter gets the URL and the header in `session/new|load`.
//! - A call follows the rules of `delegate` on API threads ([`DelegateRules`]): a
//!   component inside the caller's scope, depth 2, at most 3 calls per turn, and a call
//!   whose component overlaps a running one waits for it.
//! - The child is a saved thread (`parent`, `delegated_by_call` = `mcp-…`) on the
//!   caller's provider and worktree, run in this process like any run. Its permission
//!   requests take the normal paths (attention state, Fleet), and the call blocks until
//!   the child's run ends. Its result is the child's last message and a summary line.
//! - Fails closed: a timeout, a stopped turn or a cancelled call returns "delegation
//!   interrupted; open thread <id>", never an allow. A restart loses the call with the
//!   adapter process: the waiting children are kept in `<id>.delegating.json`, and the
//!   caller's next turn starts with the interrupted result.
//! - A lead on a CLI instance (#783) also gets the lead tools here (see [`lead`]).

pub mod lead;

use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::extract::Request;
use axum::http::{StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ListToolsResult,
    PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, RoleServer, ServerHandler};
use serde_json::{Value, json};
use tokio::sync::{Notify, oneshot};

use crate::acp::client::CliMcp;
use crate::agent::run_phase::RunOutcome;
use crate::agent::{
    CliStates, DelegateInput, DelegateRules, PlanProposal, ProposalHelpers, RunCancel, ThreadHost,
    ThreadRunStatus, ThreadSpawn, ThreadStore, TodoHelpers, TodoItem,
};

/// The longest a `delegate` call waits for its child.
pub const DELEGATE_WAIT: Duration = Duration::from_hours(2);
/// How often a wait looks at the child when no change is signalled.
const POLL: Duration = Duration::from_secs(5);
/// The MCP server's name in the agent's session.
const SERVER_NAME: &str = "connor";

/// What one CLI turn's `delegate` calls share.
pub struct TurnDelegates {
    pub host: Arc<dyn ThreadHost>,
    /// The main tree (thread logs live here).
    pub main_root: PathBuf,
    /// The caller's worktree, or the main tree.
    pub thread_root: PathBuf,
    pub parent_id: String,
    pub parent_scope: String,
    /// The caller's run: stopping it interrupts the waits.
    pub cancel: RunCancel,
    pub wait_limit: Duration,
    pub calls: Mutex<TurnCalls>,
    /// Signalled when a call ends (an overlapping call may go on).
    pub ended: Notify,
    /// The caller is a lead (a root thread with `orchestrate`, #783): it gets the lead
    /// tools too.
    pub lead: bool,
    /// The thread is in plan mode: lead tools obey plan restrictions.
    pub plan: bool,
    /// The turn's last `propose_plan` call (#844); the run saves it on the thread when the
    /// turn ends.
    pub proposal: Arc<Mutex<Option<ProposedPlan>>>,
    /// The turn's last `todo` call: the new list. The run saves it on the thread when the
    /// turn ends, so the checklist of a CLI thread moves like an API thread's.
    pub todos: Arc<Mutex<Option<Vec<TodoItem>>>>,
}

/// One `propose_plan` call of a CLI turn: the new plan, or `None` when it cleared the plan.
pub struct ProposedPlan(pub Option<PlanProposal>);

/// The `delegate` calls of the turn so far.
#[derive(Default)]
pub struct TurnCalls {
    /// Calls that passed the target and depth checks.
    pub started: usize,
    /// `spawn_thread` and `prompt_thread` calls of a lead (#783).
    pub lead_starts: usize,
    /// Components of the children that run now, with their thread ids.
    pub running: Vec<(String, String)>,
}

/// How a call ended: the text for the agent, and whether it is an error result.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct DelegateReply {
    pub text: String,
    pub is_error: bool,
}

impl DelegateReply {
    fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
        }
    }

    fn interrupted(child: &str) -> Self {
        Self::error(format!("delegation interrupted; open thread {child}"))
    }

    fn into_result(self) -> CallToolResult {
        let content = vec![ContentBlock::text(self.text)];
        if self.is_error {
            CallToolResult::error(content)
        } else {
            CallToolResult::success(content)
        }
    }
}

impl TurnDelegates {
    fn calls(&self) -> MutexGuard<'_, TurnCalls> {
        self.calls.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn states(&self) -> CliStates {
        CliStates::new(&self.main_root)
    }

    /// One `delegate` call: checks, starts the child, waits for its run to end.
    /// `stopped` ends the wait early (the agent cancelled the call).
    pub(super) async fn delegate(
        &self,
        component: &str,
        task: &str,
        stopped: impl Future<Output = ()>,
    ) -> DelegateReply {
        if self.plan {
            return DelegateReply::error(
                "plan mode is on: `delegate` does not run. Read and investigate, then call `propose_plan`",
            );
        }
        let call_id = format!("mcp-{}", crate::scope::NewId::next());
        let store = ThreadStore::for_thread_root(&self.thread_root);
        let input = DelegateInput {
            thread_root: &self.thread_root,
            parent_id: &self.parent_id,
            parent_scope: &self.parent_scope,
            call_id: &call_id,
            component,
            task,
        };
        let (header, thread) = match DelegateRules::child(&store, &input) {
            Ok(child) => child,
            Err(reason) => return DelegateReply::error(reason),
        };
        {
            let mut calls = self.calls();
            if calls.started >= DelegateRules::MAX_PER_TURN {
                return DelegateReply::error(format!(
                    "delegation limit reached: at most {} `delegate` calls per turn; do the rest directly or in the next turn",
                    DelegateRules::MAX_PER_TURN
                ));
            }
            calls.started += 1;
        }
        let target = thread.scope.clone();
        let child_id = header.id.clone();
        tokio::pin!(stopped);
        // Overlapping components run one after the other, as on API threads.
        loop {
            let ended = self.ended.notified();
            {
                let mut calls = self.calls();
                if !calls
                    .running
                    .iter()
                    .any(|(other, _)| DelegateRules::overlap(other, &target))
                {
                    calls.running.push((target.clone(), child_id.clone()));
                    break;
                }
            }
            tokio::select! {
                () = ended => {}
                () = self.cancel.cancelled() => {
                    return DelegateReply::error("delegation interrupted before it started: the turn was stopped");
                }
                () = &mut stopped => {
                    return DelegateReply::error("delegation interrupted before it started: the call was cancelled");
                }
            }
        }
        let reply = self.run_child(header, thread, task, &mut stopped).await;
        self.calls().running.retain(|(_, id)| *id != child_id);
        self.ended.notify_waiters();
        reply
    }

    async fn run_child(
        &self,
        header: crate::agent::ThreadHeader,
        thread: crate::agent::AgentThread,
        task: &str,
        stopped: &mut std::pin::Pin<&mut impl Future<Output = ()>>,
    ) -> DelegateReply {
        let child_id = header.id.clone();
        let spawn = ThreadSpawn {
            header,
            model: None,
            thread,
            prompt: task.to_string(),
            from_branch: None,
        };
        if let Err(err) = self.host.spawn(spawn).await {
            return DelegateReply::error(format!("cannot start the delegated thread: {err}"));
        }
        self.mark_waiting(&child_id, true);
        let end = tokio::select! {
            status = self.child_end(&child_id) => Some(status),
            () = tokio::time::sleep(self.wait_limit) => None,
            () = self.cancel.cancelled() => None,
            () = stopped.as_mut() => None,
        };
        self.mark_waiting(&child_id, false);
        let Some(status) = end else {
            return DelegateReply::interrupted(&child_id);
        };
        let Ok((_, thread, _)) = ThreadStore::new(&self.main_root).load(&child_id) else {
            return DelegateReply::interrupted(&child_id);
        };
        // How the run ended, not the list state: that one also says whether the user has
        // seen the child.
        let outcome = thread.run.outcome();
        let text = match (outcome, status) {
            (Some(outcome), Some(_)) => outcome.label(),
            (None, Some(_)) => "ended without a result",
            (_, None) => "ended; the thread is not listed",
        };
        DelegateReply {
            text: DelegateRules::result(&thread, text),
            is_error: outcome != Some(RunOutcome::Done) || status.is_none(),
        }
    }

    /// Waits until the child's run ended; its list status then (`None` = not listed).
    async fn child_end(&self, child: &str) -> Option<ThreadRunStatus> {
        let mut changes = self.host.changes();
        loop {
            let status = self
                .host
                .rows()
                .ok()
                .and_then(|rows| rows.into_iter().find(|r| r.header.id == child))
                .map(|row| row.status);
            match status {
                Some(ThreadRunStatus::Working | ThreadRunStatus::Blocked) => {}
                other => return other,
            }
            tokio::select! {
                _ = changes.changed() => {}
                () = tokio::time::sleep(POLL) => {}
            }
        }
    }

    /// Keeps the children this turn waits for on disk, so the next turn after a restart
    /// can say the wait was interrupted.
    fn mark_waiting(&self, child: &str, waiting: bool) {
        let states = self.states();
        let _calls = self.calls();
        let mut children = states.waiting_children(&self.parent_id);
        children.retain(|c| c != child);
        if waiting {
            children.push(child.to_string());
        }
        if let Err(err) = states.set_waiting_children(&self.parent_id, &children) {
            tracing::warn!("cannot save the delegations of {}: {err}", self.parent_id);
        }
    }

    /// The note for the first prompt after a restart cut `delegate` calls of `parent`
    /// short; the list is cleared. `None` when no call was cut.
    pub fn interrupted_note(main_root: &std::path::Path, parent: &str) -> Option<String> {
        let notes: Vec<String> = [
            Self::delegate_note(main_root, parent),
            lead::wait_note(main_root, parent),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!notes.is_empty()).then(|| notes.join("\n\n"))
    }

    fn delegate_note(main_root: &std::path::Path, parent: &str) -> Option<String> {
        let states = CliStates::new(main_root);
        let children = states.waiting_children(parent);
        if children.is_empty() {
            return None;
        }
        if let Err(err) = states.set_waiting_children(parent, &[]) {
            tracing::warn!("cannot clear the delegations of {parent}: {err}");
        }
        let lines: Vec<String> = children
            .iter()
            .map(|c| format!("- delegation interrupted; open thread {c}"))
            .collect();
        Some(format!(
            "[delegate] A restart stopped the wait of your earlier `delegate` call(s); no result came back:\n{}",
            lines.join("\n")
        ))
    }
}

/// The `delegate` MCP tool of one turn.
#[derive(Clone)]
struct DelegateTool {
    turn: Arc<TurnDelegates>,
}

impl DelegateTool {
    fn tool() -> Tool {
        let schema = json!({
            "type": "object",
            "properties": {
                "component": {
                    "type": "string",
                    "description": "A component folder inside your scope (repo-relative), not your scope itself"
                },
                "task": { "type": "string", "description": "What the sub-agent should do there" }
            },
            "required": ["component", "task"]
        });
        let schema = match schema {
            Value::Object(map) => map,
            _ => serde_json::Map::new(),
        };
        Tool::new(
            "delegate",
            "Hand a task inside one child component of your scope to a sub-agent scoped to it. It works in the same checkout and its permission requests go to the user; the call returns its final message and a summary when it ends. At most 3 calls per turn; delegated threads nest at most 2 deep.",
            schema,
        )
    }
}

impl DelegateTool {
    /// The `propose_plan` tool (#844), with the schema API threads get.
    fn plan_tool() -> Tool {
        let spec = ProposalHelpers::spec();
        let schema = match spec.input_schema {
            Value::Object(map) => map,
            _ => serde_json::Map::new(),
        };
        Tool::new(spec.name, spec.description, schema)
    }

    /// The `todo` tool, with the schema API threads get.
    fn todo_tool() -> Tool {
        let spec = TodoHelpers::spec();
        let schema = match spec.input_schema {
            Value::Object(map) => map,
            _ => serde_json::Map::new(),
        };
        Tool::new(spec.name, spec.description, schema)
    }

    /// Keeps the list for the run to save on the thread; a bad list is an error result.
    fn todo(&self, input: &Value) -> CallToolResult {
        match TodoHelpers::parse(input) {
            Ok(items) => {
                let text = TodoHelpers::result(&items);
                *self
                    .turn
                    .todos
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = Some(items);
                CallToolResult::success(vec![ContentBlock::text(text)])
            }
            Err(reason) => CallToolResult::error(vec![ContentBlock::text(reason)]),
        }
    }

    /// Keeps the plan for the run to save on the thread; a bad plan is an error result.
    fn propose_plan(&self, input: &Value) -> CallToolResult {
        match ProposalHelpers::parse(input) {
            Ok(proposal) => {
                let text = ProposalHelpers::result(proposal.as_ref());
                *self
                    .turn
                    .proposal
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = Some(ProposedPlan(proposal));
                CallToolResult::success(vec![ContentBlock::text(text)])
            }
            Err(reason) => CallToolResult::error(vec![ContentBlock::text(reason)]),
        }
    }
}

impl ServerHandler for DelegateTool {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let mut tools = vec![Self::tool(), Self::plan_tool(), Self::todo_tool()];
        if self.turn.lead {
            tools.extend(lead::tools());
        }
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        if self.turn.lead && crate::agent::LeadCall::is_tool(&request.name) {
            let input = Value::Object(request.arguments.unwrap_or_default());
            let stopped = context.ct.cancelled_owned();
            let reply = self.turn.lead_tool(&request.name, &input, stopped).await;
            return Ok(reply.into_result().into());
        }
        if request.name == "todo" {
            let input = Value::Object(request.arguments.unwrap_or_default());
            return Ok(self.todo(&input).into());
        }
        if request.name == "propose_plan" {
            let input = Value::Object(request.arguments.unwrap_or_default());
            return Ok(self.propose_plan(&input).into());
        }
        if request.name != "delegate" {
            return Ok(CallToolResult::error(vec![ContentBlock::text(format!(
                "unknown tool `{}`",
                request.name
            ))])
            .into());
        }
        let args = request.arguments.unwrap_or_default();
        let arg = |key: &str| {
            args.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        };
        let reply = match (arg("component"), arg("task")) {
            (Some(component), Some(task)) => {
                let stopped = context.ct.cancelled_owned();
                self.turn.delegate(&component, &task, stopped).await
            }
            _ => DelegateReply::error("missing string argument `component` or `task`"),
        };
        Ok(reply.into_result().into())
    }
}

/// The running MCP server of one turn; dropping it stops the server.
pub struct DelegateServer {
    pub mcp: CliMcp,
    stop: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for DelegateServer {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        self.task.abort();
    }
}

impl DelegateServer {
    /// Starts the server on 127.0.0.1 with a fresh secret.
    pub async fn start(turn: TurnDelegates) -> std::io::Result<Self> {
        let secret = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let turn = Arc::new(turn);
        // One request, one answer: no session state to keep between calls.
        let config = StreamableHttpServerConfig::default()
            .with_legacy_session_mode(false)
            .enforce_origin_validation();
        let shutdown = config.cancellation_token.clone();
        let service: StreamableHttpService<DelegateTool, LocalSessionManager> =
            StreamableHttpService::new(
                move || {
                    Ok(DelegateTool {
                        turn: Arc::clone(&turn),
                    })
                },
                Arc::default(),
                config,
            );
        let expected = format!("Bearer {secret}");
        let router =
            axum::Router::new()
                .nest_service("/mcp", service)
                .layer(axum::middleware::from_fn(move |request, next| {
                    Self::guard(expected.clone(), request, next)
                }));
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        let (stop, stopped) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let serve = axum::serve(listener, router).with_graceful_shutdown(async move {
                let _ = stopped.await;
                shutdown.cancel();
            });
            if let Err(err) = serve.await {
                tracing::warn!("the delegate MCP server stopped: {err}");
            }
        });
        Ok(Self {
            mcp: CliMcp {
                name: SERVER_NAME.to_string(),
                url: format!("http://127.0.0.1:{port}/mcp"),
                headers: vec![("Authorization".to_string(), format!("Bearer {secret}"))],
            },
            stop: Some(stop),
            task,
        })
    }

    /// Refuses a request without the turn's secret.
    async fn guard(expected: String, request: Request, next: Next) -> Response {
        let given = request
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        if !Self::same(given.as_bytes(), expected.as_bytes()) {
            return (StatusCode::UNAUTHORIZED, "the turn's secret is missing").into_response();
        }
        next.run(request).await
    }

    /// Compares in time that does not depend on where the texts differ.
    fn same(a: &[u8], b: &[u8]) -> bool {
        a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
    }
}

/// Tests with a fake thread host: the children's runs are states the test sets.
#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::watch;

    use super::*;
    use crate::agent::{
        AgentThread, HostFuture, RunEvent, SpawnedThread, ThreadHeader, ThreadOrigin, ThreadSummary,
    };
    use crate::llm::{ContentBlock as LlmBlock, Message, Role};

    /// A run that ended done and that the user has not seen.
    pub(super) const DONE: (RunEvent, ThreadRunStatus) = (RunEvent::EndTurn, ThreadRunStatus::Done);

    /// Children's runs: `working` until the test ends them, or done at once with `auto`.
    pub(super) struct FakeHost {
        root: PathBuf,
        auto: bool,
        pub(super) states: Mutex<HashMap<String, ThreadRunStatus>>,
        spawned: Mutex<Vec<String>>,
        pub(super) signal: watch::Sender<u64>,
    }

    impl FakeHost {
        pub(super) fn new(root: &Path, auto: bool) -> Arc<Self> {
            Arc::new(Self {
                root: root.to_path_buf(),
                auto,
                states: Mutex::default(),
                spawned: Mutex::default(),
                signal: watch::Sender::new(0),
            })
        }

        pub(super) fn spawned(&self) -> Vec<String> {
            self.spawned.lock().unwrap().clone()
        }

        /// Ends the child's run by `event` with `reply` as its last message; thread lists
        /// then show `status`.
        pub(super) fn finish(
            &self,
            id: &str,
            (event, status): (RunEvent, ThreadRunStatus),
            reply: &str,
        ) {
            let store = ThreadStore::new(&self.root);
            let (_, mut thread, saved) = store.load(id).unwrap();
            thread.run.start(false);
            thread.run.apply(RunEvent::Send).unwrap();
            thread.run.apply(event).unwrap();
            thread.messages.push(Message {
                role: Role::Assistant,
                content: vec![LlmBlock::Text {
                    text: reply.to_string(),
                }],
                raw: None,
            });
            store.save(&mut thread, saved).unwrap();
            self.states.lock().unwrap().insert(id.to_string(), status);
            self.signal.send_modify(|v| *v += 1);
        }
    }

    impl ThreadHost for FakeHost {
        fn spawn(&self, spawn: ThreadSpawn) -> HostFuture<'_, Result<SpawnedThread, String>> {
            Box::pin(async move {
                ThreadStore::new(&self.root)
                    .create(&spawn.header, &spawn.thread)
                    .map_err(|err| err.to_string())?;
                let id = spawn.header.id.clone();
                self.states
                    .lock()
                    .unwrap()
                    .insert(id.clone(), ThreadRunStatus::Working);
                self.spawned.lock().unwrap().push(id.clone());
                if self.auto {
                    self.finish(&id, DONE, "child done");
                }
                Ok(SpawnedThread {
                    id,
                    branch: None,
                    model: "cli:fake/m".to_string(),
                })
            })
        }

        fn prompt(&self, _: &str, _: &str, _: String) -> HostFuture<'_, Result<(), String>> {
            Box::pin(async { Err("not used".to_string()) })
        }

        /// A working child's run ends at once (`idle`, #779).
        fn cancel(&self, id: &str) -> bool {
            let working = self.states.lock().unwrap().get(id) == Some(&ThreadRunStatus::Working);
            if working {
                self.states
                    .lock()
                    .unwrap()
                    .insert(id.to_string(), ThreadRunStatus::Idle);
                self.signal.send_modify(|v| *v += 1);
            }
            working
        }

        fn queue(
            &self,
            _: &str,
            _: &str,
            _: String,
        ) -> HostFuture<'_, Result<crate::agent::QueueOutcome, String>> {
            Box::pin(async { Ok(crate::agent::QueueOutcome::Queued { position: 1 }) })
        }

        fn rows(&self) -> Result<Vec<ThreadSummary>, String> {
            let mut rows = ThreadStore::new(&self.root)
                .summaries()
                .map_err(|err| err.to_string())?;
            let states = self.states.lock().unwrap();
            for row in &mut rows {
                if let Some(status) = states.get(&row.header.id) {
                    row.status = *status;
                }
            }
            Ok(rows)
        }

        fn changes(&self) -> watch::Receiver<u64> {
            self.signal.subscribe()
        }

        fn runs_cli(&self) -> bool {
            true
        }
    }

    /// Components `a`, `a/b`, `a/b/x`, `a/c`; a saved CLI thread `p` on `a` (delegated
    /// `depth` levels deep).
    pub(super) fn repo(depth: usize) -> crate::scope::TestRepo {
        let repo = crate::scope::TestRepo::new("cli-delegate").canonical();
        for dir in ["a", "a/b", "a/b/x", "a/c"] {
            std::fs::create_dir_all(repo.join(dir)).unwrap();
            std::fs::write(repo.join(dir).join(".connor.jsonc"), "{}").unwrap();
        }
        let store = ThreadStore::new(&repo);
        let mut parent: Option<String> = None;
        for level in 0..=depth {
            let id = if level == depth {
                "p".to_string()
            } else {
                format!("up{level}")
            };
            let origin = match &parent {
                Some(parent) => ThreadOrigin::Delegated {
                    parent: parent.clone(),
                    call: "c".to_string(),
                },
                None => ThreadOrigin::default(),
            };
            let header = ThreadHeader {
                id: id.clone(),
                goal: String::new(),
                title: None,
                provider: "cli:fake".to_string(),
                model: "m".to_string(),
                effort: None,
                created_ms: 1,
                origin,
                worktree: None,
                archived: false,
                orchestrate: false,
                wake_on_child_done: false,
                prompted_by_call: None,
            };
            store
                .create(
                    &header,
                    &AgentThread::new(id.clone(), "a".into(), String::new()),
                )
                .unwrap();
            parent = Some(id);
        }
        repo
    }

    pub(super) fn turn(root: &Path, host: Arc<FakeHost>, wait: Duration) -> Arc<TurnDelegates> {
        Arc::new(TurnDelegates {
            host,
            main_root: root.to_path_buf(),
            thread_root: root.to_path_buf(),
            parent_id: "p".to_string(),
            parent_scope: "a".to_string(),
            cancel: RunCancel::new(),
            wait_limit: wait,
            calls: Mutex::default(),
            ended: Notify::new(),
            lead: false,
            plan: false,
            proposal: Arc::default(),
            todos: Arc::default(),
        })
    }

    async fn call(turn: &TurnDelegates, component: &str) -> DelegateReply {
        turn.delegate(component, "do it", std::future::pending())
            .await
    }

    #[tokio::test]
    async fn a_call_returns_the_childs_result_and_keeps_the_limits() {
        let repo = repo(0);
        let host = FakeHost::new(&repo, true);
        let turn = turn(&repo, Arc::clone(&host), DELEGATE_WAIT);
        let first = call(&turn, "a/b").await;
        assert!(!first.is_error, "{first:?}");
        assert!(first.text.starts_with("child done"), "{first:?}");
        let child = &host.spawned()[0];
        assert!(
            first
                .text
                .contains(&format!("[delegated] thread `{child}` on `a/b`: done")),
            "{first:?}"
        );
        // The child is a saved thread under the caller, its call an `mcp-` id.
        let header = ThreadStore::new(&repo).header(child).unwrap();
        match header.origin {
            ThreadOrigin::Delegated { parent, call } => {
                assert_eq!(parent, "p");
                assert!(call.starts_with("mcp-"), "{call}");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(header.provider, "cli:fake");
        // Outside the scope, the scope itself: refused before any child starts.
        assert!(call(&turn, "b").await.is_error);
        assert!(call(&turn, "a").await.text.contains("your own scope"));
        assert!(!call(&turn, "a/c").await.is_error);
        assert!(!call(&turn, "a/b/x").await.is_error);
        let fourth = call(&turn, "a/c").await;
        assert!(
            fourth.text.contains("delegation limit reached"),
            "{fourth:?}"
        );
        assert_eq!(host.spawned().len(), 3);
    }

    #[tokio::test]
    async fn the_depth_limit_holds() {
        let repo = repo(2);
        let host = FakeHost::new(&repo, true);
        let reply = call(&turn(&repo, Arc::clone(&host), DELEGATE_WAIT), "a/b").await;
        assert!(reply.text.contains("delegation depth limit"), "{reply:?}");
        assert!(host.spawned().is_empty());
    }

    #[tokio::test]
    async fn overlapping_calls_run_one_after_the_other_and_the_call_blocks_until_the_child_ends() {
        let repo = repo(0);
        let host = FakeHost::new(&repo, false);
        let turn = turn(&repo, Arc::clone(&host), DELEGATE_WAIT);
        let outer = tokio::spawn({
            let turn = Arc::clone(&turn);
            async move { call(&turn, "a/b").await }
        });
        let started = async |count: usize| {
            let wait = async {
                while host.spawned().len() < count {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            let waited = tokio::time::timeout(Duration::from_secs(20), wait).await;
            assert!(waited.is_ok(), "{count} children did not start");
        };
        started(1).await;
        let inner = tokio::spawn({
            let turn = Arc::clone(&turn);
            async move { call(&turn, "a/b/x").await }
        });
        let apart = tokio::spawn({
            let turn = Arc::clone(&turn);
            async move { call(&turn, "a/c").await }
        });
        started(2).await;
        // Time for `a/b/x` to start, if it wrongly does not wait.
        tokio::time::sleep(Duration::from_millis(200)).await;
        // `a/c` does not overlap `a/b` and started; `a/b/x` waits for `a/b`.
        assert_eq!(host.spawned().len(), 2);
        assert!(
            !outer.is_finished(),
            "the call waits while the child runs or asks"
        );
        // A child that waits for the user's approval keeps the call waiting.
        let first = host.spawned()[0].clone();
        host.states
            .lock()
            .unwrap()
            .insert(first.clone(), ThreadRunStatus::Blocked);
        host.signal.send_modify(|v| *v += 1);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!outer.is_finished());
        host.finish(&first, DONE, "outer done");
        assert!(outer.await.unwrap().text.starts_with("outer done"));
        started(3).await;
        let spawned = host.spawned();
        assert_eq!(spawned.len(), 3, "a/b/x started after a/b ended");
        host.finish(
            &spawned[1],
            (RunEvent::ModelError, ThreadRunStatus::Error),
            "c failed",
        );
        let failed = apart.await.unwrap();
        assert!(
            failed.is_error && failed.text.contains("the model call failed"),
            "{failed:?}"
        );
        host.finish(&spawned[2], DONE, "x done");
        assert!(!inner.await.unwrap().is_error);
    }

    /// The list state also says whether the user saw the child; the result does not.
    #[tokio::test]
    async fn the_result_says_how_the_run_ended_whatever_the_list_shows() {
        let repo = repo(0);
        let host = FakeHost::new(&repo, false);
        let turn = turn(&repo, Arc::clone(&host), DELEGATE_WAIT);
        for (at, (event, status), is_error, says) in [
            (0, (RunEvent::EndTurn, ThreadRunStatus::Idle), false, "done"),
            (
                1,
                (RunEvent::Cancel, ThreadRunStatus::Done),
                true,
                "stopped",
            ),
            (
                2,
                (RunEvent::StepLimit, ThreadRunStatus::Done),
                true,
                "step limit",
            ),
        ] {
            let finish = async {
                while host.spawned().len() <= at {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                host.finish(&host.spawned()[at], (event, status), "so far");
            };
            let (reply, ()) = tokio::join!(call(&turn, "a/b"), finish);
            assert_eq!(reply.is_error, is_error, "{event:?}: {reply:?}");
            assert!(reply.text.contains(says), "{event:?}: {reply:?}");
        }
    }

    #[tokio::test]
    async fn a_timeout_a_stopped_turn_or_a_cancelled_call_is_interrupted_never_an_allow() {
        let repo = repo(0);
        let host = FakeHost::new(&repo, false);
        let short = turn(&repo, Arc::clone(&host), Duration::from_millis(100));
        let reply = call(&short, "a/b").await;
        let child = host.spawned()[0].clone();
        assert_eq!(
            reply,
            DelegateReply::error(format!("delegation interrupted; open thread {child}"))
        );
        let long = turn(&repo, Arc::clone(&host), DELEGATE_WAIT);
        let stopped = tokio::spawn({
            let long = Arc::clone(&long);
            async move { call(&long, "a/c").await }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            CliStates::new(&repo).waiting_children("p"),
            vec![host.spawned()[1].clone()],
            "the wait is on disk while it lasts"
        );
        long.cancel.cancel();
        assert!(
            stopped
                .await
                .unwrap()
                .text
                .contains("delegation interrupted")
        );
        assert!(CliStates::new(&repo).waiting_children("p").is_empty());
        let cancelled = turn(&repo, Arc::clone(&host), DELEGATE_WAIT)
            .delegate("a/b/x", "t", tokio::time::sleep(Duration::from_millis(100)))
            .await;
        assert!(
            cancelled.text.contains("delegation interrupted"),
            "{cancelled:?}"
        );
    }

    #[test]
    fn after_a_restart_the_next_turn_hears_the_wait_was_interrupted_once() {
        let repo = repo(0);
        let states = CliStates::new(&repo);
        states
            .set_waiting_children("p", &["k1".to_string()])
            .unwrap();
        let note = TurnDelegates::interrupted_note(&repo, "p").unwrap();
        assert!(
            note.contains("delegation interrupted; open thread k1"),
            "{note}"
        );
        assert_eq!(TurnDelegates::interrupted_note(&repo, "p"), None);
    }

    /// Sends one HTTP request to the server and returns the status code.
    async fn post(url: &str, auth: Option<&str>, origin: Option<&str>) -> u16 {
        let rest = url.strip_prefix("http://").unwrap();
        let (host, path) = rest.split_once('/').unwrap();
        let body = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#;
        let mut request = format!(
            "POST /{path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n",
            body.len()
        );
        if let Some(auth) = auth {
            request.push_str(&format!("Authorization: {auth}\r\n"));
        }
        if let Some(origin) = origin {
            request.push_str(&format!("Origin: {origin}\r\n"));
        }
        request.push_str("\r\n");
        request.push_str(body);
        let mut stream = tokio::net::TcpStream::connect(host).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).await.unwrap();
        reply
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse().ok())
            .unwrap()
    }

    #[tokio::test]
    async fn the_server_is_on_localhost_and_needs_the_turns_secret() {
        let repo = repo(0);
        let host = FakeHost::new(&repo, true);
        let delegates = Arc::into_inner(turn(&repo, host, DELEGATE_WAIT)).unwrap();
        let server = DelegateServer::start(delegates).await.unwrap();
        let url = server.mcp.url.clone();
        assert!(url.starts_with("http://127.0.0.1:"), "{url}");
        let (name, secret) = &server.mcp.headers[0];
        assert_eq!(name, "Authorization");
        assert_eq!(post(&url, None, None).await, 401);
        assert_eq!(post(&url, Some("Bearer nope"), None).await, 401);
        assert_eq!(post(&url, Some(secret), None).await, 200);
        // A browser page cannot call it, even with the secret.
        assert_eq!(
            post(&url, Some(secret), Some("http://localhost:3001")).await,
            403
        );
        drop(server);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            tokio::net::TcpStream::connect(
                url.trim_start_matches("http://").split('/').next().unwrap()
            )
            .await
            .is_err()
        );
    }
}
