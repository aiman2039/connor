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
                    // The turn waits for permission answers: run it outside the dispatch loop.
                    cx.spawn(async move {
                        let result = Box::pin(Handlers::prompt(&shared, request, task_cx)).await;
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

    async fn prompt(
        shared: &Shared,
        request: PromptRequest,
        cx: ConnectionTo<Client>,
    ) -> Result<agent_client_protocol::schema::v1::PromptResponse, Error> {
        let slot = shared.slot(&request.session_id)?;
        PromptRun {
            shared,
            slot: &slot,
            cx,
            session_id: request.session_id.clone(),
        }
        .run(&request.prompt)
        .await
    }

    fn cancel(shared: &Shared, session_id: &SessionId) {
        if let Ok(slot) = shared.slot(session_id) {
            tracing::info!("session {}: cancel", session_id.0);
            slot.cancel.cancel();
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
