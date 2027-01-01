//! A fake ACP agent *process* and test children, shared by the backend's integration tests
//! and the terminal's unit tests (`apps/cli/src/tui/controller/cli_tests.rs` includes this
//! file): the test binary started again with `CONNOR_FAKE_ACP=<scenario>`, where
//! [`fake_acp_agent`] serves ACP on stdio. No real CLI, adapter, login or network.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::schema::v1::{
    AgentCapabilities, CancelNotification, ConfigOptionUpdate, ContentBlock, ContentChunk,
    CurrentModeUpdate, InitializeRequest, InitializeResponse, LoadSessionRequest,
    LoadSessionResponse, McpCapabilities, McpServer, NewSessionRequest, NewSessionResponse,
    PermissionOption, PermissionOptionKind, PromptCapabilities, PromptRequest, PromptResponse,
    RequestPermissionOutcome, RequestPermissionRequest, SessionConfigOption,
    SessionConfigOptionCategory, SessionConfigSelectOption, SessionId, SessionMode,
    SessionModeState, SessionNotification, SessionUpdate, SetSessionConfigOptionRequest,
    SetSessionConfigOptionResponse, SetSessionModeRequest, SetSessionModeResponse, StopReason,
    TextContent, ToolCall, ToolCallContent, ToolCallLocation, ToolCallStatus, ToolCallUpdate,
    ToolCallUpdateFields, ToolKind, UsageUpdate,
};
use agent_client_protocol::{Agent, Client, ConnectionTo, Stdio, UntypedMessage};

/// The scenario the fake agent plays.
pub const SCENARIO_ENV: &str = "CONNOR_FAKE_ACP";

/// Set in the child process of [`TestChild::run`].
const CHILD_ENV: &str = "CONNOR_TEST_CHILD";

/// Starts this test binary again.
pub struct TestChild;

impl TestChild {
    /// The arguments that run only `test` of `module` (its `module_path!()`).
    fn args(module: &str, test: &str) -> Vec<String> {
        // The harness names a test without its crate.
        let module = module.split_once("::").map_or("", |(_, rest)| rest);
        [
            &format!("{module}::{test}"),
            "--exact",
            "--nocapture",
            "--quiet",
            "--test-threads=1",
        ]
        .map(str::to_string)
        .to_vec()
    }

    /// The arguments that make this binary the fake agent.
    pub fn agent_args() -> Vec<String> {
        Self::args(module_path!(), "fake_acp_agent")
    }

    /// `true` in the child process of [`Self::run`]: a test the child runs does nothing
    /// without it.
    pub fn is_child() -> bool {
        std::env::var(CHILD_ENV).is_ok()
    }

    /// Runs `test` of `module` in a child process with `providers` as the providers file,
    /// a home folder of its own, no provider key, and `env` added: a test may not change
    /// the environment of its own process.
    pub fn run(
        dir: &Path,
        (module, test): (&str, &str),
        providers: &serde_json::Value,
        env: &[(&str, &str)],
    ) {
        let file = dir.join("providers.jsonc");
        std::fs::write(&file, providers.to_string()).unwrap();
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(Self::args(module, test));
        for name in [
            "ANTHROPIC_API_KEY",
            "OPENAI_API_KEY",
            "OPENROUTER_API_KEY",
            "CONNOR_REPLAY",
            "CONNOR_PROVIDER",
            "CONNOR_MODEL",
        ] {
            command.env_remove(name);
        }
        let output = command
            .env(CHILD_ENV, "1")
            .env("HOME", &home)
            .env("CONNOR_PROVIDERS", &file)
            .envs(env.iter().copied())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// The fake agent's entry point. A no-op unless a test starts this binary with
/// [`SCENARIO_ENV`].
#[test]
fn fake_acp_agent() {
    let Ok(scenario) = std::env::var(SCENARIO_ENV) else {
        return;
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(FakeAgent::serve(scenario)).unwrap();
}

struct FakeAgent {
    scenario: String,
    mode: Mutex<String>,
    model: Mutex<String>,
    effort: Mutex<String>,
    loaded: std::sync::atomic::AtomicBool,
    cwd: Mutex<PathBuf>,
    /// `session/cancel` arrived.
    cancelled: tokio::sync::Notify,
    /// The text of `_session/steering` (scenario `steer`).
    steered: tokio::sync::mpsc::UnboundedSender<String>,
    steers: tokio::sync::Mutex<tokio::sync::mpsc::UnboundedReceiver<String>>,
    /// The HTTP MCP server Connor gave the session (#670): URL and headers.
    mcp: Mutex<Option<McpTarget>>,
}

/// An MCP server's URL and headers.
type McpTarget = (String, Vec<(String, String)>);

impl FakeAgent {
    async fn serve(scenario: String) -> Result<(), agent_client_protocol::Error> {
        let (steered, steers) = tokio::sync::mpsc::unbounded_channel();
        let agent = Arc::new(Self {
            steered,
            steers: tokio::sync::Mutex::new(steers),
            scenario,
            mode: Mutex::new("auto".to_string()),
            model: Mutex::new("m1".to_string()),
            effort: Mutex::new("low".to_string()),
            loaded: std::sync::atomic::AtomicBool::new(false),
            cwd: Mutex::new(PathBuf::new()),
            cancelled: tokio::sync::Notify::new(),
            mcp: Mutex::new(None),
        });
        let (on_start, on_steer) = (Arc::clone(&agent), Arc::clone(&agent));
        let (on_new, on_load, on_mode, on_option, on_prompt, on_cancel) = (
            Arc::clone(&agent),
            Arc::clone(&agent),
            Arc::clone(&agent),
            Arc::clone(&agent),
            Arc::clone(&agent),
            Arc::clone(&agent),
        );
        Agent
            .builder()
            .name("fake")
            .on_receive_request(
                async move |request: InitializeRequest, responder, _cx| {
                    if on_start.scenario == "background" {
                        let offered = serde_json::to_string(&request).unwrap();
                        assert!(offered.contains("asyncTasks"), "{offered}");
                    }
                    let steers = serde_json::json!({
                        "steering": { "supported": matches!(on_start.scenario.as_str(), "steer" | "background") }
                    });
                    responder.respond(
                        InitializeResponse::new(ProtocolVersion::V1)
                            .agent_capabilities(
                                AgentCapabilities::new()
                                    .load_session(true)
                                    .prompt_capabilities(
                                        PromptCapabilities::new().image(on_start.scenario == "echo"),
                                    )
                                    .mcp_capabilities(McpCapabilities::new().http(true)),
                            )
                            .meta(steers.as_object().cloned()),
                    )
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: NewSessionRequest, responder, _cx| {
                    if on_new.scenario == "signedout" {
                        // What an adapter answers when its CLI has no login.
                        return responder
                            .respond_with_error(agent_client_protocol::Error::auth_required());
                    }
                    on_new.cwd.lock().unwrap().clone_from(&request.cwd);
                    if on_new.scenario == "options-model" {
                        std::fs::write(request.cwd.join("session.pid"), std::process::id().to_string()).unwrap();
                    }
                    on_new.keep_mcp(&request.mcp_servers);
                    let mut response = NewSessionResponse::new("fake-session");
                    if on_new.uses_options() {
                        response = response.config_options(on_new.options());
                    } else if on_new.scenario != "nomodes" {
                        response = response.modes(on_new.modes());
                    }
                    responder.respond(response)
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: LoadSessionRequest, responder, cx: ConnectionTo<Client>| {
                    on_load.cwd.lock().unwrap().clone_from(&request.cwd);
                    on_load.keep_mcp(&request.mcp_servers);
                    *on_load.mode.lock().unwrap() = "default".to_string();
                    on_load
                        .loaded
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                    let replay = SessionUpdate::AgentMessageChunk(ContentChunk::new(
                        ContentBlock::Text(TextContent::new("old history")),
                    ));
                    cx.send_notification(SessionNotification::new(
                        request.session_id.clone(),
                        replay,
                    ))?;
                    let response = if on_load.uses_options() {
                        LoadSessionResponse::new().config_options(on_load.options())
                    } else {
                        LoadSessionResponse::new().modes(on_load.modes())
                    };
                    responder.respond(response)
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: SetSessionModeRequest, responder, _cx| {
                    *on_mode.mode.lock().unwrap() = request.mode_id.0.to_string();
                    responder.respond(SetSessionModeResponse::new())
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: SetSessionConfigOptionRequest, responder, _cx| {
                    if let Some(value) = request.value.as_value_id() {
                        let value = value.0.to_string();
                        match &*request.config_id.0 {
                            "mode" => *on_option.mode.lock().unwrap() = value,
                            "effort" => *on_option.effort.lock().unwrap() = value,
                            _ => {
                                *on_option.effort.lock().unwrap() =
                                    FakeAgent::effort_of(&value).to_string();
                                *on_option.model.lock().unwrap() = value;
                            }
                        }
                    }
                    responder.respond(SetSessionConfigOptionResponse::new(on_option.options()))
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: PromptRequest, responder, cx: ConnectionTo<Client>| {
                    let agent = Arc::clone(&on_prompt);
                    let task_cx = cx.clone();
                    cx.spawn(async move {
                        if agent.scenario == "echo" {
                            return responder
                                .respond(PromptResponse::new(Self::echo(&request, &task_cx)?));
                        }
                        if agent.scenario == "steer" {
                            return responder.respond(PromptResponse::new(
                                agent.steer(&request, &task_cx).await?,
                            ));
                        }
                        if agent.scenario == "background" {
                            return responder
                                .respond(PromptResponse::new(Self::background(&request, &task_cx)?));
                        }
                        let stop = agent.prompt(&request.session_id, &task_cx).await?;
                        responder.respond(PromptResponse::new(stop))
                    })
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: UntypedMessage, responder, _cx| {
                    if request.method == "_session/async_task/stop" {
                        let file = on_steer.cwd.lock().unwrap().join("stopped");
                        std::fs::write(file, request.params["asyncTaskId"].as_str().unwrap()).unwrap();
                        return responder.respond(serde_json::json!({}));
                    }
                    assert_eq!(request.method, "_session/steering");
                    let texts = Self::texts(&request.params["prompt"]);
                    let _ = on_steer.steered.send(texts);
                    // The answer may come before the reply.
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    responder.respond(serde_json::json!({ "outcome": "injected" }))
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_notification(
                async move |_: CancelNotification, _cx| {
                    on_cancel.cancelled.notify_one();
                    Ok(())
                },
                agent_client_protocol::on_receive_notification!(),
            )
            .connect_to(Stdio::new())
            .await
    }

    /// The texts of a prompt.
    fn texts(prompt: &serde_json::Value) -> String {
        let blocks = prompt.as_array().unwrap().iter();
        let texts: Vec<_> = blocks.map(|b| b["text"].as_str().unwrap()).collect();
        // The first prompt can include the scope pack before the scenario command.
        let text = texts.join(" + ");
        if text.starts_with("[context]") && text.ends_with("\n\ngo") {
            return "go".to_string();
        }
        text
    }

    /// `go` leaves a command running, `finish` ends it after the turn. Every other prompt is
    /// repeated.
    fn background(
        request: &PromptRequest,
        cx: &ConnectionTo<Client>,
    ) -> Result<StopReason, agent_client_protocol::Error> {
        let session = request.session_id.clone();
        let update = move |update: serde_json::Value| {
            UntypedMessage::new(
                "session/update",
                serde_json::json!({ "sessionId": session.0, "update": update }),
            )
        };
        let prompt = Self::texts(&serde_json::to_value(&request.prompt).unwrap());
        let text = serde_json::json!({ "type": "text", "text": format!("heard: {prompt}") });
        cx.send_notification(update(serde_json::json!({
            "sessionUpdate": "agent_message_chunk", "content": text }))?)?;
        if prompt == "go" {
            cx.send_notification(update(serde_json::json!({
                "sessionUpdate": "async_task_spawned", "asyncTaskId": "t1", "name": "npm test",
                "taskType": "shell", "canStop": true }))?)?;
        }
        if prompt == "finish" {
            let to = cx.clone();
            cx.spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                to.send_notification(update(serde_json::json!({
                    "sessionUpdate": "async_task_state_update", "asyncTaskId": "t1",
                    "state": "completed" }))?)
            })?;
        }
        Ok(StopReason::EndTurn)
    }

    /// Says what the prompt was, then waits for a message inside the turn and says it.
    async fn steer(
        &self,
        request: &PromptRequest,
        cx: &ConnectionTo<Client>,
    ) -> Result<StopReason, agent_client_protocol::Error> {
        let say = |text: String| {
            cx.send_notification(SessionNotification::new(
                request.session_id.clone(),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new(text),
                ))),
            ))
        };
        let prompt = serde_json::to_value(&request.prompt).unwrap();
        say(format!("prompt: {}", Self::texts(&prompt)))?;
        // A step, so that the text so far shows.
        cx.send_notification(SessionNotification::new(
            request.session_id.clone(),
            SessionUpdate::ToolCall(ToolCall::new("s1", "Look").kind(ToolKind::Other)),
        ))?;
        // A client with background work sends a message also while the step runs.
        let mut steers = self.steers.lock().await;
        tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        let early = steers.try_recv().ok();
        cx.send_notification(SessionNotification::new(
            request.session_id.clone(),
            SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                "s1",
                ToolCallUpdateFields::new().status(ToolCallStatus::Completed),
            )),
        ))?;
        let heard = match early {
            Some(text) => text,
            None => steers.recv().await.unwrap(),
        };
        say(format!("heard: {heard}"))?;
        Ok(StopReason::EndTurn)
    }

    fn keep_mcp(&self, servers: &[McpServer]) {
        *self.mcp.lock().unwrap() = servers.iter().find_map(|server| match server {
            McpServer::Http(http) => Some((
                http.url.clone(),
                http.headers
                    .iter()
                    .map(|h| (h.name.clone(), h.value.clone()))
                    .collect(),
            )),
            _ => None,
        });
    }

    /// One JSON-RPC request to Connor's MCP server; the `result` (or `error`) object.
    async fn mcp_call(&self, method: &str, params: serde_json::Value) -> serde_json::Value {
        let (url, headers) = self.mcp.lock().unwrap().clone().expect("no MCP server");
        let mut request = reqwest::Client::new()
            .post(&url)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .json(&serde_json::json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params }));
        for (name, value) in headers {
            request = request.header(name, value);
        }
        let text = request.send().await.unwrap().text().await.unwrap();
        // A JSON body, or an SSE stream whose `data:` lines carry the reply.
        std::iter::once(text.as_str())
            .chain(text.lines().filter_map(|l| l.strip_prefix("data:")))
            .filter_map(|chunk| serde_json::from_str::<serde_json::Value>(chunk.trim()).ok())
            .find(|v| v["id"] == 7)
            .map_or_else(
                || panic!("no reply to {method}: {text}"),
                |v| {
                    if v["result"].is_null() {
                        v["error"].clone()
                    } else {
                        v["result"].clone()
                    }
                },
            )
    }

    /// `delegate` (#670): the parent (scope `a`) calls the MCP tool for `a/c`; the child
    /// (its folder is `a/c`) asks to write outside `a/c`, then reports the answer.
    async fn delegate_turn(
        &self,
        session: &SessionId,
        cx: &ConnectionTo<Client>,
    ) -> Result<StopReason, agent_client_protocol::Error> {
        let say = |text: &str| {
            cx.send_notification(SessionNotification::new(
                session.clone(),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new(text),
                ))),
            ))
        };
        if self.cwd.lock().unwrap().ends_with("a/c") {
            let answer = self
                .ask(session, cx, "k1", ToolKind::Edit, "../out.txt")
                .await?;
            say(&format!("child wrote={answer}"))?;
            return Ok(StopReason::EndTurn);
        }
        self.mcp_call(
            "initialize",
            serde_json::json!({
                "protocolVersion": "2025-03-26", "capabilities": {},
                "clientInfo": { "name": "fake", "version": "1" }
            }),
        )
        .await;
        let tools = self.mcp_call("tools/list", serde_json::json!({})).await;
        let names: Vec<String> = tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        let result = self
            .mcp_call(
                "tools/call",
                serde_json::json!({ "name": "delegate", "arguments": { "component": "a/c", "task": "write out.txt" } }),
            )
            .await;
        let text = result["content"][0]["text"].as_str().unwrap_or_default();
        say(&format!(
            "tools={} error={} delegate={}",
            names.join(","),
            result["isError"],
            text.replace('\n', " | ")
        ))?;
        Ok(StopReason::EndTurn)
    }

    /// A `todo` call over the turn's MCP server (#1026): the agent ends its turn with an
    /// item still `in_progress`.
    async fn todo_turn(
        &self,
        session: &SessionId,
        cx: &ConnectionTo<Client>,
    ) -> Result<StopReason, agent_client_protocol::Error> {
        self.mcp_call(
            "initialize",
            serde_json::json!({
                "protocolVersion": "2025-03-26", "capabilities": {},
                "clientInfo": { "name": "fake", "version": "1" }
            }),
        )
        .await;
        let result = self
            .mcp_call(
                "tools/call",
                serde_json::json!({ "name": "todo", "arguments": { "items": [
                    { "text": "read", "status": "in_progress" },
                    { "text": "fix", "status": "pending" }
                ] } }),
            )
            .await;
        let text = result["content"][0]["text"].as_str().unwrap_or_default();
        cx.send_notification(SessionNotification::new(
            session.clone(),
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new(format!("todo error={} {text}", result["isError"])),
            ))),
        ))?;
        Ok(StopReason::EndTurn)
    }

    /// A lead on a CLI instance (#783): the lead (scope `a`) spawns a child on `a/c` over
    /// MCP, a second spawn meets the CLI run cap, and `wait_threads` returns once the child
    /// asks the user. The child (folder `a/c`) asks to write outside `a/c`.
    async fn lead_turn(
        &self,
        session: &SessionId,
        cx: &ConnectionTo<Client>,
    ) -> Result<StopReason, agent_client_protocol::Error> {
        let say = |text: &str| {
            cx.send_notification(SessionNotification::new(
                session.clone(),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new(text),
                ))),
            ))
        };
        if self.cwd.lock().unwrap().ends_with("a/c") {
            let answer = self
                .ask(session, cx, "k1", ToolKind::Edit, "../out.txt")
                .await?;
            say(&format!("child wrote={answer}"))?;
            return Ok(StopReason::EndTurn);
        }
        self.mcp_call(
            "initialize",
            serde_json::json!({
                "protocolVersion": "2025-03-26", "capabilities": {},
                "clientInfo": { "name": "fake", "version": "1" }
            }),
        )
        .await;
        let tools = self.mcp_call("tools/list", serde_json::json!({})).await;
        let names: Vec<String> = tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        let tool = |name: &'static str, arguments: serde_json::Value| async move {
            let result = self
                .mcp_call(
                    "tools/call",
                    serde_json::json!({ "name": name, "arguments": arguments }),
                )
                .await;
            let text = result["content"][0]["text"].as_str().unwrap_or_default();
            format!("error={} {}", result["isError"], text.replace('\n', " | "))
        };
        let spawn = |component: &'static str| serde_json::json!({ "component": component, "goal": "g", "prompt": "write out.txt" });
        let first = tool("spawn_thread", spawn("a/c")).await;
        let second = tool("spawn_thread", spawn("a/d")).await;
        // By id: the child may already ask, and a wait without ids is for working threads.
        let child = first.split('`').nth(1).unwrap_or_default();
        let wait = tool(
            "wait_threads",
            serde_json::json!({ "ids": [child], "timeout_secs": 60 }),
        )
        .await;
        say(&format!(
            "tools={} || first={first} || second={second} || wait={wait}",
            names.join(",")
        ))?;
        Ok(StopReason::EndTurn)
    }

    fn modes(&self) -> SessionModeState {
        SessionModeState::new(
            self.mode.lock().unwrap().clone(),
            vec![
                SessionMode::new("default", "Manual"),
                SessionMode::new("auto", "Auto"),
            ],
        )
    }

    /// Scenarios `options*` report the mode as a `configOptions` selector, as OpenCode
    /// does, and no legacy `modes`.
    fn uses_options(&self) -> bool {
        self.scenario.starts_with("options")
    }

    /// Each model has its own effort.
    fn effort_of(model: &str) -> &'static str {
        match model {
            "m2" => "high",
            _ => "low",
        }
    }

    /// A model selector and the mode selector, with the current mode; an `options-no-effort`
    /// scenario has no effort selector.
    fn options(&self) -> Vec<SessionConfigOption> {
        let mode = SessionConfigOption::select(
            "mode",
            "Session Mode",
            self.mode.lock().unwrap().clone(),
            vec![
                SessionConfigSelectOption::new("default", "Manual"),
                SessionConfigSelectOption::new("auto", "Auto"),
            ],
        )
        .category(SessionConfigOptionCategory::Mode);
        let model = SessionConfigOption::select(
            "model",
            "Model",
            self.model.lock().unwrap().clone(),
            vec![
                SessionConfigSelectOption::new("m1", "M1"),
                SessionConfigSelectOption::new("m2", "M2"),
            ],
        )
        .category(SessionConfigOptionCategory::Model);
        let mut options = vec![model, mode];
        if self.scenario != "options-no-effort" {
            options.push(
                SessionConfigOption::select(
                    "effort",
                    "Effort",
                    self.effort.lock().unwrap().clone(),
                    vec![
                        SessionConfigSelectOption::new("low", "Low"),
                        SessionConfigSelectOption::new("high", "High"),
                    ],
                )
                .category(SessionConfigOptionCategory::ThoughtLevel),
            );
        }
        options
    }

    /// Scenario `echo`: says the prompt's text back.
    fn echo(
        request: &PromptRequest,
        cx: &ConnectionTo<Client>,
    ) -> Result<StopReason, agent_client_protocol::Error> {
        let text: String = request
            .prompt
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text(t) => Some(t.text.clone()),
                ContentBlock::Image(i) => Some(format!(" <{} {}>", i.mime_type, i.data)),
                _ => None,
            })
            .collect();
        cx.send_notification(SessionNotification::new(
            request.session_id.clone(),
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new(format!("echo: {text}")),
            ))),
        ))?;
        Ok(StopReason::EndTurn)
    }

    async fn prompt(
        &self,
        session: &SessionId,
        cx: &ConnectionTo<Client>,
    ) -> Result<StopReason, agent_client_protocol::Error> {
        let say = |text: &str| {
            cx.send_notification(SessionNotification::new(
                session.clone(),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new(text),
                ))),
            ))
        };
        if self.scenario == "quota" {
            // #669: claude-agent-acp's shape, the SDK's rate-limit info in `_meta`.
            let meta = serde_json::json!({ "_claude/rateLimit": {
                "status": "allowed_warning", "rateLimitType": "five_hour",
                "utilization": 0.9, "resetsAt": 1_900_000_000u64
            } });
            cx.send_notification(SessionNotification::new(
                session.clone(),
                SessionUpdate::UsageUpdate(
                    UsageUpdate::new(1_000, 200_000).meta(meta.as_object().cloned()),
                ),
            ))?;
            cx.send_notification(SessionNotification::new(
                session.clone(),
                SessionUpdate::UsageUpdate(UsageUpdate::new(2_000, 200_000)),
            ))?;
            say("done")?;
            return Ok(StopReason::EndTurn);
        }
        if self.scenario == "keys" {
            // Names the provider keys it can see (#732).
            let seen: Vec<String> = [
                "ANTHROPIC_API_KEY",
                "OPENAI_API_KEY",
                "OPENROUTER_API_KEY",
                "OPENROUTER_WORK_KEY",
                "CONNOR_TOKEN",
            ]
            .iter()
            .map(|name| format!("{name}={}", std::env::var(name).unwrap_or("-".into())))
            .collect();
            say(&seen.join(" "))?;
            return Ok(StopReason::EndTurn);
        }
        if self.scenario == "whoami" {
            // Waits on an ask outside the scope, then names the account folder it runs on.
            let answer = self
                .ask(session, cx, "w1", ToolKind::Edit, "../b/out.txt")
                .await?;
            let account = std::env::var("CLAUDE_CONFIG_DIR").unwrap_or_default();
            say(&format!("account={account} w1={answer}"))?;
            return Ok(StopReason::EndTurn);
        }
        if self.scenario == "parallel-asks" {
            // Two tool calls at once: the second asks before the first has its answer.
            let (one, two) = tokio::join!(
                self.ask(session, cx, "p1", ToolKind::Edit, "../b/one.txt"),
                self.ask(session, cx, "p2", ToolKind::Edit, "../b/two.txt"),
            );
            say(&format!("p1={} p2={}", one?, two?))?;
            return Ok(StopReason::EndTurn);
        }
        if self.scenario == "json" {
            // A one-shot ask (#671): tries a write, a command and a read, then answers
            // with one object that fits every structured ask, the outcomes and its folder.
            let edit = self.ask(session, cx, "j1", ToolKind::Edit, "x.txt").await?;
            let run = self
                .ask(session, cx, "j2", ToolKind::Execute, "x.sh")
                .await?;
            let read = self.ask(session, cx, "j3", ToolKind::Read, "x.txt").await?;
            let cwd = self.cwd.lock().unwrap().display().to_string();
            let reply = serde_json::json!({
                "findings": [], "overview": "Does a things.", "invariants": [],
                "sideEffects": "None.", "notes": "- Run the tests.",
                "assistantReply": "Plan ready",
                "items": [{ "title": "Name", "prompt": "Pick", "options": ["keep"], "targetFiles": [] }],
                "title": "A", "oneLiner": "Reads notes", "paragraph": "New para", "spec": ["one"],
                "denied": format!("{edit} {run} {read}"), "cwd": cwd,
            });
            say(&reply.to_string())?;
            return Ok(StopReason::EndTurn);
        }
        if self.scenario == "delegate" {
            return self.delegate_turn(session, cx).await;
        }
        if self.scenario == "lead" {
            return self.lead_turn(session, cx).await;
        }
        if self.scenario == "todo" {
            return self.todo_turn(session, cx).await;
        }
        if self.scenario == "hang" {
            std::future::pending::<()>().await;
        }
        if self.scenario == "until-cancel" {
            // Works until Connor stops the turn.
            self.cancelled.notified().await;
            return Ok(StopReason::Cancelled);
        }
        if self.scenario == "options-model" {
            let model = self.model.lock().unwrap().clone();
            say(&format!("model={model}"))?;
            return Ok(StopReason::EndTurn);
        }
        if self.scenario == "leave" || self.scenario == "options-leave" {
            let left = if self.uses_options() {
                *self.mode.lock().unwrap() = "auto".to_string();
                SessionUpdate::ConfigOptionUpdate(ConfigOptionUpdate::new(self.options()))
            } else {
                SessionUpdate::CurrentModeUpdate(CurrentModeUpdate::new("auto"))
            };
            cx.send_notification(SessionNotification::new(session.clone(), left))?;
            let after = self
                .ask(session, cx, "t9", ToolKind::Edit, "in.txt")
                .await?;
            say(&format!("after leaving: {after}"))?;
            return Ok(StopReason::EndTurn);
        }
        if self.uses_options() {
            // A config update that keeps the pinned mode (OpenCode sends every option).
            cx.send_notification(SessionNotification::new(
                session.clone(),
                SessionUpdate::ConfigOptionUpdate(ConfigOptionUpdate::new(self.options())),
            ))?;
        }
        say("Hello ")?;
        say("there.")?;
        let first = self
            .ask(session, cx, "t1", ToolKind::Edit, "in.txt")
            .await?;
        let second = self
            .ask(session, cx, "t2", ToolKind::Edit, "../b/out.txt")
            .await?;
        cx.send_notification(SessionNotification::new(
            session.clone(),
            SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                "t1",
                ToolCallUpdateFields::new()
                    .status(ToolCallStatus::Completed)
                    .content(vec![ToolCallContent::from(ContentBlock::Text(
                        TextContent::new("wrote in.txt"),
                    ))]),
            )),
        ))?;
        let mode = self.mode.lock().unwrap().clone();
        let loaded = if self.loaded.load(std::sync::atomic::Ordering::Relaxed) {
            " loaded"
        } else {
            ""
        };
        say(&format!("t1={first} t2={second} mode={mode}{loaded}"))?;
        Ok(StopReason::EndTurn)
    }

    /// Announces a tool call, then asks permission (kind only in the announcement, as
    /// adapters do) and returns the chosen option id or `cancelled`.
    async fn ask(
        &self,
        session: &SessionId,
        cx: &ConnectionTo<Client>,
        id: &str,
        kind: ToolKind,
        path: &str,
    ) -> Result<String, agent_client_protocol::Error> {
        let path = self.cwd.lock().unwrap().join(path);
        cx.send_notification(SessionNotification::new(
            session.clone(),
            SessionUpdate::ToolCall(
                ToolCall::new(id.to_string(), format!("Write {}", path.display()))
                    .kind(kind)
                    .locations(vec![ToolCallLocation::new(path)]),
            ),
        ))?;
        let options = vec![
            PermissionOption::new("allow", "Allow", PermissionOptionKind::AllowOnce),
            PermissionOption::new("always", "Always", PermissionOptionKind::AllowAlways),
            PermissionOption::new("reject", "Reject", PermissionOptionKind::RejectOnce),
        ];
        let response = cx
            .send_request(RequestPermissionRequest::new(
                session.clone(),
                ToolCallUpdate::new(id.to_string(), ToolCallUpdateFields::new()),
                options,
            ))
            .block_task()
            .await?;
        Ok(match response.outcome {
            RequestPermissionOutcome::Selected(selected) => selected.option_id.0.to_string(),
            _ => "cancelled".to_string(),
        })
    }
}
