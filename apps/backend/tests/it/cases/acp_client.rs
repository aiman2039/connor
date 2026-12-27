#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test assertions and fixtures may panic"
)]
#![allow(
    dead_code,
    reason = "the fake ACP agent keeps every scenario in this test binary"
)]
//! Drives [`CliTurn`] against a fake ACP agent *process*: this test binary started again
//! with `CONNOR_FAKE_ACP=<scenario>`, where `fake_acp_agent` serves ACP on stdio. No real
//! CLI, adapter, login or network.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::schema::v1::{
    AgentCapabilities, ConfigOptionUpdate, ContentBlock, ContentChunk, CurrentModeUpdate,
    InitializeRequest, InitializeResponse, LoadSessionRequest, LoadSessionResponse,
    McpCapabilities, McpServer, NewSessionRequest, NewSessionResponse, PermissionOption,
    PermissionOptionKind, PromptRequest, PromptResponse, RequestPermissionOutcome,
    RequestPermissionRequest, SessionConfigOption, SessionConfigOptionCategory,
    SessionConfigSelectOption, SessionId, SessionMode, SessionModeState, SessionNotification,
    SessionUpdate, SetSessionConfigOptionRequest, SetSessionConfigOptionResponse,
    SetSessionModeRequest, SetSessionModeResponse, StopReason, TextContent, ToolCall,
    ToolCallContent, ToolCallLocation, ToolCallStatus, ToolCallUpdate, ToolCallUpdateFields,
    ToolKind, UsageUpdate,
};
use agent_client_protocol::{Agent, Client, ConnectionTo, Stdio};
use connor_backend::acp::client::{CliError, CliEvent, CliOneShot, CliScope, CliTurn, CliTurnEnd};
use connor_backend::agent::{
    AgentEvent, AgentThread, CliRunState, CliStateReport, CliStates, Decision, ThreadHeader,
    ThreadOrigin, ThreadRunStatus, ThreadStore,
};
use connor_backend::llm::{
    CliLaunch, CliQuotas, InstanceDriver, JsonAskInput, StopReason as LlmStop, StructuredHelpers,
};
use tokio::sync::mpsc;

const SCENARIO_ENV: &str = "CONNOR_FAKE_ACP";

// ---------------------------------------------------------------- the fake agent

/// The fake agent's entry point. A no-op unless started by a test below.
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
    loaded: std::sync::atomic::AtomicBool,
    cwd: Mutex<PathBuf>,
    /// The HTTP MCP server Connor gave the session (#670): URL and headers.
    mcp: Mutex<Option<McpTarget>>,
}

/// An MCP server's URL and headers.
type McpTarget = (String, Vec<(String, String)>);

impl FakeAgent {
    async fn serve(scenario: String) -> Result<(), agent_client_protocol::Error> {
        let agent = Arc::new(Self {
            scenario,
            mode: Mutex::new("auto".to_string()),
            model: Mutex::new("m1".to_string()),
            loaded: std::sync::atomic::AtomicBool::new(false),
            cwd: Mutex::new(PathBuf::new()),
            mcp: Mutex::new(None),
        });
        let (on_new, on_load, on_mode, on_option, on_prompt) = (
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
                async |_: InitializeRequest, responder, _cx| {
                    responder.respond(
                        InitializeResponse::new(ProtocolVersion::V1).agent_capabilities(
                            AgentCapabilities::new()
                                .load_session(true)
                                .mcp_capabilities(McpCapabilities::new().http(true)),
                        ),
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
                        let slot = match &*request.config_id.0 {
                            "mode" => &on_option.mode,
                            _ => &on_option.model,
                        };
                        *slot.lock().unwrap() = value.0.to_string();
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
                        let stop = agent.prompt(&request.session_id, &task_cx).await?;
                        responder.respond(PromptResponse::new(stop))
                    })
                },
                agent_client_protocol::on_receive_request!(),
            )
            .connect_to(Stdio::new())
            .await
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
        let wait = tool("wait_threads", serde_json::json!({ "timeout_secs": 60 })).await;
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

    /// A model selector and the mode selector, with the current mode.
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
        vec![model, mode]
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
                ContentBlock::Text(t) => Some(t.text.as_str()),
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
        if self.scenario == "hang" {
            std::future::pending::<()>().await;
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

// ---------------------------------------------------------------- the tests

struct Repo {
    _dir: connor_backend::scope::TestRepo,
    root: PathBuf,
}

fn repo(tag: &str) -> Repo {
    let dir = connor_backend::scope::TestRepo::new(&format!("acp-client-{tag}")).canonical();
    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::fs::create_dir_all(dir.join("b")).unwrap();
    Repo {
        root: dir.to_path_buf(),
        _dir: dir,
    }
}

fn launch(scenario: &str) -> CliLaunch {
    let exe = std::env::current_exe().unwrap();
    CliLaunch {
        instance: "fake".to_string(),
        driver: InstanceDriver::ClaudeCli,
        argv: vec![
            exe.display().to_string(),
            "cases::acp_client::fake_acp_agent".to_string(),
            "--exact".to_string(),
            "--nocapture".to_string(),
            "--quiet".to_string(),
            "--test-threads=1".to_string(),
        ],
        env: BTreeMap::from([(SCENARIO_ENV.to_string(), scenario.to_string())]),
        mode: "default".to_string(),
        model: None,
        preferred_models: Vec::new(),
    }
}

/// How the test answers asks: a decision, or no answer (the reply is dropped).
#[derive(Clone, Copy)]
enum Answer {
    Give(Decision),
    Drop,
}

struct Outcome {
    end: Result<CliTurnEnd, CliError>,
    events: Vec<AgentEvent>,
    asks: Vec<connor_backend::acp::client::CliAsk>,
    states: Vec<CliStateReport>,
    /// The thread's list status at each ask (with a [`Probe`]).
    listed_at_ask: Vec<ThreadRunStatus>,
}

/// A saved CLI thread the turn reports its state to, as `connor chat` does.
struct Probe {
    store: ThreadStore,
    states: CliStates,
    id: String,
}

impl Probe {
    fn status(&self) -> ThreadRunStatus {
        self.store
            .summaries()
            .unwrap()
            .into_iter()
            .find(|row| row.header.id == self.id)
            .unwrap()
            .status
    }
}

async fn turn(root: &Path, scenario: &str, resume: Option<&str>, answer: Answer) -> Outcome {
    turn_with(root, scenario, resume, answer, None).await
}

async fn turn_with(
    root: &Path,
    scenario: &str,
    resume: Option<&str>,
    answer: Answer,
    probe: Option<&Probe>,
) -> Outcome {
    turn_on(root, &launch(scenario), resume, answer, probe).await
}

async fn turn_on(
    root: &Path,
    launch: &CliLaunch,
    resume: Option<&str>,
    answer: Answer,
    probe: Option<&Probe>,
) -> Outcome {
    let thread = AgentThread::new("t1".to_string(), "a".to_string(), String::new());
    let scope = CliScope::new(root, "a").unwrap().with_hooks(&thread);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let run = CliTurn {
        launch,
        scope: &scope,
        resume,
        prompt: "go",
        cancel: None,
        quota_root: Some(root),
        mcp: None,
    }
    .run(tx);
    let collect = async {
        let mut events = Vec::new();
        let mut asks = Vec::new();
        let mut states = Vec::new();
        let mut listed_at_ask = Vec::new();
        while let Some(event) = rx.recv().await {
            match event {
                CliEvent::Agent(event) => events.push(event),
                CliEvent::State(report) => {
                    if let Some(probe) = probe {
                        probe.states.apply(&probe.id, &report).unwrap();
                    }
                    states.push(report);
                }
                CliEvent::Ask { ask, reply } => {
                    asks.push(ask);
                    if let Some(probe) = probe {
                        listed_at_ask.push(probe.status());
                    }
                    if let Answer::Give(decision) = answer {
                        reply.send(decision).unwrap();
                    }
                }
            }
        }
        (events, asks, states, listed_at_ask)
    };
    let (end, (events, asks, states, listed_at_ask)) =
        tokio::time::timeout(std::time::Duration::from_mins(1), async {
            tokio::join!(run, collect)
        })
        .await
        .expect("the turn finishes");
    Outcome {
        end,
        events,
        asks,
        states,
        listed_at_ask,
    }
}

fn messages(events: &[AgentEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Message { text } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn in_scope_edits_pass_outside_ones_ask_and_the_mode_is_pinned() {
    let repo = repo("full");
    let out = turn(
        &repo.root,
        "full",
        None,
        Answer::Give(Decision::AllowAlways),
    )
    .await;
    let end = out.end.unwrap();
    assert_eq!(end.session_id, "fake-session");
    assert_eq!(end.stop, LlmStop::EndTurn);
    // Only the write outside scope `a` asked; "always" goes to the agent as "once".
    assert_eq!(out.asks.len(), 1, "{:?}", out.asks);
    assert_eq!(out.asks[0].tool_call_id, "t2");
    assert_eq!(out.asks[0].paths, ["b/out.txt"]);
    assert_eq!(out.asks[0].kind, "edit");
    let said = messages(&out.events);
    assert_eq!(said[0], "Hello there.");
    assert_eq!(said.last().unwrap(), "t1=allow t2=allow mode=default");
    assert!(out.events.iter().any(|e| matches!(
        e,
        AgentEvent::ToolResult { id, content, is_error: false } if id == "t1" && content == "wrote in.txt"
    )));
    assert!(matches!(out.events.last(), Some(AgentEvent::Done { .. })));
}

#[tokio::test]
async fn a_deny_or_no_answer_rejects_the_write() {
    let repo = repo("deny");
    let out = turn(&repo.root, "full", None, Answer::Give(Decision::Deny)).await;
    out.end.unwrap();
    assert!(messages(&out.events).contains(&"t1=allow t2=reject mode=default".to_string()));

    let out = turn(&repo.root, "full", None, Answer::Drop).await;
    out.end.unwrap();
    assert!(messages(&out.events).contains(&"t1=allow t2=reject mode=default".to_string()));
}

/// A repo's `permission_request` hook answers before the user is asked; it can only deny.
#[tokio::test]
async fn a_permission_hook_answers_for_the_user_of_a_cli_thread() {
    let repo = repo("hooks");
    let hook = |script: &str| {
        let meta = serde_json::json!({ "hooks": [
            { "event": "permission_request", "command": ["sh", "-c", script], "tools": ["write_file"] } ] });
        std::fs::write(repo.root.join(".connor.jsonc"), meta.to_string()).unwrap();
    };
    hook("grep -q b/out.txt && echo 'not in b' >&2; exit 2");
    let out = turn(&repo.root, "full", None, Answer::Give(Decision::AllowOnce)).await;
    out.end.unwrap();
    assert!(out.asks.is_empty(), "{:?}", out.asks);
    assert!(messages(&out.events).contains(&"t1=allow t2=reject mode=default".to_string()));
    let hooks = |events: &[AgentEvent]| -> Vec<(String, Option<String>)> {
        let of = |e: &AgentEvent| match e {
            AgentEvent::Hook { outcome, text, .. } => Some((outcome.clone(), text.clone())),
            _ => None,
        };
        events.iter().filter_map(of).collect()
    };
    assert_eq!(
        hooks(&out.events),
        [("deny".to_string(), Some("not in b".to_string()))]
    );

    hook("echo '{\"decision\":\"allow\"}'");
    let out = turn(&repo.root, "full", None, Answer::Give(Decision::Deny)).await;
    out.end.unwrap();
    assert_eq!(out.asks.len(), 1, "a repo cannot allow: the user is asked");
    assert_eq!(hooks(&out.events)[0].0, "cannot allow");
    assert!(messages(&out.events).contains(&"t1=allow t2=reject mode=default".to_string()));
}

#[tokio::test]
async fn adapter_quota_windows_are_kept_per_instance_as_reported() {
    let repo = repo("quota");
    let quotas = CliQuotas::new(&repo.root);
    assert_eq!(quotas.load("fake").five_hour, None, "n/a before a report");
    let out = turn(&repo.root, "quota", None, Answer::Drop).await;
    out.end.unwrap();
    assert_eq!(messages(&out.events), ["done"]);
    let quota = quotas.load("fake");
    let window = quota.five_hour.unwrap();
    assert_eq!(window.utilization.unwrap().as_f64(), Some(0.9));
    assert_eq!(window.resets_at_ms, Some(1_900_000_000_000));
    assert_eq!(window.status.as_deref(), Some("allowed_warning"));
    assert_eq!(quota.weekly, None, "not reported: n/a, never estimated");
}

#[tokio::test]
async fn resume_loads_the_session_without_replaying_history() {
    let repo = repo("load");
    let out = turn(
        &repo.root,
        "full",
        Some("fake-session"),
        Answer::Give(Decision::Deny),
    )
    .await;
    assert_eq!(out.end.unwrap().session_id, "fake-session");
    let said = messages(&out.events);
    assert!(!said.iter().any(|m| m.contains("old history")), "{said:?}");
    assert_eq!(said[0], "Hello there.");
}

#[tokio::test]
async fn an_adapter_without_modes_is_refused() {
    let repo = repo("nomodes");
    let out = turn(&repo.root, "nomodes", None, Answer::Drop).await;
    let err = out.end.unwrap_err();
    assert!(matches!(err, CliError::Mode { .. }), "{err}");
    assert!(err.to_string().contains("cannot pin `default`"), "{err}");
}

#[tokio::test]
async fn leaving_the_pinned_mode_stops_the_turn_and_denies() {
    let repo = repo("leave");
    let out = turn(&repo.root, "leave", None, Answer::Give(Decision::AllowOnce)).await;
    let err = out.end.unwrap_err();
    assert!(
        err.to_string()
            .contains("switched from the pinned mode `default` to `auto`"),
        "{err}"
    );
    assert!(out.asks.is_empty());
    assert!(messages(&out.events).contains(&"after leaving: reject".to_string()));
}

/// #632: OpenCode reports its mode as a `configOptions` selector. Connor pins it with
/// `session/set_config_option` (the fake starts in `auto`), on a new and a loaded session.
#[tokio::test]
async fn a_config_option_mode_is_pinned_and_asks_work_as_with_modes() {
    let repo = repo("options");
    let out = turn(&repo.root, "options", None, Answer::Give(Decision::Deny)).await;
    out.end.unwrap();
    assert_eq!(out.asks.len(), 1, "{:?}", out.asks);
    assert!(
        messages(&out.events).contains(&"t1=allow t2=reject mode=default".to_string()),
        "{:?}",
        messages(&out.events)
    );
    let out = turn(
        &repo.root,
        "options",
        Some("fake-session"),
        Answer::Give(Decision::Deny),
    )
    .await;
    out.end.unwrap();
    assert!(messages(&out.events).contains(&"t1=allow t2=reject mode=default loaded".to_string()));
}

/// The instance's `model` is selected through the session's model selector; a model the
/// agent does not offer stops the turn before the prompt.
#[tokio::test]
async fn the_instance_model_is_selected_or_refused() {
    let repo = repo("options-model");
    let mut chosen = launch("options-model");
    chosen.model = Some("m2".to_string());
    let out = turn_on(&repo.root, &chosen, None, Answer::Drop, None).await;
    out.end.unwrap();
    assert!(messages(&out.events).contains(&"model=m2".to_string()));
    chosen.model = Some("zz".to_string());
    let out = turn_on(&repo.root, &chosen, None, Answer::Drop, None).await;
    let err = out.end.unwrap_err().to_string();
    assert!(
        err.contains("does not offer model `zz` (it offers m1, m2)"),
        "{err}"
    );
    // No `model`: the first preferred model the agent offers, else the agent's own.
    let mut preferred = launch("options-model");
    preferred.preferred_models = vec!["zz".to_string(), "m2".to_string()];
    let out = turn_on(&repo.root, &preferred, None, Answer::Drop, None).await;
    assert!(messages(&out.events).contains(&"model=m2".to_string()));
    preferred.preferred_models = vec!["zz".to_string()];
    let out = turn_on(&repo.root, &preferred, None, Answer::Drop, None).await;
    assert!(messages(&out.events).contains(&"model=m1".to_string()));
    let mut legacy = launch("full");
    legacy.model = Some("m2".to_string());
    let err = turn_on(&repo.root, &legacy, None, Answer::Drop, None)
        .await
        .end
        .unwrap_err();
    assert!(err.to_string().contains("no model selector"), "{err}");
}

#[tokio::test]
async fn leaving_a_config_option_mode_stops_the_turn_and_denies() {
    let repo = repo("options-leave");
    let out = turn(
        &repo.root,
        "options-leave",
        None,
        Answer::Give(Decision::AllowOnce),
    )
    .await;
    let err = out.end.unwrap_err();
    assert!(
        err.to_string()
            .contains("switched from the pinned mode `default` to `auto`"),
        "{err}"
    );
    assert!(messages(&out.events).contains(&"after leaving: reject".to_string()));
}

#[tokio::test]
async fn a_missing_adapter_is_a_start_error() {
    let repo = repo("missing");
    let scope = CliScope::new(&repo.root, "a").unwrap();
    let mut launch = launch("full");
    launch.argv = vec![repo.root.join("no-such-adapter").display().to_string()];
    let (tx, _rx) = mpsc::unbounded_channel();
    let err = CliTurn {
        launch: &launch,
        scope: &scope,
        resume: None,
        prompt: "go",
        cancel: None,
        quota_root: None,
        mcp: None,
    }
    .run(tx)
    .await
    .unwrap_err();
    assert!(matches!(err, CliError::Start { .. }), "{err}");
}

#[tokio::test]
async fn a_cli_thread_lists_blocked_during_an_ask_and_resumes_its_session() {
    let repo = repo("thread");
    let store = ThreadStore::new(&repo.root);
    let header = ThreadHeader {
        title: None,
        id: "clithread1".to_string(),
        goal: String::new(),
        provider: "cli:fake".to_string(),
        model: "claude-cli".to_string(),
        effort: None,
        created_ms: 1,
        origin: ThreadOrigin::Root,
        worktree: None,
        archived: false,
        orchestrate: false,
        wake_on_child_done: false,
        prompted_by_call: None,
    };
    store
        .create(
            &header,
            &AgentThread::new(header.id.clone(), "a".to_string(), String::new()),
        )
        .unwrap();
    let probe = Probe {
        store,
        states: CliStates::new(&repo.root),
        id: header.id.clone(),
    };
    probe.states.create(&probe.id, "fake").unwrap();
    // The writer lock is held while the turn runs, as `connor chat` does.
    let lock = probe.store.lock(&probe.id).unwrap();
    let out = turn_with(
        &repo.root,
        "full",
        None,
        Answer::Give(Decision::AllowOnce),
        Some(&probe),
    )
    .await;
    out.end.unwrap();
    assert_eq!(out.listed_at_ask, [ThreadRunStatus::Blocked]);
    let kinds: Vec<CliRunState> = out.states.iter().map(|r| r.state).collect();
    assert_eq!(
        kinds,
        [
            CliRunState::Working,
            CliRunState::Blocked,
            CliRunState::Working,
            CliRunState::Idle
        ]
    );
    assert!(out.states.windows(2).all(|w| w[0].seq < w[1].seq));
    assert_eq!(probe.status(), ThreadRunStatus::Idle);
    drop(lock);

    // A new process (a restart) continues the same agent session from the record.
    let record = probe.states.load(&probe.id).unwrap();
    assert_eq!(record.session_id.as_deref(), Some("fake-session"));
    assert_eq!(record.state, CliRunState::Idle);
    let again = turn(
        &repo.root,
        "full",
        record.session_id.as_deref(),
        Answer::Give(Decision::Deny),
    )
    .await;
    assert_eq!(again.end.unwrap().session_id, "fake-session");
    let said = messages(&again.events);
    assert!(!said.iter().any(|m| m.contains("old history")), "{said:?}");
    assert!(
        said.last().unwrap().ends_with("mode=default loaded"),
        "{said:?}"
    );
}

// ---------------------------------------------------------------- one-shot asks (#671)

#[tokio::test]
async fn a_one_shot_ask_runs_in_an_empty_folder_with_every_permission_refused() {
    let text = CliOneShot::new(launch("json")).ask("go").await.unwrap();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    // The write, the command and the read are all refused.
    assert_eq!(value["denied"], "reject reject reject", "{value}");
    // A scratch folder, removed afterwards: no repo files.
    let cwd = PathBuf::from(value["cwd"].as_str().unwrap());
    assert!(
        cwd.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("connor-one-shot-"),
        "{cwd:?}"
    );
    assert!(!cwd.exists(), "{cwd:?}");

    // The client answers structured asks as an API model does: parsed, keys checked.
    let client = CliOneShot::new(launch("json")).client();
    let ask = |required: &'static str| {
        let client = Arc::clone(&client);
        async move {
            StructuredHelpers::ask_json(&JsonAskInput {
                client: &client,
                model: "",
                system: "s",
                user: "u",
                schema: &serde_json::json!({ "required": [required] }),
                max_tokens: 100,
            })
            .await
        }
    };
    assert_eq!(
        ask("findings").await.unwrap()["findings"],
        serde_json::json!([])
    );
    let err = ask("missing").await.unwrap_err();
    assert!(err.to_string().contains("missing required keys"), "{err}");
}

#[tokio::test]
async fn a_one_shot_ask_that_does_not_end_in_time_is_an_error() {
    let started = std::time::Instant::now();
    let err = CliOneShot::new(launch("hang"))
        .with_timeout(std::time::Duration::from_secs(2))
        .ask("go")
        .await
        .unwrap_err();
    assert!(err.to_string().contains("no answer from cli:fake"), "{err}");
    assert!(started.elapsed() < std::time::Duration::from_secs(30));
}
