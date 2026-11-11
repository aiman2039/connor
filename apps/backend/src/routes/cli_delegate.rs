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
//!   caller's provider and worktree, run on this server like any run. Its permission
//!   requests take the normal paths (attention state, Fleet), and the call blocks until
//!   the child's run ends. Its result is the child's last message and a summary line.
//! - Fails closed: a timeout, a stopped turn or a cancelled call returns "delegation
//!   interrupted; open thread <id>", never an allow. A restart loses the call with the
//!   adapter process: the waiting children are kept in `<id>.delegating.json`, and the
//!   caller's next turn starts with the interrupted result.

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
use crate::agent::{
    CliStates, DelegateInput, DelegateRules, RunCancel, ThreadHost, ThreadRunStatus, ThreadSpawn,
    ThreadStore,
};

/// The longest a `delegate` call waits for its child.
pub(super) const DELEGATE_WAIT: Duration = Duration::from_hours(2);
/// How often a wait looks at the child when no change is signalled.
const POLL: Duration = Duration::from_secs(5);
/// The MCP server's name in the agent's session.
const SERVER_NAME: &str = "connor";

/// What one CLI turn's `delegate` calls share.
pub(super) struct TurnDelegates {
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
}

/// The `delegate` calls of the turn so far.
#[derive(Default)]
pub(super) struct TurnCalls {
    /// Calls that passed the target and depth checks.
    pub started: usize,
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
        let call_id = format!("mcp-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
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
        let (outcome, ok) = match status {
            Some(ThreadRunStatus::Error) => ("failed", false),
            Some(_) => ("done", true),
            None => ("ended; the thread is not listed", false),
        };
        match ThreadStore::new(&self.main_root).load(&child_id) {
            Ok((_, thread, _)) => DelegateReply {
                text: DelegateRules::result(&thread, outcome),
                is_error: !ok,
            },
            Err(_) => DelegateReply::interrupted(&child_id),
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
    pub(super) fn interrupted_note(main_root: &std::path::Path, parent: &str) -> Option<String> {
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

impl ServerHandler for DelegateTool {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(vec![Self::tool()]))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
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
        let content = vec![ContentBlock::text(reply.text)];
        Ok(if reply.is_error {
            CallToolResult::error(content)
        } else {
            CallToolResult::success(content)
        }
        .into())
    }
}

/// The running MCP server of one turn; dropping it stops the server.
pub(super) struct DelegateServer {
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
    pub(super) async fn start(turn: TurnDelegates) -> std::io::Result<Self> {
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

#[cfg(test)]
#[path = "cli_delegate_test.rs"]
mod tests;
