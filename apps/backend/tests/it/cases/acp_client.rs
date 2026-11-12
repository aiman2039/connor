#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test assertions and fixtures may panic"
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
    CliLaunch, CliQuotas, InstanceDriver, JsonAskInput, ModelPool, StopReason as LlmStop,
    StructuredHelpers,
};
use connor_backend::routes::{AccessGate, RouteHelpers, SharedState};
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
    let scope = CliScope::new(root, "a").unwrap();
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

/// #671 acceptance: `/review`, `/init`, `/bisect` and Refresh stale run on a CLI
/// instance with no API model.
#[test]
fn structured_asks_run_on_a_cli_instance_without_an_api_key() {
    if std::env::var(SERVE_ENV).is_ok() {
        return;
    }
    let dir = connor_backend::scope::TestRepo::new("acp-one-shot-cfg").canonical();
    let folder = dir.join("claude-one-shot");
    std::fs::create_dir_all(&folder).unwrap();
    let providers = serde_json::json!({
        "instances": { "oneshot": fake_instance(&folder, "json") }
    });
    run_child(&dir, "one_shot_inner", &providers, &[]);
}

#[tokio::test]
async fn one_shot_inner() {
    if std::env::var(SERVE_ENV).is_err() {
        return;
    }
    let repo = repo("one-shot");
    let root = &repo.root;
    std::fs::write(root.join(".connor.jsonc"), "{}").unwrap();
    std::fs::write(root.join(".gitignore"), ".connor-state/\n").unwrap();
    std::fs::write(
        root.join("a/.connor.jsonc"),
        r#"{ "title": "A", "oneLiner": "old a", "status": "approved", "factsHash": "edges:0:000000000000 files:0:000000000000 items:? deps:0:000000000000" }"#,
    )
    .unwrap();
    std::fs::write(
        root.join("a/.connor.md"),
        "# A\n\nOld.\n\n```connor\ncomponent a\n```\n",
    )
    .unwrap();
    std::fs::write(root.join("a/f.txt"), "one\n").unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "t@t"],
        &["config", "user.name", "t"],
        &["config", "commit.gpgsign", "false"],
        &["add", "-A"],
        &["commit", "-qm", "base"],
    ] {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }
    std::fs::write(root.join("a/f.txt"), "one\ntwo\n").unwrap();
    let state = SharedState::new(root.clone(), Err("no API model".to_string()));
    let (status, created) = call(
        &state,
        "POST",
        "/api/agent/threads",
        Some(serde_json::json!({
            "scope": "a", "goal": "g", "provider": "cli:oneshot", "worktree": false
        })),
    )
    .await;
    assert!(status.is_success(), "{status} {created}");
    let id = created["id"].as_str().unwrap().to_string();

    let (status, review) = call(
        &state,
        "POST",
        &format!("/api/agent/threads/{id}/review"),
        Some(serde_json::json!({ "base": "HEAD" })),
    )
    .await;
    assert!(status.is_success(), "/review: {status} {review}");
    assert_eq!(review["findings"], serde_json::json!([]), "{review}");

    let (status, init) = call(
        &state,
        "POST",
        "/api/init",
        Some(serde_json::json!({ "thread": id })),
    )
    .await;
    assert!(status.is_success(), "/init: {status} {init}");
    assert_eq!(init["kind"], "proposal", "{init}");

    let (status, queue) = call(
        &state,
        "POST",
        &format!("/api/agent/threads/{id}/queue/items"),
        Some(serde_json::json!({ "request": "tidy" })),
    )
    .await;
    assert!(status.is_success(), "/bisect: {status} {queue}");
    assert_eq!(queue["lastReply"], "Plan ready", "{queue}");

    // Refresh stale: the CLI instance as the chosen model; without one there is none.
    let (status, _) = call(
        &state,
        "POST",
        "/api/graph/refresh",
        Some(serde_json::json!({ "components": ["a"] })),
    )
    .await;
    assert_eq!(status.as_u16(), 400);
    let (status, refreshed) = call(
        &state,
        "POST",
        "/api/graph/refresh",
        Some(serde_json::json!({
            "components": ["a"],
            "model": { "provider": "cli:oneshot", "model": "claude-cli" }
        })),
    )
    .await;
    assert!(status.is_success(), "refresh: {status} {refreshed}");
    assert_eq!(
        refreshed["refreshed"],
        serde_json::json!(["a"]),
        "{refreshed}"
    );
}

// ---------------------------------------------------------------- `connor serve`

/// Set (with `CONNOR_PROVIDERS`) when this binary runs [`serve_inner`] as a child.
const SERVE_ENV: &str = "CONNOR_SERVE_CLI_TEST";

/// Runs [`serve_inner`] in a child process: the providers file comes from the
/// environment, which a test may not change in its own process.
#[test]
fn serve_runs_a_cli_thread_with_a_live_ask_and_resumes_it() {
    if std::env::var(SERVE_ENV).is_ok() {
        return;
    }
    let dir = connor_backend::scope::TestRepo::new("acp-serve-cfg").canonical();
    let config = dir.join("claude-config");
    std::fs::create_dir_all(&config).unwrap();
    let echo_config = dir.join("echo-config");
    std::fs::create_dir_all(&echo_config).unwrap();
    let providers = serde_json::json!({
        "instances": {
            "fake": {
                "driver": "claude-cli",
                "displayName": "Fake CLI",
                "command": [fake_adapter(&dir).display().to_string()],
                "env": {
                    "CLAUDE_CONFIG_DIR": config.display().to_string(),
                    "CLAUDE_CODE_EXECUTABLE": "/bin/false",
                    SCENARIO_ENV: "full"
                }
            },
            "echo": {
                "driver": "claude-cli",
                "displayName": "Echo CLI",
                "command": [fake_adapter(&dir).display().to_string()],
                "env": {
                    "CLAUDE_CONFIG_DIR": echo_config.display().to_string(),
                    "CLAUDE_CODE_EXECUTABLE": "/bin/false",
                    SCENARIO_ENV: "echo"
                }
            }
        }
    });
    run_child(&dir, "serve_inner", &providers, &[]);
}

/// Runs the test `inner` of this binary in a child process with `providers` as the
/// providers file and `env` added.
fn run_child(dir: &Path, inner: &str, providers: &serde_json::Value, env: &[(&str, &str)]) {
    let file = dir.join("providers.jsonc");
    std::fs::write(&file, providers.to_string()).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            // The test's full name: this file is the module `cases::acp_client` of the binary.
            format!("cases::acp_client::{inner}").as_str(),
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(SERVE_ENV, "1")
        .env("CONNOR_PROVIDERS", &file)
        .envs(env.iter().copied())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains(&format!("{inner} ... ok")));
}

/// A fake adapter in `dir`: answers `--version` with a supported version and otherwise
/// runs [`fake_acp_agent`] of this binary.
fn fake_adapter(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let exe = std::env::current_exe().unwrap();
    let path = dir.join("fake-claude-agent-acp");
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 0.104.1; exit 0; fi\nexec '{}' cases::acp_client::fake_acp_agent --exact --nocapture --quiet \"$@\"\n",
        exe.display()
    );
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// A fake Claude CLI instance on its own account folder, serving `scenario`.
fn fake_instance(folder: &Path, scenario: &str) -> serde_json::Value {
    serde_json::json!({
        "driver": "claude-cli",
        "command": [fake_adapter(folder.parent().unwrap()).display().to_string()],
        "env": {
            "CLAUDE_CONFIG_DIR": folder.display().to_string(),
            "CLAUDE_CODE_EXECUTABLE": "/bin/false",
            SCENARIO_ENV: scenario
        }
    })
}

/// #513 acceptance: two Claude CLI instances on different `CLAUDE_CONFIG_DIR` folders run
/// threads side by side, each under its own account; a missing or signed-out instance is
/// unavailable (or its thread fails) with the reason and leaves the other threads alone;
/// env and `/login` API keys work as before with CLI instances configured.
#[test]
fn cli_accounts_run_side_by_side_and_a_broken_one_stays_apart() {
    if std::env::var(SERVE_ENV).is_ok() {
        return;
    }
    let dir = connor_backend::scope::TestRepo::new("acp-accounts-cfg").canonical();
    let folder = |name: &str| {
        let path = dir.join(name);
        std::fs::create_dir_all(&path).unwrap();
        path
    };
    let mut no_adapter = fake_instance(&folder("claude-noadapter"), "full");
    no_adapter["command"] = serde_json::json!([dir.join("no-such-adapter").display().to_string()]);
    let providers = serde_json::json!({
        "instances": {
            "work": fake_instance(&folder("claude-work"), "whoami"),
            "home": fake_instance(&folder("claude-home"), "whoami"),
            "gone": fake_instance(&dir.join("never-signed-in"), "full"),
            "noadapter": no_adapter,
            "signedout": fake_instance(&folder("claude-out"), "signedout"),
            "codex": { "driver": "codex-cli", "command": ["/bin/false"],
                       "env": { "CODEX_HOME": folder("codex-out").display().to_string() } }
        }
    });
    run_child(
        &dir,
        "accounts_inner",
        &providers,
        &[
            ("OPENROUTER_API_KEY", "env-key-for-the-test"),
            ("OPENAI_API_KEY", ""),
            ("CONNOR_REPLAY", ""),
        ],
    );
}

#[tokio::test]
async fn accounts_inner() {
    if std::env::var(SERVE_ENV).is_err() {
        return;
    }
    let repo = repo("accounts");
    // The pool reads env keys as `connor serve` does.
    let state = SharedState::with_models(
        repo.root.clone(),
        Err("no default model".to_string()),
        ModelPool::from_env("high"),
    );
    let create = |provider: String, scope: &'static str| {
        let state = Arc::clone(&state);
        async move {
            let body = serde_json::json!({
                "scope": scope, "goal": "g", "provider": provider, "worktree": false
            });
            call(&state, "POST", "/api/agent/threads", Some(body)).await
        }
    };
    let start = |id: String, body: serde_json::Value| {
        let state = Arc::clone(&state);
        async move {
            let uri = format!("/api/agent/threads/{id}/start");
            call(&state, "POST", &uri, Some(body)).await
        }
    };

    // Status: each broken instance is unavailable with its reason, and no thread starts
    // on it; the accounts are available.
    let (_, models) = call(&state, "GET", "/api/agent/models", None).await;
    let status = |id: &str| {
        models["instances"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == id)
            .unwrap_or_else(|| panic!("no {id} in {models}"))
            .clone()
    };
    for id in ["work", "home", "signedout"] {
        assert_eq!(status(id)["available"], true, "{}", status(id));
    }
    for (id, reason) in [
        ("gone", "does not exist: sign in first"),
        ("noadapter", "the ACP adapter is not installed"),
        ("codex", "not signed in: run `CODEX_HOME="),
    ] {
        let row = status(id);
        assert_eq!(row["available"], false, "{row}");
        assert!(row["reason"].as_str().unwrap().contains(reason), "{row}");
        let (code, err) = create(format!("cli:{id}"), "a").await;
        assert_eq!(code.as_u16(), 400, "{err}");
        assert!(err.to_string().contains(reason), "{err}");
    }

    // Two accounts side by side: both runs wait on an ask at the same time.
    let mut ids = Vec::new();
    for provider in ["cli:work", "cli:home"] {
        let (code, created) = create(provider.to_string(), "a").await;
        assert!(code.is_success(), "{code} {created}");
        ids.push(created["id"].as_str().unwrap().to_string());
    }
    for id in &ids {
        let (code, _) = start(
            id.clone(),
            serde_json::json!({ "message": { "text": "go" } }),
        )
        .await;
        assert_eq!(code.as_u16(), 202);
    }
    for id in &ids {
        wait_view(&state, id, |v| !v["pending"].is_null()).await;
    }
    for id in &ids {
        assert_eq!(list_status(&state, id).await, "blocked");
    }

    // A signed-out instance fails its own thread with the reason; the two waiting runs
    // are not touched.
    let (code, created) = create("cli:signedout".to_string(), "a").await;
    assert!(code.is_success(), "{code} {created}");
    let out = created["id"].as_str().unwrap().to_string();
    let (code, err) = call(
        &state,
        "POST",
        &format!("/api/agent/threads/{out}/messages"),
        Some(serde_json::json!({ "text": "go" })),
    )
    .await;
    assert!(!code.is_success(), "{code} {err}");
    assert!(err.to_string().contains("uthentication required"), "{err}");
    assert_eq!(list_status(&state, &out).await, "error");
    for id in &ids {
        assert_eq!(list_status(&state, id).await, "blocked");
    }

    // Each run names the account folder its adapter ran on.
    for id in &ids {
        let body = serde_json::json!({ "decision": { "decision": "deny" } });
        let (code, _) = start(id.clone(), body).await;
        assert_eq!(code.as_u16(), 202);
    }
    for (id, own, other) in [
        (&ids[0], "claude-work", "claude-home"),
        (&ids[1], "claude-home", "claude-work"),
    ] {
        let view = wait_view(&state, id, |v| v["running"] == false).await;
        let text = view.to_string();
        assert!(text.contains(&format!("{own} w1=reject")), "{text}");
        assert!(!text.contains(other), "{text}");
    }

    // Env and `/login` keys work as before with CLI instances configured.
    let api = |view: &serde_json::Value, name: &str| {
        view["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["provider"] == name)
            .unwrap()
            .clone()
    };
    let (_, providers) = call(&state, "GET", "/api/agent/providers", None).await;
    let openrouter = api(&providers, "openrouter");
    assert_eq!(
        (&openrouter["envKey"], &openrouter["available"]),
        (&serde_json::json!(true), &serde_json::json!(true)),
        "{providers}"
    );
    assert_eq!(api(&providers, "openai")["available"], false, "{providers}");
    let (code, view) = call(
        &state,
        "POST",
        "/api/agent/providers/openai/key",
        Some(serde_json::json!({ "key": "sk-login-key-for-the-test" })),
    )
    .await;
    assert!(code.is_success(), "{code} {view}");
    let openai = api(&view, "openai");
    assert_eq!(
        (&openai["sessionKey"], &openai["available"]),
        (&serde_json::json!(true), &serde_json::json!(true)),
        "{view}"
    );
    for provider in ["openrouter", "openai"] {
        let (code, created) = create(provider.to_string(), ".").await;
        assert!(code.is_success(), "{provider}: {code} {created}");
        assert_eq!(created["provider"], provider);
    }
}

#[tokio::test]
async fn serve_inner() {
    if std::env::var(SERVE_ENV).is_err() {
        return;
    }
    let repo = repo("serve");
    let state = SharedState::new(repo.root.clone(), Err("no API model".to_string()));
    let (status, created) = call(
        &state,
        "POST",
        "/api/agent/threads",
        Some(serde_json::json!({ "scope": "a", "goal": "", "provider": "cli:fake" })),
    )
    .await;
    assert!(status.is_success(), "{status} {created}");
    let id = created["id"].as_str().unwrap().to_string();
    assert_eq!(created["provider"], "cli:fake");
    let start = |body: serde_json::Value| {
        let state = Arc::clone(&state);
        let uri = format!("/api/agent/threads/{id}/start");
        async move { call(&state, "POST", &uri, Some(body)).await }
    };
    let (status, _) = start(serde_json::json!({ "message": { "text": "go" } })).await;
    assert_eq!(status.as_u16(), 202);

    // The write outside the scope waits inside the run: the view shows it as pending and
    // the thread lists say blocked.
    let view = wait_view(&state, &id, |v| !v["pending"].is_null()).await;
    assert_eq!(view["pending"]["kind"], "write", "{view}");
    assert_eq!(view["running"], true);
    assert_eq!(list_status(&state, &id).await, "blocked");
    let (status, _) = start(serde_json::json!({ "decision": { "decision": "allow_once" } })).await;
    assert_eq!(status.as_u16(), 202);
    let view = wait_view(&state, &id, |v| v["running"] == false).await;
    let text = view.to_string();
    assert!(text.contains("t1=allow t2=allow mode=default"), "{text}");
    assert_eq!(list_status(&state, &id).await, "done");

    // The next message continues the agent's session; `/decision` answers and waits.
    let (status, _) = start(serde_json::json!({ "message": { "text": "again" } })).await;
    assert_eq!(status.as_u16(), 202);
    wait_view(&state, &id, |v| !v["pending"].is_null()).await;
    let (status, done) = call(
        &state,
        "POST",
        &format!("/api/agent/threads/{id}/decision"),
        Some(serde_json::json!({ "decision": "deny" })),
    )
    .await;
    assert!(status.is_success(), "{status} {done}");
    let view = wait_view(&state, &id, |v| v["running"] == false).await;
    assert!(
        view.to_string()
            .contains("t1=allow t2=reject mode=default loaded"),
        "{view}"
    );
    // Connor's own `!cmd` does not run on a CLI thread.
    let (status, _) = start(serde_json::json!({ "command": { "argv": ["ls"] } })).await;
    assert_eq!(status.as_u16(), 400);

    // A thread with history moves to another instance: a notice says what goes over,
    // and the new session's first prompt carries the handoff (#544).
    let (status, moved) = call(
        &state,
        "POST",
        &format!("/api/agent/threads/{id}/model"),
        Some(serde_json::json!({ "provider": "cli:echo", "model": "" })),
    )
    .await;
    assert!(status.is_success(), "{status} {moved}");
    assert!(
        moved["transcript"]
            .to_string()
            .contains("Moved from cli:fake/claude-cli to cli:echo/claude-cli"),
        "{moved}"
    );
    let record = CliStates::new(&repo.root).load(&id).unwrap();
    assert_eq!(
        (record.instance.as_str(), record.session_id),
        ("echo", None)
    );
    let (status, _) = start(serde_json::json!({ "message": { "text": "next step" } })).await;
    assert_eq!(status.as_u16(), 202);
    let view = wait_view(&state, &id, |v| v["running"] == false).await;
    let text = view.to_string();
    assert!(
        text.contains("echo: [handoff] This conversation moved here from cli:fake/claude-cli"),
        "{text}"
    );
    assert!(text.contains("User: again"), "{text}");
    assert!(text.contains("next step"), "{text}");
    assert!(
        text.contains("Moved from cli:fake"),
        "the notice is in the thread: {text}"
    );
    // The seed goes once: the next message is only the message.
    let (status, _) = start(serde_json::json!({ "message": { "text": "third" } })).await;
    assert_eq!(status.as_u16(), 202);
    let view = wait_view(&state, &id, |v| v["running"] == false).await;
    assert!(view.to_string().contains("echo: third"), "{view}");
}

/// #670: a CLI thread's `delegate` over the per-turn MCP server. The child is a CLI thread
/// under the caller; its approval shows in the thread list (Fleet) while the call waits,
/// and the caller gets the child's result after the user answers.
#[test]
fn serve_gives_a_cli_turn_delegate_over_mcp_and_the_call_waits_for_the_childs_approval() {
    if std::env::var(SERVE_ENV).is_ok() {
        return;
    }
    let dir = connor_backend::scope::TestRepo::new("acp-delegate-cfg").canonical();
    let config = dir.join("claude-config");
    std::fs::create_dir_all(&config).unwrap();
    let providers =
        serde_json::json!({ "instances": { "fake": fake_instance(&config, "delegate") } });
    run_child(&dir, "delegate_inner", &providers, &[]);
}

#[tokio::test]
async fn delegate_inner() {
    if std::env::var(SERVE_ENV).is_err() {
        return;
    }
    let repo = repo("delegate");
    for dir in ["a", "a/c"] {
        std::fs::create_dir_all(repo.root.join(dir)).unwrap();
        std::fs::write(repo.root.join(dir).join(".connor.jsonc"), "{}").unwrap();
    }
    let state = SharedState::new(repo.root.clone(), Err("no API model".to_string()));
    let (status, created) = call(
        &state,
        "POST",
        "/api/agent/threads",
        Some(serde_json::json!({ "scope": "a", "goal": "", "provider": "cli:fake" })),
    )
    .await;
    assert!(status.is_success(), "{status} {created}");
    let id = created["id"].as_str().unwrap().to_string();
    let (status, _) = call(
        &state,
        "POST",
        &format!("/api/agent/threads/{id}/start"),
        Some(serde_json::json!({ "message": { "text": "delegate it" } })),
    )
    .await;
    assert_eq!(status.as_u16(), 202);

    // The child asks; it is listed blocked under the caller while the call waits.
    let mut child = None;
    for _ in 0..600 {
        let (_, rows) = call(&state, "GET", "/api/agent/threads", None).await;
        child = rows.as_array().unwrap().iter().find_map(|r| {
            (r["parent"] == id.as_str() && r["status"] == "blocked")
                .then(|| r["id"].as_str().unwrap().to_string())
        });
        if child.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let child = child.expect("the delegated child did not ask");
    let view = wait_view(&state, &child, |v| !v["pending"].is_null()).await;
    assert_eq!(view["pending"]["kind"], "write", "{view}");
    assert_eq!(view["scope"], "a/c", "{view}");
    let (_, parent) = call(&state, "GET", &format!("/api/agent/threads/{id}"), None).await;
    assert_eq!(parent["running"], true, "the caller waits: {parent}");
    let (_, attention) = call(&state, "GET", "/api/agent/attention", None).await;
    assert!(attention.to_string().contains(&child), "{attention}");

    let (status, _) = call(
        &state,
        "POST",
        &format!("/api/agent/threads/{child}/start"),
        Some(serde_json::json!({ "decision": { "decision": "allow_once" } })),
    )
    .await;
    assert_eq!(status.as_u16(), 202);
    let view = wait_view(&state, &id, |v| v["running"] == false).await;
    let text = view.to_string();
    assert!(
        text.contains("tools=delegate,propose_plan,todo error=false"),
        "{text}"
    );
    assert!(text.contains("child wrote=allow"), "{text}");
    assert!(
        text.contains(&format!("[delegated] thread `{child}` on `a/c`: done")),
        "{text}"
    );
}

/// #783: a lead on a CLI instance gets the lead tools over its turn's MCP server. Its CLI
/// child's request goes to the user (the thread list, attention), never to the lead; the
/// user's CLI run cap (here 1) refuses a second CLI child.
#[test]
fn serve_gives_a_cli_lead_the_lead_tools_and_caps_its_cli_runs() {
    if std::env::var(SERVE_ENV).is_ok() {
        return;
    }
    let dir = connor_backend::scope::TestRepo::new("acp-lead-cfg").canonical();
    let config = dir.join("claude-config");
    std::fs::create_dir_all(&config).unwrap();
    let providers = serde_json::json!({ "instances": { "fake": fake_instance(&config, "lead") } });
    run_child(
        &dir,
        "cli_lead_inner",
        &providers,
        &[("CONNOR_THREADS_CLI_RUNS", "1")],
    );
}

#[tokio::test]
async fn cli_lead_inner() {
    if std::env::var(SERVE_ENV).is_err() {
        return;
    }
    let repo = repo("lead");
    for dir in ["a", "a/c", "a/d"] {
        std::fs::create_dir_all(repo.root.join(dir)).unwrap();
        std::fs::write(repo.root.join(dir).join(".connor.jsonc"), "{}").unwrap();
    }
    let state = SharedState::new(repo.root.clone(), Err("no API model".to_string()));
    let (status, created) = call(
        &state,
        "POST",
        "/api/agent/threads",
        Some(serde_json::json!({ "scope": "a", "goal": "", "provider": "cli:fake", "orchestrate": true })),
    )
    .await;
    assert!(status.is_success(), "{status} {created}");
    let id = created["id"].as_str().unwrap().to_string();
    let (status, _) = call(
        &state,
        "POST",
        &format!("/api/agent/threads/{id}/start"),
        Some(serde_json::json!({ "message": { "text": "lead it" } })),
    )
    .await;
    assert_eq!(status.as_u16(), 202);

    // The lead's wait ends when the child asks; the child stays blocked for the user.
    let view = wait_view(&state, &id, |v| {
        v["running"] == false && v.to_string().contains("wait=")
    })
    .await;
    let text = view.to_string();
    assert!(
        text.contains("tools=delegate,propose_plan,todo,spawn_thread,list_threads,read_thread,wait_threads,prompt_thread,thread_options"),
        "{text}"
    );
    for word in ["approve", "deny", "grant"] {
        assert!(!text.contains(&format!("_{word}")), "{text}");
    }
    assert!(text.contains("first=error=false started thread"), "{text}");
    assert!(
        text.contains("second=error=true CLI run cap reached: your threads on CLI instances ran 1 times, the user's cap is 1"),
        "{text}"
    );
    assert!(text.contains("wait=error=false wait ended"), "{text}");
    assert!(text.contains("blocked"), "{text}");
    let (_, rows) = call(&state, "GET", "/api/agent/threads", None).await;
    let child = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["parent"] == id.as_str())
        .map(|r| r["id"].as_str().unwrap().to_string())
        .expect("the lead's child is listed under it");
    let view = wait_view(&state, &child, |v| !v["pending"].is_null()).await;
    assert_eq!(view["pending"]["kind"], "write", "{view}");
    assert_eq!(view["scope"], "a/c", "{view}");
    let (_, attention) = call(&state, "GET", "/api/agent/attention", None).await;
    assert!(attention.to_string().contains(&child), "{attention}");

    // The user answers the child; the lead had no way to.
    let (status, _) = call(
        &state,
        "POST",
        &format!("/api/agent/threads/{child}/start"),
        Some(serde_json::json!({ "decision": { "decision": "allow_once" } })),
    )
    .await;
    assert_eq!(status.as_u16(), 202);
    let view = wait_view(&state, &child, |v| {
        v["running"] == false && v.to_string().contains("child wrote=")
    })
    .await;
    assert!(view.to_string().contains("child wrote=allow"), "{view}");
}

async fn wait_view(
    state: &Arc<SharedState>,
    id: &str,
    done: impl Fn(&serde_json::Value) -> bool,
) -> serde_json::Value {
    for _ in 0..600 {
        let (_, view) = call(state, "GET", &format!("/api/agent/threads/{id}"), None).await;
        if done(&view) {
            return view;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the thread view did not change");
}

async fn list_status(state: &Arc<SharedState>, id: &str) -> String {
    let (_, rows) = call(state, "GET", "/api/agent/threads", None).await;
    let row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == id || r["header"]["id"] == id)
        .unwrap();
    row["status"].as_str().unwrap().to_string()
}

async fn call(
    state: &Arc<SharedState>,
    method: &str,
    uri: &str,
    body: Option<serde_json::Value>,
) -> (axum::http::StatusCode, serde_json::Value) {
    use tower::ServiceExt as _;
    let mut request = axum::http::Request::builder().method(method).uri(uri);
    let body = match body {
        Some(value) => {
            request = request.header("content-type", "application/json");
            axum::body::Body::from(value.to_string())
        }
        None => axum::body::Body::empty(),
    };
    let response = RouteHelpers::build_router(Arc::clone(state), AccessGate::disabled())
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

/// #669: `model.provider` (`CONNOR_PROVIDER`) naming a CLI instance makes it the default
/// of new threads, its quota windows show after a turn (n/a before), and an unknown
/// instance is a clear error, never another account.
#[test]
fn a_cli_instance_as_default_provider_and_its_quota() {
    if std::env::var(SERVE_ENV).is_ok() {
        return;
    }
    let dir = connor_backend::scope::TestRepo::new("acp-default-cfg").canonical();
    let folder = dir.join("claude-quota");
    std::fs::create_dir_all(&folder).unwrap();
    let providers = serde_json::json!({
        "instances": { "quota": fake_instance(&folder, "quota") }
    });
    let env = [("CONNOR_REPLAY", ""), ("CONNOR_MODEL", "")];
    run_child(
        &dir,
        "default_cli_inner",
        &providers,
        &[env[0], env[1], ("CONNOR_PROVIDER", "cli:quota")],
    );
    run_child(
        &dir,
        "unknown_default_inner",
        &providers,
        &[env[0], env[1], ("CONNOR_PROVIDER", "cli:nope")],
    );
}

#[tokio::test]
async fn default_cli_inner() {
    if std::env::var(SERVE_ENV).is_err() {
        return;
    }
    let repo = repo("default-cli");
    let state = SharedState::with_models(
        repo.root.clone(),
        Err("no default model".to_string()),
        ModelPool::from_env("high"),
    );
    let (_, models) = call(&state, "GET", "/api/agent/models", None).await;
    assert_eq!(models["defaultProvider"], "cli:quota", "{models}");
    let row = &models["instances"][0];
    assert_eq!(
        row["quota"],
        serde_json::json!({ "fiveHour": null, "weekly": null, "windows": {} }),
        "n/a: {row}"
    );

    let body = serde_json::json!({ "scope": "a", "goal": "g", "worktree": false });
    let (code, created) = call(&state, "POST", "/api/agent/threads", Some(body)).await;
    assert!(code.is_success(), "{code} {created}");
    assert_eq!(created["provider"], "cli:quota", "{created}");
    let id = created["id"].as_str().unwrap();
    let (code, ran) = call(
        &state,
        "POST",
        &format!("/api/agent/threads/{id}/messages"),
        Some(serde_json::json!({ "text": "go" })),
    )
    .await;
    assert!(code.is_success(), "{code} {ran}");

    let (_, models) = call(&state, "GET", "/api/agent/models", None).await;
    let quota = &models["instances"][0]["quota"];
    assert_eq!(quota["fiveHour"]["utilization"], 0.9, "{quota}");
    assert_eq!(quota["fiveHour"]["status"], "allowed_warning", "{quota}");
    assert!(quota["weekly"].is_null(), "not reported, so n/a: {quota}");
    let (_, providers) = call(&state, "GET", "/api/agent/providers", None).await;
    assert_eq!(
        providers["cliQuota"]["quota"]["fiveHour"]["kind"], "five_hour",
        "{providers}"
    );
    let (_, usage) = call(&state, "GET", "/api/usage", None).await;
    let cli = usage["threads"]["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["instance"] == "cli:quota")
        .unwrap_or_else(|| panic!("{usage}"));
    assert_eq!(cli["quota"]["fiveHour"]["utilization"], 0.9, "{cli}");
}

#[tokio::test]
async fn unknown_default_inner() {
    if std::env::var(SERVE_ENV).is_err() {
        return;
    }
    let repo = repo("default-unknown");
    let state = SharedState::with_models(
        repo.root.clone(),
        Err("no default model".to_string()),
        ModelPool::from_env("high"),
    );
    let (_, models) = call(&state, "GET", "/api/agent/models", None).await;
    let reason = models["defaultError"].as_str().unwrap_or_default();
    assert!(
        reason.contains("model.provider `cli:nope`: no CLI instance `nope`"),
        "{models}"
    );
    let body = serde_json::json!({ "scope": "a", "goal": "g", "worktree": false });
    let (code, err) = call(&state, "POST", "/api/agent/threads", Some(body)).await;
    assert!(!code.is_success(), "{code} {err}");
    assert!(err.to_string().contains("no CLI instance `nope`"), "{err}");
    let body = serde_json::json!({ "scope": "a", "goal": "g", "worktree": false,
                                   "provider": "cli:quota" });
    let (code, created) = call(&state, "POST", "/api/agent/threads", Some(body)).await;
    assert!(
        code.is_success(),
        "an explicit choice still works: {code} {created}"
    );
}

/// #732: an ACP adapter gets its own provider's key and no other key: not another
/// provider's, not a `keyEnv` key of the providers file, not Connor's token. Runs in a
/// child process, which has the keys in its real environment.
#[test]
fn an_adapter_gets_only_its_own_providers_key() {
    if std::env::var(SERVE_ENV).is_ok() {
        return;
    }
    let dir = connor_backend::scope::TestRepo::new("acp-keys-cfg").canonical();
    let providers = serde_json::json!({
        "instances": {
            "work": { "driver": "openrouter-api", "keyEnv": "OPENROUTER_WORK_KEY" }
        }
    });
    run_child(
        &dir,
        "adapter_keys_inner",
        &providers,
        &[
            ("ANTHROPIC_API_KEY", "anthropic-k"),
            ("OPENAI_API_KEY", "openai-k"),
            ("OPENROUTER_API_KEY", "openrouter-k"),
            ("OPENROUTER_WORK_KEY", "work-k"),
            ("CONNOR_TOKEN", "token-k"),
        ],
    );
}

#[tokio::test]
async fn adapter_keys_inner() {
    if std::env::var(SERVE_ENV).is_err() {
        return;
    }
    // As `connor serve` and the CLI do before any child starts.
    connor_backend::llm::ProviderKeys::protect();
    assert_eq!(std::env::var("OPENROUTER_WORK_KEY").unwrap(), "work-k");
    let repo = repo("keys");
    let said = |out: &Outcome| messages(&out.events).last().cloned().unwrap_or_default();
    let claude = turn(&repo.root, "keys", None, Answer::Drop).await;
    assert!(claude.end.is_ok(), "{:?}", claude.end.err());
    assert_eq!(
        said(&claude),
        "ANTHROPIC_API_KEY=anthropic-k OPENAI_API_KEY=- OPENROUTER_API_KEY=- OPENROUTER_WORK_KEY=- CONNOR_TOKEN=-"
    );
    let mut codex = launch("keys");
    codex.driver = InstanceDriver::CodexCli;
    let codex = turn_on(&repo.root, &codex, None, Answer::Drop, None).await;
    assert_eq!(
        said(&codex),
        "ANTHROPIC_API_KEY=- OPENAI_API_KEY=openai-k OPENROUTER_API_KEY=- OPENROUTER_WORK_KEY=- CONNOR_TOKEN=-"
    );
}
