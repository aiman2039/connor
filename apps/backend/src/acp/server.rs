//! The ACP agent: request handlers and the session table.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::schema::v1::{
    AgentCapabilities, CancelNotification, Implementation, InitializeRequest, InitializeResponse,
    LoadSessionRequest, LoadSessionResponse, NewSessionRequest, NewSessionResponse,
    PromptCapabilities, PromptRequest, SessionId, SessionNotification,
    SetSessionConfigOptionRequest, SetSessionConfigOptionResponse,
};
use agent_client_protocol::{Agent, Client, ConnectTo, ConnectionTo, Error, Stdio};
use serde_json::json;

use super::events::EventMapper;
use super::models::{MODEL_OPTION, SessionModels};
use super::session::{PromptRun, SessionHelpers, SessionSlot, SessionState};
use crate::config::HarnessConfig;
use crate::llm::{LlmError, ModelClient, ModelSettings};

/// What the agent needs to run threads.
pub struct AcpServerInput {
    /// The CLI instance new sessions start on (`model.provider` = `cli:<id>`).
    pub instance: Option<String>,
    /// The model client. Without one, only CLI instances run; with neither, the error is
    /// reported to the editor on `session/new`.
    pub client: Result<ModelClient, LlmError>,
    pub settings: ModelSettings,
    /// Model calls per prompt before the turn stops with `max_turn_requests`.
    pub max_steps: usize,
    /// Compact older turns once a model call used more tokens than this (0 = never).
    pub compact_at_tokens: u64,
}

/// Connor as an ACP agent. Clone it to serve more than one connection.
#[derive(Clone)]
pub struct AcpServer {
    shared: Arc<Shared>,
}

pub(super) struct Shared {
    pub instance: Option<String>,
    client: Result<ModelClient, String>,
    pub settings: ModelSettings,
    pub config: HarnessConfig,
    pub max_steps: usize,
    pub compact_at_tokens: u64,
    sessions: Mutex<HashMap<String, Arc<SessionSlot>>>,
}

impl AcpServer {
    pub fn new(input: AcpServerInput) -> Self {
        let AcpServerInput {
            instance,
            client,
            settings,
            max_steps,
            compact_at_tokens,
        } = input;
        Self {
            shared: Arc::new(Shared {
                instance,
                client: client.map_err(|err| err.to_string()),
                settings,
                config: HarnessConfig::default(),
                max_steps,
                compact_at_tokens,
                sessions: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// Logs to stderr (`RUST_LOG`, default `info`): stdout carries JSON-RPC only.
    pub fn init_stderr_logging() {
        let _ = tracing_subscriber::fmt()
            .with_writer(std::io::stderr)
            .with_ansi(false)
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
            )
            .try_init();
    }

    /// Serves one client on stdin/stdout until it closes the connection.
    pub async fn serve_stdio(self) -> Result<(), Error> {
        tracing::info!("connor acp: {}", self.shared.settings.label());
        self.agent().connect_to(Stdio::new()).await
    }

    /// The agent side of a connection; connect it to any transport (stdio, or an
    /// in-memory client in tests).
    pub fn agent(self) -> impl ConnectTo<Client> {
        let on_new = self.shared.clone();
        let on_load = self.shared.clone();
        let on_prompt = self.shared.clone();
        let on_option = self.shared.clone();
        let on_cancel = self.shared;
        Agent
            .builder()
            .name("connor")
            .on_receive_request(
                async |request: InitializeRequest, responder, _cx| {
                    responder.respond(Handlers::initialize(&request))
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: NewSessionRequest, responder, _cx| {
                    responder.respond_with_result(Handlers::new_session(&on_new, &request))
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: LoadSessionRequest, responder, cx| {
                    responder.respond_with_result(Handlers::load_session(&on_load, &request, &cx))
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: SetSessionConfigOptionRequest, responder, cx| {
                    responder.respond_with_result(Handlers::set_option(&on_option, &request, &cx))
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: PromptRequest, responder, cx: ConnectionTo<Client>| {
                    let shared = on_prompt.clone();
                    let task_cx = cx.clone();
                    // Read here, in message order: a cancel that comes next ends this prompt.
                    let slot = shared
                        .slot(&request.session_id)
                        .map(|slot| (slot.cancels(), slot));
                    // The turn waits for permission answers: run it outside the dispatch loop.
                    cx.spawn(async move {
                        let result = match slot {
                            Ok((cancels, slot)) => {
                                let run = PromptRun {
                                    shared: &shared,
                                    slot: &slot,
                                    cx: task_cx,
                                    session_id: request.session_id.clone(),
                                    cancels,
                                };
                                Box::pin(run.run(&request.prompt)).await
                            }
                            Err(err) => Err(err),
                        };
                        responder.respond_with_result(result)
                    })
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_notification(
                async move |notification: CancelNotification, _cx| {
                    Handlers::cancel(&on_cancel, &notification.session_id);
                    Ok(())
                },
                agent_client_protocol::on_receive_notification!(),
            )
    }
}

struct Handlers;

impl Handlers {
    fn initialize(request: &InitializeRequest) -> InitializeResponse {
        tracing::info!(
            "initialize: client protocol {}, {:?}",
            request.protocol_version,
            request.client_info.as_ref().map(|c| &c.name)
        );
        InitializeResponse::new(ProtocolVersion::V1)
            .agent_capabilities(
                AgentCapabilities::new()
                    .load_session(true)
                    .prompt_capabilities(
                        PromptCapabilities::new().embedded_context(true).image(true),
                    ),
            )
            .agent_info(Implementation::new("connor", env!("CARGO_PKG_VERSION")).title("Connor"))
    }

    fn new_session(
        shared: &Arc<Shared>,
        request: &NewSessionRequest,
    ) -> Result<NewSessionResponse, Error> {
        SessionHelpers::ignore_mcp(&request.mcp_servers);
        let state = SessionHelpers::create(shared, &request.cwd)?;
        let id = state.header.id.clone();
        tracing::info!(
            "session {id}: scope `{}` in {}",
            state.thread.scope,
            state.thread_root.display()
        );
        let options = SessionModels::options(shared, &state);
        shared.insert(&id, state);
        Ok(NewSessionResponse::new(id).config_options(options))
    }

    /// Replays the transcript as updates, then answers. A session that is open here stays as
    /// it is when the load fails, and is not loaded again while its prompt runs.
    fn load_session(
        shared: &Arc<Shared>,
        request: &LoadSessionRequest,
        cx: &ConnectionTo<Client>,
    ) -> Result<LoadSessionResponse, Error> {
        SessionHelpers::ignore_mcp(&request.mcp_servers);
        let id = request.session_id.0.to_string();
        let slot = shared.slot(&request.session_id).ok();
        let mut live = match &slot {
            Some(slot) => Some(slot.state.try_lock().map_err(|_| {
                Error::invalid_request().data(json!(
                    "a prompt runs in this session: cancel it or wait for its end, then load"
                ))
            })?),
            None => None,
        };
        let state = SessionHelpers::load(shared, &request.cwd, &id, live.as_deref())?;
        for update in SessionHelpers::transcript(&state) {
            cx.send_notification(SessionNotification::new(request.session_id.clone(), update))?;
        }
        let options = SessionModels::options(shared, &state);
        match (&slot, live.as_deref_mut()) {
            (Some(slot), Some(live)) => slot.reload(live, state),
            _ => shared.insert(&id, state),
        }
        Ok(LoadSessionResponse::new().config_options(options))
    }

    /// The model selector: the thread runs on the picked model from the next prompt on.
    fn set_option(
        shared: &Shared,
        request: &SetSessionConfigOptionRequest,
        cx: &ConnectionTo<Client>,
    ) -> Result<SetSessionConfigOptionResponse, Error> {
        let slot = shared.slot(&request.session_id)?;
        let value = request
            .value
            .as_value_id()
            .filter(|_| &*request.config_id.0 == MODEL_OPTION)
            .ok_or_else(|| {
                Error::invalid_params().data(json!(format!(
                    "unknown config option `{}`",
                    request.config_id.0
                )))
            })?;
        let mut state = slot.state.try_lock().map_err(|_| {
            Error::invalid_request().data(json!(
                "a prompt runs in this session: wait for its end or cancel it"
            ))
        })?;
        let before = state.header.clone();
        let handoff = SessionModels::select(shared, &mut state, &value.0)?;
        if before.provider != state.header.provider || before.model != state.header.model {
            let mut mapper = EventMapper::new(state.thread_root.clone(), true);
            if let Some(update) = mapper.map(SessionModels::notice(&state, handoff)) {
                cx.send_notification(SessionNotification::new(request.session_id.clone(), update))?;
            }
        }
        Ok(SetSessionConfigOptionResponse::new(SessionModels::options(
            shared, &state,
        )))
    }

    fn cancel(shared: &Shared, session_id: &SessionId) {
        if let Ok(slot) = shared.slot(session_id) {
            tracing::info!("session {}: cancel", session_id.0);
            slot.cancel();
        }
    }
}

impl Shared {
    /// There is an API model to run on.
    pub(super) fn has_client(&self) -> bool {
        self.client.is_ok()
    }

    pub(super) fn client(&self) -> Result<&ModelClient, Error> {
        self.client.as_ref().map_err(|reason| {
            Error::internal_error().data(json!(format!("no model client: {reason}")))
        })
    }

    fn insert(&self, id: &str, state: SessionState) {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.to_string(), Arc::new(SessionSlot::new(state)));
    }

    fn slot(&self, id: &SessionId) -> Result<Arc<SessionSlot>, Error> {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&*id.0)
            .cloned()
            .ok_or_else(|| {
                Error::invalid_params().data(json!(format!("unknown session `{}`", id.0)))
            })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use agent_client_protocol::schema::v1::{
        ContentBlock, RequestPermissionOutcome, RequestPermissionRequest,
        RequestPermissionResponse, StopReason,
    };
    use tokio::sync::Notify;

    use super::*;
    use crate::agent::{
        AgentThread, DisplayHelpers, DisplayItem, ThreadHeader, ThreadOrigin, ThreadQueue,
        ThreadSaver, ThreadStore,
    };
    use crate::llm::{
        ContentBlock as LlmBlock, Message, ModelResponse, Provider, Role, ScriptedClient,
        StopReason as LlmStop, Usage,
    };

    fn reply(block: LlmBlock, stop: LlmStop) -> ModelResponse {
        ModelResponse {
            message: Message {
                role: Role::Assistant,
                content: vec![block],
                raw: None,
            },
            stop,
            usage: Usage::default(),
            notices: Vec::new(),
        }
    }

    /// The open session `t` in `root`, on a model that first writes outside its scope.
    fn server(root: &std::path::Path) -> AcpServer {
        let text = |text: &str| {
            let text = text.to_string();
            reply(LlmBlock::Text { text }, LlmStop::EndTurn)
        };
        let write = LlmBlock::ToolUse {
            id: "c1".into(),
            name: "write_file".into(),
            input: json!({ "path": "b/x.txt", "content": "x" }),
        };
        let script = vec![
            reply(write, LlmStop::ToolUse),
            text("to the third"),
            text("to the fourth"),
        ];
        let server = AcpServer::new(AcpServerInput {
            instance: None,
            client: Ok(ModelClient::Scripted(ScriptedClient::new(script))),
            settings: ModelSettings::new(Provider::Anthropic, None, "high").unwrap(),
            max_steps: 8,
            compact_at_tokens: 0,
        });
        let header = ThreadHeader {
            id: "t".into(),
            goal: String::new(),
            title: None,
            provider: "anthropic".into(),
            model: "m".into(),
            effort: None,
            created_ms: 0,
            origin: ThreadOrigin::Root,
            worktree: None,
            archived: false,
            orchestrate: false,
            wake_on_child_done: false,
            prompted_by_call: None,
        };
        let thread = AgentThread::new("t".into(), "a".into(), String::new());
        let store = ThreadStore::new(root);
        store.create(&header, &thread).unwrap();
        let state = SessionState {
            thread_root: root.to_path_buf(),
            root: root.to_path_buf(),
            _lock: store.lock("t").unwrap(),
            saver: ThreadSaver::new(store, 0).steered(),
            header,
            thread,
            announced: true,
        };
        server.shared.insert("t", state);
        server
    }

    #[tokio::test]
    async fn a_cancel_ends_the_prompts_that_wait_and_a_later_prompt_runs() {
        let root = crate::scope::TestRepo::new("acp-cancel-waiting").canonical();
        std::fs::create_dir_all(root.join("a")).unwrap();
        let (asked, answer) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        let (on_asked, on_answer) = (asked.clone(), answer.clone());
        let store = ThreadStore::new(&root);
        let queued = async |count: usize| {
            let full = async {
                while ThreadQueue::open(&store).items("t").unwrap().len() < count {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            let wait = tokio::time::timeout(Duration::from_secs(10), full).await;
            assert!(wait.is_ok(), "{count} prompts wait");
        };
        let stops = Client
            .builder()
            .on_receive_request(
                async move |_: RequestPermissionRequest, responder, cx: ConnectionTo<Agent>| {
                    on_asked.notify_one();
                    let answer = on_answer.clone();
                    cx.spawn(async move {
                        answer.notified().await;
                        responder.respond(RequestPermissionResponse::new(
                            RequestPermissionOutcome::Cancelled,
                        ))
                    })
                },
                agent_client_protocol::on_receive_request!(),
            )
            .connect_with(server(&root).agent(), async |cx: ConnectionTo<Agent>| {
                let prompt = async |text: &str| {
                    let blocks = vec![ContentBlock::from(text)];
                    cx.send_request(PromptRequest::new("t", blocks))
                        .block_task()
                        .await
                        .map(|response| response.stop_reason)
                };
                let (first, second, third, ()) = tokio::join!(
                    prompt("first"),
                    async {
                        asked.notified().await;
                        prompt("second").await
                    },
                    async {
                        queued(1).await;
                        cx.send_notification(CancelNotification::new("t"))?;
                        prompt("third").await
                    },
                    async {
                        queued(2).await;
                        answer.notify_one();
                    },
                );
                Ok([first?, second?, third?, prompt("fourth").await?])
            })
            .await
            .unwrap();
        use StopReason::{Cancelled, EndTurn};
        assert_eq!(stops, [Cancelled, Cancelled, EndTurn, EndTurn]);
        assert!(ThreadQueue::open(&store).items("t").unwrap().is_empty());
        let (_, thread, _) = store.load("t").unwrap();
        let said: Vec<String> = DisplayHelpers::items(&thread)
            .into_iter()
            .filter_map(|item| match item {
                DisplayItem::Block {
                    block: LlmBlock::Text { text },
                    ..
                } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            said,
            ["first", "third", "to the third", "fourth", "to the fourth"]
        );
    }
}
