mod account;
mod agent;
mod assets;
mod commands;
mod facts;
mod feedback;
mod gate;
mod grants;
mod index;
mod input;
mod inspect;
mod persist;
mod queue;
mod requests;
mod review;
mod runtime;
mod search;
mod setup;

pub use account::{ProviderView, ProvidersView};
pub use agent::{AgentModelOption, AgentModels};
pub use assets::AssetHelpers;
pub use feedback::{PermissionFeedback, PermissionFeedbackInput};
pub use gate::AccessGate;
use grants::CheckQuery;

pub use persist::PersistHelpers;
pub use queue::{AskItemsInput, AskSubitemsInput, ProposedItems, QueueHelpers};

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{Path as AxumPath, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use credentials::ProviderId;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::RwLock;
use uuid::Uuid;

use crate::bisect::{
    BisectHelpers, CreateThreadInput, PendingWriteApproval, ScopedThread, StageItemUpdateInput,
    ThreadMessage,
};
use crate::config::{CompilePromptInput, ConfigHelpers, HarnessConfig, ModelOverride};
use crate::error::BackendError;
use crate::explore::{ExploreInput, ExplorerHelpers, ExplorerLevel};
use crate::graph::{
    GraphHelpers, GraphMode, LayoutSaveInput, LayoutSaveRequest, TraceResult, VersionedGraph,
};
use crate::llm::{
    JsonAskInput, ModelChoice, ModelClient, ModelPool, ModelSettings, Provider, StructuredHelpers,
};
use crate::providers::{
    CompleteBrowserOAuthInput, ConnectedProvider, PendingBrowserOAuth, PendingDeviceOAuth,
    ProviderHelpers, RecordUsageInput, ReportedUsage, UsageLogEntry,
};
use crate::scip::ScipIndex;
use crate::scope::{
    ComponentStatus, ConnorFolderMeta, ConnorMetaLock, FlowEdge, FlowNode, GraphScanHelpers,
    ScopeHelpers, WriteCheckInput, WriteGateDecision,
};

/// The configured default model and its client, built once at startup.
pub struct ModelHandle {
    pub settings: ModelSettings,
    pub client: Arc<ModelClient>,
}

/// Output budget for one structured ask (review items, summaries).
const STRUCTURED_MAX_TOKENS: u32 = 8_000;

pub struct SharedState {
    pub workspace_root: PathBuf,
    /// The model for structured asks and agent runs, or why it is unavailable.
    pub model: Result<ModelHandle, String>,
    /// Clients for agent threads that pick their own provider and model.
    pub models: ModelPool,
    pub threads: RwLock<Vec<ScopedThread>>,
    pub connections: RwLock<Vec<ConnectedProvider>>,
    pub browser_oauth: RwLock<BTreeMap<String, PendingBrowserOAuth>>,
    pub device_oauth: RwLock<BTreeMap<String, PendingDeviceOAuth>>,
    pub usage_logs: RwLock<Vec<UsageLogEntry>>,
    /// How the last model call ended; `None` before the first call.
    model_last_call: std::sync::Mutex<Option<Result<(), String>>>,
    /// Parsed SCIP graph for the current sources; rebuilt when they change.
    pub scip: ScipIndex,
    /// One lock per agent thread, so a thread runs one request at a time.
    agent_locks: tokio::sync::Mutex<BTreeMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Serializes read-modify-write of `.connor-state/layout.json`.
    pub layout_lock: std::sync::Mutex<()>,
}

impl SharedState {
    /// Records how a model call ended; `failure` is the reason, `None` means it worked.
    pub(crate) fn note_model_call(&self, failure: Option<String>) {
        *self
            .model_last_call
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(failure.map_or(Ok(()), Err));
    }

    fn last_model_call(&self) -> Option<Result<(), String>> {
        self.model_last_call
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The lock for one agent thread, created on first use.
    pub(crate) async fn agent_lock(&self, id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.agent_locks.lock().await;
        Arc::clone(locks.entry(id.to_string()).or_default())
    }

    /// State whose model pool holds only the default client (tests, offline).
    #[must_use]
    pub fn new(workspace_root: PathBuf, model: Result<ModelHandle, String>) -> Arc<Self> {
        Self::with_models(workspace_root, model, ModelPool::offline())
    }

    /// State with `models` for per-thread choice; the default client joins the pool.
    #[must_use]
    pub fn with_models(
        workspace_root: PathBuf,
        model: Result<ModelHandle, String>,
        models: ModelPool,
    ) -> Arc<Self> {
        if let Ok(handle) = &model {
            models.insert(handle.settings.provider, Arc::clone(&handle.client));
        }
        let saved = PersistHelpers::load(&workspace_root).unwrap_or_default();
        let threads = if saved.threads.is_empty() {
            vec![BisectHelpers::new_thread(CreateThreadInput {
                title: "Main Chat (Repo Root)".to_string(),
                scope_folder: ".".to_string(),
                goal: String::new(),
            })]
        } else {
            saved.threads
        };
        Arc::new(Self {
            workspace_root,
            model,
            models,
            threads: RwLock::new(threads),
            connections: RwLock::new(Vec::new()),
            browser_oauth: RwLock::new(BTreeMap::new()),
            device_oauth: RwLock::new(BTreeMap::new()),
            usage_logs: RwLock::new(saved.usage_logs),
            model_last_call: std::sync::Mutex::new(None),
            scip: ScipIndex::new(),
            layout_lock: std::sync::Mutex::new(()),
            agent_locks: tokio::sync::Mutex::new(BTreeMap::new()),
        })
    }
}

/// A structured answer and what it cost.
struct ModelAnswer {
    value: Value,
    label: String,
    usage: ReportedUsage,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompileBody {
    #[serde(default)]
    pub goal: String,
    #[serde(default = " ScopeHelpers::default_root_scope")]
    pub scope_folder: String,
    #[serde(default)]
    pub config: HarnessConfig,
}

#[derive(Deserialize)]
pub struct ExploreQuery {
    #[serde(default = "ScopeHelpers::default_root_scope")]
    pub path: String,
}

#[derive(Deserialize)]
pub struct GraphQuery {
    pub mode: Option<String>,
}

#[derive(Deserialize)]
pub struct TraceQuery {
    pub from: String,
    pub mode: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateBody {
    pub goal: String,
    #[serde(default = "ScopeHelpers::default_root_scope")]
    pub scope_folder: String,
    #[serde(default)]
    pub config: HarnessConfig,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpandNodePayload {
    pub title: String,
    pub one_liner: String,
    pub paragraph: String,
    #[serde(default)]
    pub spec: Vec<String>,
    #[serde(default)]
    pub folder: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpandBody {
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub config: HarnessConfig,
    pub node: ExpandNodePayload,
}

/// A component description proposed or revised by the model (or the deterministic fallback).
struct ChildSpec {
    /// Folder segment; sanitized before use.
    name: String,
    title: String,
    one_liner: String,
    paragraph: String,
    spec: Vec<String>,
}

impl ChildSpec {
    fn from_json(value: &Value) -> Self {
        let text = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string()
        };
        Self {
            name: text("name"),
            title: text("title"),
            one_liner: text("oneLiner"),
            paragraph: text("paragraph"),
            spec: value
                .get("spec")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
        }
    }

    /// One safe folder segment: lowercase `[a-z0-9_-]`, never empty, `.` or `..`.
    fn folder_name(&self, index: usize) -> String {
        let cleaned: String = self
            .name
            .to_lowercase()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let cleaned = cleaned.trim_matches('-').to_string();
        if cleaned.is_empty() {
            format!("part-{}", index + 1)
        } else {
            cleaned
        }
    }
}

#[derive(Deserialize)]
pub struct FileSaveBody {
    pub path: String,
    pub text: String,
    /// SHA from the preview the edit started from.
    pub sha: String,
}

#[derive(Deserialize)]
pub struct ProposeEdgesBody {
    pub folder: String,
}

#[derive(Deserialize)]
pub struct DecideInferredBody {
    /// Source component folder.
    pub folder: String,
    /// Target component folder.
    pub to: String,
    pub evidence: String,
    pub approve: bool,
}

#[derive(Deserialize)]
pub struct CompareQuery {
    pub base: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviseBody {
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub config: HarnessConfig,
    pub node: ExpandNodePayload,
    pub comments: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateThreadBody {
    pub title: String,
    pub scope_folder: String,
    #[serde(default)]
    pub goal: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatTurnBody {
    pub message: String,
    #[serde(default)]
    pub target_write_path: Option<String>,
    #[serde(default)]
    pub config: HarnessConfig,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteApprovalBody {
    /// `"allow_once"`, `"widen_scope"`, or `"deny"`.
    pub decision: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageBisectBody {
    pub item_id: String,
    pub draft_answer: Option<String>,
    pub comment: Option<String>,
    pub locked: Option<bool>,
    pub active_item_index: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpandBisectBody {
    pub item_id: String,
    pub question: Option<String>,
    #[serde(default)]
    pub config: HarnessConfig,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiKeyConnectBody {
    pub provider: String,
    pub endpoint: Option<String>,
    pub api_key: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthStartBody {
    pub provider: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthCompleteBody {
    pub session_id: String,
    pub code: String,
    #[serde(default)]
    pub client_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthDevicePollBody {
    pub session_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayTestBody {
    pub connection_id: String,
    pub url: String,
    pub payload: Value,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphApiResponse {
    pub version: u32,
    pub mode: String,
    pub commit: String,
    pub workspace_root: String,
    pub nodes: Vec<FlowNode>,
    pub edges: Vec<FlowEdge>,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    /// Components mode: declared `uses` edges (see `VersionedGraph::declared`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub declared: Vec<FlowEdge>,
    /// How each SCIP index behind the graph was obtained; empty when the mode uses none.
    pub index: Vec<crate::scip::LiveIndexStatus>,
}

impl From<VersionedGraph> for GraphApiResponse {
    fn from(graph: VersionedGraph) -> Self {
        Self {
            version: graph.version,
            mode: graph.mode,
            commit: graph.commit,
            workspace_root: graph.workspace_root,
            nodes: graph.nodes,
            edges: graph.edges,
            source: graph.source,
            warning: graph.warning,
            declared: graph.declared,
            index: Vec::new(),
        }
    }
}

impl ScopeHelpers {
    #[must_use]
    pub fn default_root_scope() -> String {
        ".".to_string()
    }
}

pub struct RouteHelpers;

impl RouteHelpers {
    /// Builds the state and serves the UI and API on `127.0.0.1:port` until the process
    /// stops. `on_ready` gets the URL to open (with the session token).
    pub async fn serve(
        workspace_root: PathBuf,
        port: u16,
        gate: AccessGate,
        on_ready: impl FnOnce(&str),
    ) -> Result<(), BackendError> {
        let settings = ModelSettings::from_env();
        let effort = settings.as_ref().map_or_else(
            |_| ModelSettings::DEFAULT_EFFORT.to_string(),
            |s| s.effort.clone(),
        );
        let model = settings
            .and_then(|settings| {
                let client = Arc::new(settings.client()?);
                Ok(ModelHandle { settings, client })
            })
            .map_err(|err| err.to_string());
        match &model {
            Ok(handle) => tracing::info!("model: {}", handle.settings.label()),
            Err(reason) => tracing::warn!("model unavailable: {reason}"),
        }
        if !AssetHelpers::built() {
            tracing::warn!("web UI not built; run `npm run build` in apps/frontend");
        }
        let state =
            SharedState::with_models(workspace_root.clone(), model, ModelPool::from_env(&effort));
        PersistHelpers::spawn(Arc::clone(&state));
        Self::warm_scip(&state);
        Self::watch_index(&state);
        let app = Self::build_router(state, gate.clone());
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let listener =
            tokio::net::TcpListener::bind(addr)
                .await
                .map_err(|err| BackendError::Provider {
                    reason: format!("cannot listen on {addr}: {err}"),
                })?;
        tracing::info!("workspace: {}", workspace_root.display());
        on_ready(&gate.url(&format!("http://{addr}")));
        axum::serve(listener, app)
            .await
            .map_err(|err| BackendError::Provider {
                reason: format!("server stopped: {err}"),
            })
    }

    /// The API under `/api`, the embedded web UI everywhere else, behind `gate`.
    pub fn build_router(state: Arc<SharedState>, gate: AccessGate) -> Router {
        let api = Router::new()
            .route("/health", get(Self::health))
            .route("/config/defaults", get(Self::config_defaults))
            .route("/graph", get(Self::get_repo_graph))
            .route("/graph/trace", get(Self::get_trace))
            .route("/graph/export", get(Self::export_archify))
            .route(
                "/graph/layout",
                get(Self::get_layout).post(Self::save_layout),
            )
            .route("/explore", get(Self::explore_level))
            .route("/compile", post(Self::compile_prompt))
            .route("/generate", post(Self::generate_graph))
            .route("/expand", post(Self::expand_node))
            .route("/revise", post(Self::revise_node))
            .route(
                "/threads",
                get(Self::list_threads).post(Self::create_thread),
            )
            .route("/threads/{id}/chat", post(Self::chat_turn))
            .route("/threads/{id}/approve-write", post(Self::approve_write))
            .route("/threads/{id}/bisect/stage", post(Self::stage_bisect))
            .route("/threads/{id}/bisect/expand", post(Self::expand_bisect))
            .route("/threads/{id}/bisect/submit", post(Self::submit_bisect))
            .route("/providers", get(Self::list_providers))
            .route("/providers/api-key", post(Self::connect_api_key))
            .route("/providers/{id}/refresh", post(Self::refresh_provider))
            .route("/providers/relay", post(Self::relay_provider_call))
            .route(
                "/providers/oauth/browser/start",
                post(Self::start_browser_oauth),
            )
            .route(
                "/providers/oauth/browser/complete",
                post(Self::complete_browser_oauth),
            )
            .route(
                "/providers/oauth/device/start",
                post(Self::start_device_oauth),
            )
            .route(
                "/providers/oauth/device/poll",
                post(Self::poll_device_oauth),
            )
            .route("/models", get(Self::list_models))
            .route("/usage", get(Self::get_usage))
            .route(
                "/agent/threads",
                get(Self::list_agent_threads).post(Self::create_agent_thread),
            )
            .route("/agent/threads/{id}", get(Self::get_agent_thread))
            .route("/check", get(Self::run_check))
            .route("/commands", get(Self::list_commands))
            .route("/commands/expand", post(Self::expand_command))
            .route("/init", post(Self::init_spec))
            .route("/init/apply", post(Self::apply_init))
            .route("/index", get(Self::index_status))
            .route("/file", get(Self::file_preview).put(Self::file_save))
            .route("/heat", get(Self::change_heat))
            .route("/graph/compare", get(Self::compare_graph))
            .route("/graph/infer", post(Self::propose_edges))
            .route("/graph/inferred", post(Self::decide_inferred))
            .route("/graph/refresh", post(Self::refresh_stale))
            .route("/graph/approve-facts", post(Self::approve_facts))
            .route(
                "/graph/runtime",
                post(Self::import_runtime).layer(axum::extract::DefaultBodyLimit::max(
                    runtime::RUNTIME_BODY_LIMIT,
                )),
            )
            .route("/feedback", get(Self::get_feedback))
            .route("/agent/threads/{id}/fork", post(Self::fork_agent_thread))
            .route(
                "/agent/threads/{id}/context",
                post(Self::add_agent_context).put(Self::replace_agent_context),
            )
            .route("/agent/models", get(Self::list_agent_models))
            .route("/agent/threads/{id}/model", post(Self::set_agent_model))
            .route("/agent/threads/{id}/effort", post(Self::set_agent_effort))
            .route("/agent/threads/{id}/plan", post(Self::set_agent_plan))
            .route("/agent/threads/{id}/command", post(Self::run_agent_command))
            .route("/agent/threads/{id}/status", get(Self::agent_thread_status))
            .route(
                "/agent/threads/{id}/preview",
                post(Self::preview_agent_message),
            )
            .route(
                "/agent/threads/{id}/messages",
                post(Self::send_agent_message)
                    .layer(axum::extract::DefaultBodyLimit::max(agent::SEND_BODY_LIMIT)),
            )
            .route(
                "/agent/threads/{id}/attachments/{sha}",
                get(Self::agent_attachment),
            )
            .route(
                "/agent/threads/{id}/compact",
                post(Self::compact_agent_thread),
            )
            .route(
                "/agent/threads/{id}/summary",
                axum::routing::put(Self::set_agent_summary),
            )
            .route(
                "/agent/threads/{id}/handoff",
                post(Self::handoff_agent_thread),
            )
            .route(
                "/agent/threads/{id}/decision",
                post(Self::decide_agent_permission),
            )
            .route("/agent/threads/{id}/diff", get(Self::agent_thread_diff))
            .route(
                "/agent/threads/{id}/worktree",
                post(Self::agent_thread_worktree),
            )
            .route(
                "/agent/threads/{id}/grants",
                get(Self::agent_thread_grants).delete(Self::revoke_agent_grant),
            )
            .route("/files", get(Self::list_files))
            .route("/search", get(Self::search_repo))
            .route("/agent/threads/{id}/mentions", post(Self::attach_mentions))
            .route(
                "/agent/threads/{id}/export.md",
                get(Self::export_agent_thread),
            )
            .route("/requests", get(Self::list_requests))
            .route("/requests/{id}/accept", post(Self::accept_request))
            .route("/requests/{id}/dismiss", post(Self::dismiss_request))
            .merge(Self::inspect_routes())
            .merge(Self::account_routes())
            .merge(Self::review_routes())
            .with_state(state);

        // No CORS layer: the UI is same-origin (embedded, or behind the Vite proxy).
        Router::new()
            .nest("/api", api)
            .fallback(AssetHelpers::serve)
            .layer(axum::middleware::from_fn_with_state(
                gate,
                AccessGate::guard,
            ))
    }

    /// Builds the SCIP indexes in the background, so the first chart or check request
    /// finds them ready. A request that comes first waits for this build (one at a time).
    fn warm_scip(state: &Arc<SharedState>) {
        let state = Arc::clone(state);
        tokio::task::spawn_blocking(move || match state.scip.load(&state.workspace_root) {
            Ok(graph) => tracing::info!("SCIP index ready ({} indexes)", graph.index.len()),
            Err(err) => tracing::warn!("SCIP warm-up failed: {err}"),
        });
    }

    async fn health(State(state): State<Arc<SharedState>>) -> Json<Value> {
        let (ok, detail) = match Self::default_model(&state) {
            Ok(_) => (true, Self::default_label(&state)),
            Err(reason) => (false, reason),
        };
        let mut model = json!({ "ok": ok, "detail": detail });
        match state.last_model_call() {
            Some(Ok(())) => model["lastCall"] = json!("ok"),
            Some(Err(reason)) => {
                model["lastCall"] = json!("failed");
                model["lastError"] = json!(reason);
            }
            None => {}
        }
        Json(json!({
            "ok": true,
            "workspaceRoot": state.workspace_root.display().to_string(),
            "model": model,
        }))
    }

    /// `connor check` for the chart overlays: findings, each component's declared intent,
    /// and the parsed specs (flows). Runs on a blocking thread; reuses the SCIP cache.
    /// `GET /api/check`: every finding. `?component=<folder>` keeps that component's
    /// findings (it must be a component); `?scope=<folder>` keeps those of the component
    /// that holds the folder. Both add `component` to the reply.
    async fn run_check(
        State(state): State<Arc<SharedState>>,
        Query(query): Query<CheckQuery>,
    ) -> Result<Json<Value>, BackendError> {
        let target = query.target();
        let worker = Arc::clone(&state);
        let report = tokio::task::spawn_blocking(move || {
            crate::check::CheckHelpers::run(
                &worker.workspace_root,
                &worker.scip,
                crate::check::CheckMode::AllStages,
            )
        })
        .await
        .map_err(|err| BackendError::Provider {
            reason: format!("check task failed: {err}"),
        })??;
        let Some(target) = target else {
            return Ok(Json(Self::check_reply(&state, report)));
        };
        let components = report.components.clone();
        let index = report.index.clone();
        let cycles = report.cycles.clone();
        let found = crate::check::CheckHelpers::component_findings(report, &target)?;
        let mut reply = Self::check_reply(
            &state,
            crate::check::CheckReport {
                components,
                diagnostics: found.diagnostics,
                stopped_at: None,
                index,
                cycles,
            },
        );
        reply["component"] = json!(found.component);
        Ok(Json(reply))
    }

    fn check_reply(state: &SharedState, report: crate::check::CheckReport) -> Value {
        let intents: Vec<Value> = report
            .components
            .iter()
            .filter_map(|c| {
                let intent = c.intent()?;
                Some(json!({
                    "component": c.folder,
                    "file": intent.file,
                    "uses": intent.uses.iter().map(|d| d.folder.clone()).collect::<Vec<_>>(),
                    "never": intent.never.iter().map(|d| d.folder.clone()).collect::<Vec<_>>(),
                }))
            })
            .collect();
        let specs: Vec<&crate::spec::Spec> = report
            .components
            .iter()
            .filter_map(|c| c.spec.as_ref())
            .collect();
        json!({
            "diagnostics": report.diagnostics,
            "intents": intents,
            "specs": specs,
            "cycles": report.cycles,
            "index": state.scip.annotate(report.index),
        })
    }

    /// One structured ask against the default model, with the client the pool gives now.
    async fn ask_model(
        state: &SharedState,
        system: &str,
        user: &str,
        schema: &Value,
    ) -> Result<Value, String> {
        Self::ask_model_as(state, None, system, user, schema)
            .await
            .map(|call| call.value)
    }

    /// One structured ask on `chosen`, or on the server's default model.
    async fn ask_model_as(
        state: &SharedState,
        chosen: Option<&ModelOverride>,
        system: &str,
        user: &str,
        schema: &Value,
    ) -> Result<ModelAnswer, String> {
        let (client, choice) = match chosen {
            Some(m) => {
                let provider = Provider::parse(&m.provider)
                    .ok_or_else(|| format!("unknown provider `{}`", m.provider))?;
                let client = state
                    .models
                    .client(provider)
                    .map_err(|err| err.to_string())?;
                let model = m.model.clone();
                (client, ModelChoice { provider, model })
            }
            None => Self::default_model(state)?,
        };
        let asked = StructuredHelpers::ask_json_counted(&JsonAskInput {
            client: &client,
            model: &choice.model,
            system,
            user,
            schema,
            max_tokens: STRUCTURED_MAX_TOKENS,
        })
        .await
        .map_err(|err| err.to_string());
        state.note_model_call(asked.as_ref().err().cloned());
        let (value, usage) = asked?;
        // OpenAI-style providers count cached tokens inside the input tokens.
        let input = match choice.provider {
            Provider::Anthropic => usage.all_input(),
            Provider::OpenAi | Provider::OpenRouter => usage.input_tokens,
        };
        Ok(ModelAnswer {
            value,
            label: format!("{} {}", choice.provider.as_str(), choice.model),
            usage: ReportedUsage {
                input,
                output: usage.output_tokens,
                cached: usage.cache_read_tokens,
            },
        })
    }

    async fn config_defaults() -> Json<Value> {
        Json(json!({
            "rules": ConfigHelpers::rules(),
            "skills": ConfigHelpers::skills(),
            "hooks": ConfigHelpers::hooks(),
            "defaultConfig": HarnessConfig::default(),
        }))
    }

    /// Builds a graph off the async runtime: indexers and git can take minutes on a cold cache.
    async fn build_graph(
        state: &Arc<SharedState>,
        mode: GraphMode,
    ) -> Result<VersionedGraph, BackendError> {
        let state = Arc::clone(state);
        tokio::task::spawn_blocking(move || {
            GraphHelpers::build(&state.workspace_root, mode, &state.scip)
        })
        .await
        .map_err(|err| BackendError::Provider {
            reason: format!("graph build task failed: {err}"),
        })?
    }

    async fn get_repo_graph(
        State(state): State<Arc<SharedState>>,
        Query(query): Query<GraphQuery>,
    ) -> Result<Json<GraphApiResponse>, BackendError> {
        let mode = GraphMode::parse(query.mode.as_deref());
        let mut response: GraphApiResponse = Self::build_graph(&state, mode).await?.into();
        if mode != GraphMode::Files {
            // The SCIP lock may be held by a build; wait for it off the async runtime.
            let worker = Arc::clone(&state);
            response.index = tokio::task::spawn_blocking(move || worker.scip.status())
                .await
                .unwrap_or_default();
        }
        Ok(Json(response))
    }

    async fn get_trace(
        State(state): State<Arc<SharedState>>,
        Query(query): Query<TraceQuery>,
    ) -> Result<Json<TraceResult>, BackendError> {
        let mode = GraphMode::parse(query.mode.as_deref());
        let graph = Self::build_graph(&state, mode).await?;
        Ok(Json(GraphHelpers::trace(&graph, &query.from)?))
    }

    async fn export_archify(
        State(state): State<Arc<SharedState>>,
        Query(query): Query<GraphQuery>,
    ) -> Result<Json<Value>, BackendError> {
        let mode = GraphMode::parse(query.mode.as_deref());
        let graph = Self::build_graph(&state, mode).await?;
        Ok(Json(GraphHelpers::archify_json(&graph)))
    }

    async fn get_layout(
        State(state): State<Arc<SharedState>>,
        Query(query): Query<GraphQuery>,
    ) -> Json<Value> {
        let mode = GraphMode::parse(query.mode.as_deref());
        let positions = GraphHelpers::load_layout(&state.workspace_root, mode);
        Json(json!({
            "mode": mode.as_str(),
            "positions": positions
                .iter()
                .map(|(id, (x, y))| (id.clone(), json!({ "x": x, "y": y })))
                .collect::<serde_json::Map<_, _>>(),
        }))
    }

    async fn save_layout(
        State(state): State<Arc<SharedState>>,
        Query(query): Query<GraphQuery>,
        Json(body): Json<LayoutSaveInput>,
    ) -> Result<Json<Value>, BackendError> {
        let mode = GraphMode::parse(query.mode.as_deref());
        let graph = Self::build_graph(&state, mode).await?;
        let valid_ids: BTreeSet<String> = graph.nodes.into_iter().map(|n| n.id).collect();
        let state = Arc::clone(&state);
        tokio::task::spawn_blocking(move || {
            let _guard = state
                .layout_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            GraphHelpers::save_layout(&LayoutSaveRequest {
                workspace_root: &state.workspace_root,
                mode,
                positions: &body.positions,
                valid_ids: &valid_ids,
                replace: body.replace,
            })
        })
        .await
        .map_err(|err| BackendError::Provider {
            reason: format!("layout save task failed: {err}"),
        })??;
        Ok(Json(json!({ "ok": true, "mode": mode.as_str() })))
    }

    async fn explore_level(
        State(state): State<Arc<SharedState>>,
        Query(query): Query<ExploreQuery>,
    ) -> Result<Json<ExplorerLevel>, BackendError> {
        let level = ExplorerHelpers::explore_level(&ExploreInput {
            workspace_root: &state.workspace_root,
            path: &query.path,
        })?;
        Ok(Json(level))
    }

    /// Asks the model for links static analysis cannot see from one component, validates
    /// each (one repair round with the exact errors), and stores valid ones for review.
    async fn propose_edges(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<ProposeEdgesBody>,
    ) -> Result<Json<Value>, BackendError> {
        let from = ScopeHelpers::normalize_rel_folder(&body.folder);
        let components: BTreeSet<String> =
            crate::check::CheckHelpers::declared(&state.workspace_root)?
                .into_iter()
                .map(|(folder, _)| folder)
                .collect();
        if !components.contains(&from) {
            return Err(BackendError::BadRequest {
                reason: format!("`{from}` is not a component"),
            });
        }
        let schema = json!({
            "type": "object",
            "properties": { "edges": { "type": "array", "items": { "type": "object", "properties": {
                "to": { "type": "string" }, "label": { "type": "string" },
                "dataType": { "type": "string" }, "evidence": { "type": "string" } },
                "required": ["to", "label", "evidence"] } } },
            "required": ["edges"]
        });
        let sources = Self::component_sources(&state.workspace_root, &from, &components);
        let system = "You find dependencies between components that static analysis cannot resolve: trait objects, closures, callbacks, message queues, HTTP or IPC calls, config-driven wiring. Never invent a link; only report what the cited line shows.";
        let mut user = format!(
            "Source component: `{from}`.\nComponents: {}.\nList links FROM `{from}` TO another component that a call-graph indexer would miss. Each edge: `to` (a component folder from the list), `label` (what crosses, short), optional `dataType`, and `evidence` = `path:line` of the line in `{from}` that shows it. Return an empty list when there are none.\n\n{sources}",
            components.iter().cloned().collect::<Vec<_>>().join(", ")
        );
        let mut valid: Vec<crate::scope::InferredEdgeMeta> = Vec::new();
        let mut rejected: Vec<Value> = Vec::new();
        for round in 0..2 {
            let reply = Self::ask_model(&state, system, &user, &schema)
                .await
                .map_err(|reason| BackendError::ModelUnavailable { reason })?;
            let proposals: Vec<crate::scope::InferredEdgeMeta> = reply
                .get("edges")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .filter_map(|e| {
                    Some(crate::scope::InferredEdgeMeta {
                        to: e.get("to")?.as_str()?.to_string(),
                        label: e.get("label")?.as_str()?.to_string(),
                        data_type: e
                            .get("dataType")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                        evidence: e.get("evidence")?.as_str()?.to_string(),
                        approved: false,
                    })
                })
                .collect();
            rejected.clear();
            for p in proposals {
                let errors = crate::graph::InferredHelpers::validate(
                    &state.workspace_root,
                    &components,
                    &from,
                    &p,
                );
                if errors.is_empty() {
                    if !valid.contains(&p) {
                        valid.push(p);
                    }
                } else {
                    rejected.push(json!({ "edge": p, "errors": errors }));
                }
            }
            if rejected.is_empty() || round == 1 {
                break;
            }
            user = format!(
                "{user}\n\nThese proposals failed validation. Fix them (or drop them) and return the corrected list of only the fixed edges:\n{}",
                serde_json::to_string_pretty(&rejected).unwrap_or_default()
            );
        }
        let added = crate::graph::InferredHelpers::store(&state.workspace_root, &from, &valid)?;
        Ok(Json(
            json!({ "added": added, "proposals": valid, "rejected": rejected }),
        ))
    }

    /// Line-numbered source files of a component (not its child components), capped.
    fn component_sources(
        root: &std::path::Path,
        from: &str,
        components: &BTreeSet<String>,
    ) -> String {
        const MAX_BYTES: usize = 60_000;
        let child = |rel: &str| {
            components.iter().any(|c| {
                c != from && c.starts_with(&format!("{from}/")) && rel.starts_with(&format!("{c}/"))
            })
        };
        let mut files: Vec<String> = ScopeHelpers::walk_folders(root)
            .unwrap_or_default()
            .into_iter()
            .filter(|f| from == "." || f == from || f.starts_with(&format!("{from}/")))
            .flat_map(|folder| {
                std::fs::read_dir(root.join(&folder))
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter(|e| e.path().is_file())
                    .map(move |e| {
                        let name = e.file_name().to_string_lossy().to_string();
                        if folder == "." {
                            name
                        } else {
                            format!("{folder}/{name}")
                        }
                    })
            })
            .filter(|f| [".rs", ".ts", ".tsx"].iter().any(|ext| f.ends_with(ext)) && !child(f))
            .collect();
        files.sort();
        let mut out = String::new();
        for file in files {
            let Ok(text) = std::fs::read_to_string(root.join(&file)) else {
                continue;
            };
            let mut numbered = String::new();
            for (i, l) in text.lines().enumerate() {
                let _ = writeln!(numbered, "{:>5} {l}", i + 1);
            }
            if out.len() + numbered.len() > MAX_BYTES {
                out.push_str(&format!("(more files omitted; first omitted: {file})\n"));
                break;
            }
            out.push_str(&format!("=== {file} ===\n{numbered}"));
        }
        out
    }

    async fn decide_inferred(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<DecideInferredBody>,
    ) -> Result<Json<Value>, BackendError> {
        let edge = crate::graph::InferredHelpers::decide(
            &state.workspace_root,
            &body.folder,
            &body.to,
            &body.evidence,
            body.approve,
        )?;
        let from = ScopeHelpers::normalize_rel_folder(&body.folder);
        Self::record_inferred_decision(&state.workspace_root, &from, &edge);
        Ok(Json(json!({ "ok": true })))
    }

    async fn compare_graph(
        State(state): State<Arc<SharedState>>,
        Query(query): Query<CompareQuery>,
    ) -> Result<Json<crate::graph::GraphDiff>, BackendError> {
        let root = state.workspace_root.clone();
        let diff = tokio::task::spawn_blocking(move || {
            crate::graph::CompareHelpers::compare(&root, &query.base)
        })
        .await
        .map_err(|err| BackendError::Provider {
            reason: format!("compare task failed: {err}"),
        })??;
        Ok(Json(diff))
    }

    async fn change_heat(
        State(state): State<Arc<SharedState>>,
    ) -> Result<Json<crate::graph::HeatReport>, BackendError> {
        let root = state.workspace_root.clone();
        let report =
            tokio::task::spawn_blocking(move || crate::graph::HeatHelpers::heat(&root, 10))
                .await
                .map_err(|err| BackendError::Provider {
                    reason: format!("heat task failed: {err}"),
                })??;
        Ok(Json(report))
    }

    async fn file_save(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<FileSaveBody>,
    ) -> Result<Json<Value>, BackendError> {
        let sha = ExplorerHelpers::save(&state.workspace_root, &body.path, &body.text, &body.sha)?;
        Ok(Json(json!({ "sha": sha })))
    }

    async fn file_preview(
        State(state): State<Arc<SharedState>>,
        Query(query): Query<ExploreQuery>,
    ) -> Result<Json<crate::explore::FilePreview>, BackendError> {
        Ok(Json(ExplorerHelpers::preview(
            &state.workspace_root,
            &query.path,
            512 * 1024,
        )?))
    }

    async fn compile_prompt(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<CompileBody>,
    ) -> Json<Value> {
        let raw_chain =
            ScopeHelpers::collect_agents_chain(&state.workspace_root, &body.scope_folder);
        let pairs: Vec<(String, String)> = raw_chain
            .iter()
            .map(|(path, text, _)| (path.clone(), text.clone()))
            .collect();
        let prompt = ConfigHelpers::compile_system_prompt(&CompilePromptInput {
            config: &body.config,
            goal: &body.goal,
            scope_folder: &body.scope_folder,
            agents_chain: &pairs,
        });
        Json(json!({
            "prompt": prompt,
            "injectedAgentsFiles": raw_chain.into_iter().map(|(p, _, _)| p).collect::<Vec<_>>(),
        }))
    }

    async fn generate_graph(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<GenerateBody>,
    ) -> Result<Json<GraphApiResponse>, BackendError> {
        let raw_chain =
            ScopeHelpers::collect_agents_chain(&state.workspace_root, &body.scope_folder);
        let pairs: Vec<(String, String)> = raw_chain
            .iter()
            .map(|(path, text, _)| (path.clone(), text.clone()))
            .collect();
        let system_prompt = ConfigHelpers::compile_system_prompt(&CompilePromptInput {
            config: &body.config,
            goal: &body.goal,
            scope_folder: &body.scope_folder,
            agents_chain: &pairs,
        });

        // The same graph the chart loads, so a rescan keeps the code index and its edges.
        let mut response: GraphApiResponse = Self::build_graph(&state, GraphMode::Components)
            .await?
            .into();
        let mut answered = None;
        if ConfigHelpers::uses_model(&body.config.source) {
            let schema = json!({
                "type": "object",
                "properties": {
                    "oneLiner": { "type": "string" },
                    "paragraph": { "type": "string" },
                    "spec": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["oneLiner", "paragraph", "spec"]
            });
            let user = format!(
                "Summarize goal '{}' for scope folder '{}'.",
                body.goal, body.scope_folder
            );
            match Self::ask_model_as(
                &state,
                body.config.model.as_ref(),
                &system_prompt,
                &user,
                &schema,
            )
            .await
            {
                Err(reason) => response.warning = Some(format!("model unavailable: {reason}")),
                Ok(call) => {
                    let target_slug = GraphScanHelpers::slug_for(&body.scope_folder);
                    if let Some(root_node) =
                        response.nodes.iter_mut().find(|n| n.slug == target_slug)
                    {
                        if let Some(one) = call.value.get("oneLiner").and_then(Value::as_str) {
                            root_node.one_liner = one.to_string();
                        }
                        if let Some(par) = call.value.get("paragraph").and_then(Value::as_str) {
                            root_node.paragraph = par.to_string();
                        }
                        if let Some(arr) = call.value.get("spec").and_then(Value::as_array) {
                            root_node.spec = arr
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect();
                        }
                    }
                    response.source = if response.source.contains("scip") {
                        "model+scip".to_string()
                    } else {
                        "model".to_string()
                    };
                    answered = Some(call);
                }
            }
        }
        let model_name = answered
            .as_ref()
            .map_or_else(|| Self::default_label(&state), |call| call.label.clone());
        let usage = ProviderHelpers::record_usage_entry(&RecordUsageInput {
            model: &model_name,
            source: &body.config.source,
            scope_folder: &body.scope_folder,
            compiled_system_prompt: &system_prompt,
            agents_chain: &raw_chain,
            actual: answered.as_ref().map(|call| call.usage),
        });
        state.usage_logs.write().await.push(usage);
        Ok(Json(response))
    }

    async fn expand_node(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<ExpandBody>,
    ) -> Json<Value> {
        let base_folder = body
            .node
            .folder
            .clone()
            .unwrap_or_else(|| ScopeHelpers::normalize_rel_folder(&body.node.title));
        let mut warning = None;
        if ConfigHelpers::uses_model(&body.config.source) {
            let schema = json!({
                "type": "object",
                "properties": {
                    "children": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": { "type": "string" },
                                "title": { "type": "string" },
                                "oneLiner": { "type": "string" },
                                "paragraph": { "type": "string" },
                                "spec": { "type": "array", "items": { "type": "string" } }
                            },
                            "required": ["name", "title", "oneLiner", "paragraph", "spec"]
                        }
                    }
                },
                "required": ["children"]
            });
            let system = Self::node_system_prompt(&state, &body.config, &body.goal, &base_folder);
            let user = format!(
                "Propose 2-4 sub-components for this component. Each `name` is one short folder segment (lowercase, a-z 0-9 _ -).\nTitle: {}\nOne-liner: {}\nParagraph: {}\nSpec: {}",
                body.node.title,
                body.node.one_liner,
                body.node.paragraph,
                body.node.spec.join("; ")
            );
            match Self::ask_model(&state, &system, &user, &schema).await {
                Ok(value) => {
                    let children: Vec<ChildSpec> = value
                        .get("children")
                        .and_then(Value::as_array)
                        .map(Vec::as_slice)
                        .unwrap_or_default()
                        .iter()
                        .map(ChildSpec::from_json)
                        .collect();
                    if !children.is_empty() {
                        return Json(json!({
                            "nodes": Self::child_nodes(&base_folder, &children),
                            "source": "model",
                        }));
                    }
                    warning = Some("model proposed no sub-components".to_string());
                }
                Err(reason) => warning = Some(format!("model unavailable: {reason}")),
            }
        }
        let children = Self::deterministic_children(&body.node.title);
        Json(json!({
            "nodes": Self::child_nodes(&base_folder, &children),
            "source": "deterministic",
            "warning": warning,
        }))
    }

    /// The fixed proposal used for `mock` and when the model fails.
    fn deterministic_children(title: &str) -> Vec<ChildSpec> {
        vec![
            ChildSpec {
                name: "interface".to_string(),
                title: format!("{title}: Interface & Types"),
                one_liner: "Define public structs and input structs with zero speculative methods."
                    .to_string(),
                paragraph: format!(
                    "Scoped sub-step for '{title}': define strict input structs and error variants via thiserror."
                ),
                spec: vec![
                    "Use input structs when >3 args or duplicate arg types".to_string(),
                    "Destructure input structs completely at method start".to_string(),
                ],
            },
            ChildSpec {
                name: "flow".to_string(),
                title: format!("{title}: Linear Orchestrator"),
                one_liner: "Flat sequence of private step methods: validate, plan, apply, render."
                    .to_string(),
                paragraph: format!(
                    "Implements the core flow for '{title}' following rust.md linear orchestrator rules."
                ),
                spec: vec![
                    "Validate inputs first and outputs last".to_string(),
                    "Finish &mut self writes before &self reads".to_string(),
                ],
            },
        ]
    }

    fn child_nodes(base_folder: &str, children: &[ChildSpec]) -> Vec<FlowNode> {
        let base_slug = GraphScanHelpers::slug_for(base_folder);
        children
            .iter()
            .enumerate()
            .map(|(index, child)| {
                let folder = format!("{base_folder}/{}", child.folder_name(index));
                let slug = GraphScanHelpers::slug_for(&folder);
                FlowNode {
                    id: slug.clone(),
                    slug,
                    folder,
                    parent: Some(base_slug.clone()),
                    title: child.title.clone(),
                    one_liner: child.one_liner.clone(),
                    paragraph: child.paragraph.clone(),
                    spec: child.spec.clone(),
                    has_agents_md: false,
                    has_connor_file: false,
                    status: Default::default(),
                    freshness: Default::default(),
                    x: 280.0 * (index as f64 + 1.0),
                    y: 260.0,
                    kind: "folder".to_string(),
                    line: None,
                    language: None,
                    child_count: 0,
                    loc: 0,
                    signature: None,
                    entry: false,
                    role: None,
                }
            })
            .collect()
    }

    fn node_system_prompt(
        state: &SharedState,
        config: &HarnessConfig,
        goal: &str,
        folder: &str,
    ) -> String {
        let chain = ScopeHelpers::collect_agents_chain(&state.workspace_root, folder);
        let pairs: Vec<(String, String)> = chain
            .iter()
            .map(|(p, c, _)| (p.clone(), c.clone()))
            .collect();
        ConfigHelpers::compile_system_prompt(&CompilePromptInput {
            config,
            goal,
            scope_folder: folder,
            agents_chain: &pairs,
        })
    }

    async fn revise_node(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<ReviseBody>,
    ) -> Result<Json<Value>, BackendError> {
        if let Some(folder) = &body.node.folder {
            ScopeHelpers::check_folder_in_repo(&state.workspace_root, folder)?;
        }
        let (revised, source, warning) = Self::revision(&state, &body).await;
        if let Some(folder) = &body.node.folder {
            let lock = ConnorMetaLock::acquire(&state.workspace_root, folder)?;
            // Keep fields this flow does not edit (declaredDeps, inferredEdges, allow).
            let existing = lock.read()?.unwrap_or_default();
            lock.save(&ConnorFolderMeta {
                title: Some(revised.title.clone()),
                one_liner: Some(revised.one_liner.clone()),
                paragraph: Some(revised.paragraph.clone()),
                spec: revised.spec.clone(),
                status: Some(ComponentStatus::Draft),
                ..existing
            })?;
        }
        Ok(Json(json!({
            "node": {
                "title": revised.title,
                "oneLiner": revised.one_liner,
                "paragraph": revised.paragraph,
                "spec": revised.spec,
            },
            "source": source,
            "warning": warning,
        })))
    }

    /// The model's revision, or the deterministic one (`mock`, or the model failed).
    async fn revision(
        state: &SharedState,
        body: &ReviseBody,
    ) -> (ChildSpec, &'static str, Option<String>) {
        let mut warning = None;
        if ConfigHelpers::uses_model(&body.config.source) {
            let schema = json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "oneLiner": { "type": "string" },
                    "paragraph": { "type": "string" },
                    "spec": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["title", "oneLiner", "paragraph", "spec"]
            });
            let folder = body.node.folder.as_deref().unwrap_or(".");
            let system = Self::node_system_prompt(state, &body.config, &body.goal, folder);
            let user = format!(
                "Revise this component description to address the review comments. Keep what the comments do not ask to change.\nTitle: {}\nOne-liner: {}\nParagraph: {}\nSpec: {}\nComments:\n- {}",
                body.node.title,
                body.node.one_liner,
                body.node.paragraph,
                body.node.spec.join("; "),
                body.comments.join("\n- ")
            );
            match Self::ask_model(state, &system, &user, &schema).await {
                Ok(value) => return (ChildSpec::from_json(&value), "model", None),
                Err(reason) => warning = Some(format!("model unavailable: {reason}")),
            }
        }
        let last_comment = body
            .comments
            .last()
            .cloned()
            .unwrap_or_else(|| "Update spec".to_string());
        let mut spec = body.node.spec.clone();
        spec.push(format!("Addressed review note: {last_comment}"));
        let revised = ChildSpec {
            name: String::new(),
            title: body.node.title.clone(),
            one_liner: format!("{} (revised)", body.node.one_liner),
            paragraph: format!(
                "{} — Revised from comment: \"{last_comment}\".",
                body.node.paragraph
            ),
            spec,
        };
        (revised, "deterministic", warning)
    }

    async fn list_threads(State(state): State<Arc<SharedState>>) -> Json<Vec<ScopedThread>> {
        let threads = state.threads.read().await;
        Json(threads.clone())
    }

    async fn create_thread(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<CreateThreadBody>,
    ) -> Json<ScopedThread> {
        let normalized_scope = ScopeHelpers::normalize_rel_folder(&body.scope_folder);
        let mut threads = state.threads.write().await;
        if let Some(existing) = threads
            .iter()
            .find(|t| t.scope_folder == normalized_scope)
            .cloned()
        {
            return Json(existing);
        }
        let created = BisectHelpers::new_thread(CreateThreadInput {
            title: body.title,
            scope_folder: normalized_scope,
            goal: body.goal,
        });
        threads.push(created.clone());
        Json(created)
    }

    async fn chat_turn(
        State(state): State<Arc<SharedState>>,
        AxumPath(thread_id): AxumPath<String>,
        Json(body): Json<ChatTurnBody>,
    ) -> Result<Json<ScopedThread>, BackendError> {
        let mut threads = state.threads.write().await;
        let thread = threads
            .iter_mut()
            .find(|t| t.id == thread_id)
            .ok_or_else(|| BackendError::NotFound {
                item: format!("thread {thread_id}"),
            })?;

        // 1. Check write gate if the turn requests writing a path
        if let Some(candidate_path) = &body.target_write_path {
            let decision = ScopeHelpers::check_write_gate(&WriteCheckInput {
                workspace_root: &state.workspace_root,
                active_scope_folder: &thread.scope_folder,
                candidate_path,
                approved_once_paths: &thread.approved_once_paths,
            });
            if let WriteGateDecision::RequiresApproval {
                target_path,
                active_scope,
                reason,
            } = decision
            {
                thread.pending_write_approval = Some(PendingWriteApproval {
                    id: Uuid::new_v4().to_string(),
                    target_path: target_path.clone(),
                    active_scope: active_scope.clone(),
                    reason: reason.clone(),
                });
                thread.messages.push(ThreadMessage {
                    id: Uuid::new_v4().to_string(),
                    role: "system_note".to_string(),
                    text: format!(
                        "Turn paused: write to '{target_path}' is outside active scope '{active_scope}'. Waiting for your approval."
                    ),
                    scope_folder: thread.scope_folder.clone(),
                });
                return Ok(Json(thread.clone()));
            }
        }

        // 2. Rebuild system prompt with fresh AGENTS.md chain and record change notes if hashes changed
        let raw_chain =
            ScopeHelpers::collect_agents_chain(&state.workspace_root, &thread.scope_folder);
        for (rel_path, _content, sha) in &raw_chain {
            if let Some(prev_sha) = thread.last_agents_hashes.get(rel_path)
                && prev_sha != sha
            {
                thread.messages.push(ThreadMessage {
                    id: Uuid::new_v4().to_string(),
                    role: "system_note".to_string(),
                    text: format!("Rules for '{rel_path}' changed; rebuilt in system prompt."),
                    scope_folder: thread.scope_folder.clone(),
                });
            }
            thread
                .last_agents_hashes
                .insert(rel_path.clone(), sha.clone());
        }

        let pairs: Vec<(String, String)> = raw_chain
            .iter()
            .map(|(p, c, _)| (p.clone(), c.clone()))
            .collect();
        let compiled_system = ConfigHelpers::compile_system_prompt(&CompilePromptInput {
            config: &body.config,
            goal: &thread.goal,
            scope_folder: &thread.scope_folder,
            agents_chain: &pairs,
        });

        thread.messages.push(ThreadMessage {
            id: Uuid::new_v4().to_string(),
            role: "user".to_string(),
            text: body.message.clone(),
            scope_folder: thread.scope_folder.clone(),
        });

        // 3. Generate structured One-by-One review items with the model (deterministic fallback)
        let scope_folder = thread.scope_folder.clone();
        let thread_goal = thread.goal.clone();
        let next_idx = thread.review_queue.len() + 1;
        drop(threads);

        let mut proposed = ProposedItems::default();
        let mut answered = None;
        if ConfigHelpers::uses_model(&body.config.source) {
            let user_prompt = QueueHelpers::items_prompt(&scope_folder, &body.message);
            let schema = QueueHelpers::items_schema();
            match Self::ask_model_as(
                &state,
                body.config.model.as_ref(),
                &compiled_system,
                &user_prompt,
                &schema,
            )
            .await
            {
                Err(reason) => {
                    proposed.reply =
                        format!("Model unavailable ({reason}); default review items shown.");
                }
                Ok(call) => {
                    proposed = QueueHelpers::parse_items(&call.value, next_idx);
                    answered = Some(call);
                }
            }
        }
        if proposed.items.is_empty() {
            proposed.items.push(QueueHelpers::fallback_item(
                &scope_folder,
                &body.message,
                next_idx,
            ));
        }
        let ProposedItems {
            reply: assistant_summary,
            items: generated_items,
        } = proposed;

        let mut threads = state.threads.write().await;
        let thread = threads
            .iter_mut()
            .find(|t| t.id == thread_id)
            .ok_or_else(|| BackendError::NotFound {
                item: format!("thread {thread_id}"),
            })?;

        let first_new_index = thread.review_queue.len();
        let added_count = generated_items.len();
        thread.review_queue.extend(generated_items);
        thread.active_item_index = first_new_index;

        let reply_text = if assistant_summary.trim().is_empty() {
            format!(
                "Added {added_count} item(s) to the One-by-One review queue (scope '{scope_folder}', {} AGENTS.md file(s) active in system prompt).",
                raw_chain.len()
            )
        } else {
            format!(
                "{assistant_summary} ({added_count} item(s) added to One-by-One queue for '{scope_folder}')."
            )
        };

        thread.messages.push(ThreadMessage {
            id: Uuid::new_v4().to_string(),
            role: "assistant".to_string(),
            text: reply_text,
            scope_folder: thread.scope_folder.clone(),
        });

        let updated_thread = thread.clone();
        drop(threads);

        let _ = thread_goal;
        let model_name = answered
            .as_ref()
            .map_or_else(|| Self::default_label(&state), |call| call.label.clone());
        let usage = ProviderHelpers::record_usage_entry(&RecordUsageInput {
            model: &model_name,
            source: &body.config.source,
            scope_folder: &updated_thread.scope_folder,
            compiled_system_prompt: &compiled_system,
            agents_chain: &raw_chain,
            actual: answered.as_ref().map(|call| call.usage),
        });
        state.usage_logs.write().await.push(usage);

        Ok(Json(updated_thread))
    }

    async fn approve_write(
        State(state): State<Arc<SharedState>>,
        AxumPath(thread_id): AxumPath<String>,
        Json(body): Json<WriteApprovalBody>,
    ) -> Result<Json<ScopedThread>, BackendError> {
        let mut threads = state.threads.write().await;
        let thread = threads
            .iter_mut()
            .find(|t| t.id == thread_id)
            .ok_or_else(|| BackendError::NotFound {
                item: format!("thread {thread_id}"),
            })?;

        let Some(pending) = thread.pending_write_approval.take() else {
            return Ok(Json(thread.clone()));
        };

        let note = match body.decision.as_str() {
            "allow_once" => {
                thread
                    .approved_once_paths
                    .insert(pending.target_path.clone());
                format!(
                    "Approved write once for '{}'. Scope stays '{}'.",
                    pending.target_path, thread.scope_folder
                )
            }
            "widen_scope" => {
                let new_scope = pending
                    .target_path
                    .rsplit_once('/')
                    .map_or_else(|| ".".to_string(), |(dir, _)| dir.to_string());
                thread.scope_folder = ScopeHelpers::normalize_rel_folder(&new_scope);
                format!(
                    "Widened thread scope to '{}' to cover '{}'.",
                    thread.scope_folder, pending.target_path
                )
            }
            _ => format!("Denied out-of-scope write to '{}'.", pending.target_path),
        };

        thread.messages.push(ThreadMessage {
            id: Uuid::new_v4().to_string(),
            role: "system_note".to_string(),
            text: note,
            scope_folder: thread.scope_folder.clone(),
        });

        Ok(Json(thread.clone()))
    }

    async fn stage_bisect(
        State(state): State<Arc<SharedState>>,
        AxumPath(thread_id): AxumPath<String>,
        Json(body): Json<StageBisectBody>,
    ) -> Result<Json<ScopedThread>, BackendError> {
        let mut threads = state.threads.write().await;
        let thread = threads
            .iter_mut()
            .find(|t| t.id == thread_id)
            .ok_or_else(|| BackendError::NotFound {
                item: format!("thread {thread_id}"),
            })?;

        let _ = BisectHelpers::stage_item_update(
            thread,
            StageItemUpdateInput {
                item_id: body.item_id,
                draft_answer: body.draft_answer,
                comment: body.comment,
                locked: body.locked,
            },
        );
        if let Some(idx) = body.active_item_index
            && idx < thread.review_queue.len()
        {
            thread.active_item_index = idx;
        }
        Ok(Json(thread.clone()))
    }

    async fn expand_bisect(
        State(state): State<Arc<SharedState>>,
        AxumPath(thread_id): AxumPath<String>,
        Json(body): Json<ExpandBisectBody>,
    ) -> Result<Json<ScopedThread>, BackendError> {
        let (target_item, scope_folder, goal) = {
            let threads = state.threads.read().await;
            let thread = threads.iter().find(|t| t.id == thread_id).ok_or_else(|| {
                BackendError::NotFound {
                    item: format!("thread {thread_id}"),
                }
            })?;
            let item = thread
                .review_queue
                .iter()
                .find(|i| i.id == body.item_id)
                .cloned();
            (item, thread.scope_folder.clone(), thread.goal.clone())
        };

        let mut live_subitems = Vec::new();
        if ConfigHelpers::uses_model(&body.config.source)
            && let Some(item) = &target_item
        {
            let raw_chain =
                ScopeHelpers::collect_agents_chain(&state.workspace_root, &scope_folder);
            let pairs: Vec<(String, String)> = raw_chain
                .iter()
                .map(|(p, c, _)| (p.clone(), c.clone()))
                .collect();
            let system_prompt = ConfigHelpers::compile_system_prompt(&CompilePromptInput {
                config: &body.config,
                goal: &goal,
                scope_folder: &scope_folder,
                agents_chain: &pairs,
            });
            let schema = QueueHelpers::subitems_schema();
            let user_prompt = QueueHelpers::subitems_prompt(item, body.question.as_deref());
            if let Ok(val) = Self::ask_model(&state, &system_prompt, &user_prompt, &schema).await {
                live_subitems = QueueHelpers::parse_subitems(&val, item);
            }
        }

        let mut threads = state.threads.write().await;
        let thread = threads
            .iter_mut()
            .find(|t| t.id == thread_id)
            .ok_or_else(|| BackendError::NotFound {
                item: format!("thread {thread_id}"),
            })?;

        if live_subitems.is_empty() {
            let _ = BisectHelpers::bisect_item_in_place(
                thread,
                &body.item_id,
                body.question.as_deref(),
            );
        } else {
            let _ = BisectHelpers::replace_item_with_subitems(thread, &body.item_id, live_subitems);
        }
        Ok(Json(thread.clone()))
    }

    async fn submit_bisect(
        State(state): State<Arc<SharedState>>,
        AxumPath(thread_id): AxumPath<String>,
    ) -> Result<Json<ScopedThread>, BackendError> {
        let mut threads = state.threads.write().await;
        let thread = threads
            .iter_mut()
            .find(|t| t.id == thread_id)
            .ok_or_else(|| BackendError::NotFound {
                item: format!("thread {thread_id}"),
            })?;

        QueueHelpers::submit(&state.workspace_root, thread)?;
        Ok(Json(thread.clone()))
    }

    async fn list_providers(State(state): State<Arc<SharedState>>) -> Json<Vec<ConnectedProvider>> {
        let conns = state.connections.read().await;
        Json(conns.clone())
    }

    async fn connect_api_key(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<ApiKeyConnectBody>,
    ) -> Result<Json<ConnectedProvider>, BackendError> {
        let provider: ProviderId = body
            .provider
            .parse()
            .map_err(|_| BackendError::BadRequest {
                reason: "provider must be 'openai' or 'anthropic'".to_string(),
            })?;
        if body.api_key.trim().is_empty() {
            return Err(BackendError::BadRequest {
                reason: "apiKey is required".to_string(),
            });
        }
        let conn = ConnectedProvider {
            id: Uuid::new_v4().to_string(),
            provider: provider.as_str().to_string(),
            endpoint: body.endpoint.unwrap_or_else(|| "api".to_string()),
            auth_kind: "api_key".to_string(),
            account_id: None,
            status: "connected".to_string(),
            access_token: body.api_key.trim().to_string(),
            refresh_token: None,
        };
        state.connections.write().await.push(conn.clone());
        Ok(Json(conn))
    }

    async fn start_browser_oauth(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<OAuthStartBody>,
    ) -> Result<Json<PendingBrowserOAuth>, BackendError> {
        let provider: ProviderId = body
            .provider
            .parse()
            .map_err(|_| BackendError::BadRequest {
                reason: "provider must be 'openai' or 'anthropic'".to_string(),
            })?;
        let pending = ProviderHelpers::start_browser_oauth(provider)?;
        state
            .browser_oauth
            .write()
            .await
            .insert(pending.session_id.clone(), pending.clone());
        Ok(Json(pending))
    }

    async fn complete_browser_oauth(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<OAuthCompleteBody>,
    ) -> Result<Json<ConnectedProvider>, BackendError> {
        let session = state
            .browser_oauth
            .write()
            .await
            .remove(&body.session_id)
            .ok_or_else(|| BackendError::NotFound {
                item: format!("browser oauth session {}", body.session_id),
            })?;
        let conn = ProviderHelpers::complete_browser_oauth(&CompleteBrowserOAuthInput {
            session: &session,
            code: &body.code,
            client_id: &body.client_id,
        })
        .await?;
        state.connections.write().await.push(conn.clone());
        Ok(Json(conn))
    }

    async fn start_device_oauth(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<OAuthStartBody>,
    ) -> Result<Json<PendingDeviceOAuth>, BackendError> {
        let provider: ProviderId = body
            .provider
            .parse()
            .map_err(|_| BackendError::BadRequest {
                reason: "provider must be 'openai' or 'anthropic'".to_string(),
            })?;
        let pending = ProviderHelpers::start_device_oauth(provider).await?;
        state
            .device_oauth
            .write()
            .await
            .insert(pending.session_id.clone(), pending.clone());
        Ok(Json(pending))
    }

    async fn poll_device_oauth(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<OAuthDevicePollBody>,
    ) -> Result<Json<Value>, BackendError> {
        let pending = state
            .device_oauth
            .read()
            .await
            .get(&body.session_id)
            .cloned()
            .ok_or_else(|| BackendError::NotFound {
                item: format!("device oauth session {}", body.session_id),
            })?;
        let outcome = ProviderHelpers::poll_device_oauth(&pending).await?;
        if let Some(conn) = outcome {
            state.device_oauth.write().await.remove(&body.session_id);
            state.connections.write().await.push(conn.clone());
            return Ok(Json(json!({
                "status": "authorized",
                "connection": conn,
            })));
        }
        Ok(Json(json!({
            "status": "pending",
        })))
    }

    async fn list_models() -> Json<Value> {
        Json(json!({
            "models": ProviderHelpers::catalog_models(),
        }))
    }

    async fn refresh_provider(
        State(state): State<Arc<SharedState>>,
        AxumPath(conn_id): AxumPath<String>,
    ) -> Result<Json<ConnectedProvider>, BackendError> {
        let existing = state
            .connections
            .read()
            .await
            .iter()
            .find(|c| c.id == conn_id)
            .cloned()
            .ok_or_else(|| BackendError::NotFound {
                item: format!("connection {conn_id}"),
            })?;
        let refreshed = ProviderHelpers::refresh_connection(&existing).await?;
        let mut conns = state.connections.write().await;
        if let Some(slot) = conns.iter_mut().find(|c| c.id == conn_id) {
            *slot = refreshed.clone();
        }
        Ok(Json(refreshed))
    }

    async fn relay_provider_call(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<RelayTestBody>,
    ) -> Result<Json<Value>, BackendError> {
        let conn = state
            .connections
            .read()
            .await
            .iter()
            .find(|c| c.id == body.connection_id)
            .cloned()
            .ok_or_else(|| BackendError::NotFound {
                item: format!("connection {}", body.connection_id),
            })?;
        let provider: ProviderId = conn
            .provider
            .parse()
            .map_err(|_| BackendError::BadRequest {
                reason: "invalid provider".to_string(),
            })?;
        let normalized = ProviderHelpers::normalize_to_responses_wire(provider, &body.payload)?;
        let text = ProviderHelpers::relay_responses_call(&crate::providers::RelayCallInput {
            url: &body.url,
            bearer: &conn.access_token,
            provider,
            body: &normalized,
        })
        .await?;
        Ok(Json(json!({
            "text": text,
            "normalizedRequest": normalized,
        })))
    }

    async fn get_usage(State(state): State<Arc<SharedState>>) -> Json<Value> {
        let logs = state.usage_logs.read().await;
        let totals = ProviderHelpers::summarize_usage(&logs);
        Json(json!({
            "totals": totals,
            "logs": logs.clone(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{
        ContentBlock, Message, ModelResponse, Role, ScriptedClient, StopReason, Usage,
    };

    pub(super) fn repo() -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "connor-routes-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(".connor.jsonc"),
            "{ \"title\": \"Root\", \"oneLiner\": \"r\" }",
        )
        .unwrap();
        dir
    }

    pub(super) fn scripted(replies: &[&str]) -> Result<ModelHandle, String> {
        let responses = replies
            .iter()
            .map(|text| ModelResponse {
                message: Message {
                    role: Role::Assistant,
                    content: vec![ContentBlock::Text {
                        text: (*text).to_string(),
                    }],
                    raw: None,
                },
                stop: StopReason::EndTurn,
                usage: Usage::default(),
                notices: Vec::new(),
            })
            .collect();
        Ok(ModelHandle {
            settings: ModelSettings::new(
                Provider::Anthropic,
                Some("test-model".to_string()),
                "low",
            )
            .unwrap(),
            client: Arc::new(ModelClient::Scripted(ScriptedClient::new(responses))),
        })
    }

    fn scripted_turns(turns: Vec<(Vec<ContentBlock>, StopReason)>) -> Result<ModelHandle, String> {
        let responses = turns
            .into_iter()
            .map(|(content, stop)| ModelResponse {
                message: Message {
                    role: Role::Assistant,
                    content,
                    raw: None,
                },
                stop,
                usage: Usage::default(),
                notices: Vec::new(),
            })
            .collect();
        Ok(ModelHandle {
            settings: ModelSettings::new(
                Provider::Anthropic,
                Some("test-model".to_string()),
                "low",
            )
            .unwrap(),
            client: Arc::new(ModelClient::Scripted(ScriptedClient::new(responses))),
        })
    }

    fn generate_body() -> Json<GenerateBody> {
        Json(GenerateBody {
            goal: "Ship it".to_string(),
            scope_folder: ".".to_string(),
            config: HarnessConfig::default(),
        })
    }

    #[tokio::test]
    async fn a_new_workspace_has_no_goal() {
        let state = SharedState::new(repo(), Err("no key".to_string()));
        let threads = state.threads.read().await;
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].goal, "");
    }

    #[tokio::test]
    async fn health_reports_the_model_or_why_not() {
        let ok = RouteHelpers::health(State(SharedState::new(repo(), scripted(&[])))).await;
        assert_eq!(
            ok.0["model"],
            json!({ "ok": true, "detail": "anthropic test-model" })
        );
        let missing =
            RouteHelpers::health(State(SharedState::new(repo(), Err("no key".to_string())))).await;
        assert_eq!(
            missing.0["model"],
            json!({ "ok": false, "detail": "no key" })
        );
    }

    #[tokio::test]
    async fn health_reports_how_the_last_model_call_ended() {
        let state = SharedState::new(repo(), scripted(&[]));
        state.note_model_call(Some("HTTP 401".to_string()));
        let failed = RouteHelpers::health(State(Arc::clone(&state))).await;
        assert_eq!(failed.0["model"]["lastCall"], "failed");
        assert_eq!(failed.0["model"]["lastError"], "HTTP 401");
        state.note_model_call(None);
        let fine = RouteHelpers::health(State(state)).await;
        assert_eq!(fine.0["model"]["lastCall"], "ok");
        assert!(fine.0["model"].get("lastError").is_none());
    }

    #[tokio::test]
    async fn generate_overlays_the_model_summary() {
        let state = SharedState::new(
            repo(),
            scripted(&[r#"{"oneLiner":"One","paragraph":"Para","spec":["a","b"]}"#]),
        );
        let graph = RouteHelpers::generate_graph(State(state), generate_body())
            .await
            .unwrap()
            .0;
        assert!(graph.source.starts_with("model"));
        let root = graph.nodes.iter().find(|n| n.folder == ".").unwrap();
        assert_eq!((root.one_liner.as_str(), root.spec.len()), ("One", 2));
    }

    /// A session-key client: one chart summary reply (the key never reaches it).
    fn login_client(_: Provider) -> ModelClient {
        ModelClient::Scripted(ScriptedClient::new(vec![ModelResponse {
            message: Message {
                role: Role::Assistant,
                content: vec![ContentBlock::Text {
                    text: r#"{"oneLiner":"From login","paragraph":"P","spec":[]}"#.to_string(),
                }],
                raw: None,
            },
            stop: StopReason::EndTurn,
            usage: Usage::default(),
            notices: Vec::new(),
        }]))
    }

    fn scripted_requests(client: &ModelClient) -> usize {
        match client {
            ModelClient::Scripted(client) => client.requests().len(),
            _ => panic!("not a scripted client"),
        }
    }

    #[tokio::test]
    async fn chart_asks_use_a_login_key_set_after_startup() {
        let startup = scripted(&[]);
        let startup_client = Arc::clone(&startup.as_ref().unwrap().client);
        let state = SharedState::with_models(
            repo(),
            startup,
            ModelPool::offline_with_fake_build(login_client),
        );
        state
            .models
            .set_session_key(Provider::Anthropic, "sk-test-login")
            .unwrap();
        let graph = RouteHelpers::generate_graph(State(Arc::clone(&state)), generate_body())
            .await
            .unwrap()
            .0;
        assert!(graph.source.starts_with("model"), "{:?}", graph.warning);
        let root = graph.nodes.iter().find(|n| n.folder == ".").unwrap();
        assert_eq!(root.one_liner, "From login");
        // The session-key client got the ask; the startup client did not.
        let login = state.models.client(Provider::Anthropic).unwrap();
        assert!(!Arc::ptr_eq(&login, &startup_client));
        assert_eq!(scripted_requests(&login), 1);
        assert_eq!(scripted_requests(&startup_client), 0);
    }

    #[tokio::test]
    async fn chart_asks_work_once_the_default_provider_gets_a_login_key() {
        let state = SharedState::with_models(
            repo(),
            Err("no key".to_string()),
            ModelPool::offline_with_fake_build(login_client),
        );
        let graph = RouteHelpers::generate_graph(State(Arc::clone(&state)), generate_body())
            .await
            .unwrap()
            .0;
        assert!(graph.source.starts_with("repo-static"));
        // The configured default comes from the environment of the test run.
        let Ok(settings) = ModelSettings::from_env() else {
            return;
        };
        state
            .models
            .set_session_key(settings.provider, "sk-test-login")
            .unwrap();
        let graph = RouteHelpers::generate_graph(State(Arc::clone(&state)), generate_body())
            .await
            .unwrap()
            .0;
        assert!(graph.source.starts_with("model"), "{:?}", graph.warning);
        let health = RouteHelpers::health(State(state)).await;
        assert_eq!(health.0["model"]["ok"], true);
        assert!(!health.0.to_string().contains("sk-test-login"));
    }

    #[tokio::test]
    async fn generate_without_a_model_warns_and_stays_static() {
        let state = SharedState::new(repo(), Err("ANTHROPIC_API_KEY is not set".to_string()));
        let graph = RouteHelpers::generate_graph(State(state), generate_body())
            .await
            .unwrap()
            .0;
        assert!(graph.source.starts_with("repo-static"));
        assert_eq!(
            graph.warning.as_deref(),
            Some("model unavailable: ANTHROPIC_API_KEY is not set")
        );
    }

    #[tokio::test]
    async fn chat_turn_adds_model_review_items() {
        let reply = r#"{"assistantReply":"Plan ready","items":[
            {"title":"Add test","prompt":"Write a test","options":["Approve"],"targetFiles":["a.rs"]},
            {"title":"Fix bug","prompt":"Fix it","options":[],"targetFiles":[]}]}"#;
        let state = SharedState::new(repo(), scripted(&[reply]));
        let thread_id = state.threads.read().await[0].id.clone();
        let thread = RouteHelpers::chat_turn(
            State(state),
            AxumPath(thread_id),
            Json(ChatTurnBody {
                message: "do it".to_string(),
                target_write_path: None,
                config: HarnessConfig::default(),
            }),
        )
        .await
        .unwrap()
        .0;
        // The queue starts empty; the model's items are numbered from 1.
        let added = &thread.review_queue[..];
        let titles: Vec<&str> = added.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(titles, ["1. Add test", "2. Fix bug"]);
        assert_eq!(added[1].options, ["Approve", "Revise", "Skip"]);
    }

    #[tokio::test]
    async fn agent_thread_pauses_on_out_of_scope_write_and_resumes() {
        let root = repo();
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::create_dir_all(root.join("b")).unwrap();
        let write = ContentBlock::ToolUse {
            id: "c1".to_string(),
            name: "write_file".to_string(),
            input: json!({ "path": "b/x.txt", "content": "hi" }),
        };
        let done = ContentBlock::Text {
            text: "done".to_string(),
        };
        let state = SharedState::new(
            root.clone(),
            scripted_turns(vec![
                (vec![write], StopReason::ToolUse),
                (vec![done], StopReason::EndTurn),
            ]),
        );
        let created = RouteHelpers::create_agent_thread(
            State(Arc::clone(&state)),
            Json(agent::CreateAgentThreadBody {
                scope: "a".to_string(),
                goal: "g".to_string(),
                worktree: None,
                provider: None,
                model: None,
            }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(
            (created.scope.as_str(), created.model.as_str()),
            ("a", "test-model")
        );

        let paused = RouteHelpers::send_agent_message(
            State(Arc::clone(&state)),
            AxumPath(created.id.clone()),
            Json(agent::AgentSendBody {
                text: "write b".to_string(),
                images: Vec::new(),
            }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(paused.end, "paused");
        assert!(paused.thread.pending.is_some());
        assert!(!root.join("b/x.txt").exists());

        let done = RouteHelpers::decide_agent_permission(
            State(Arc::clone(&state)),
            AxumPath(created.id.clone()),
            Json(agent::AgentDecisionBody {
                decision: crate::agent::Decision::AllowOnce,
            }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(done.end, "done");
        assert_eq!(std::fs::read_to_string(root.join("b/x.txt")).unwrap(), "hi");
        let kinds: Vec<String> = done
            .thread
            .transcript
            .iter()
            .map(|e| {
                serde_json::to_value(e).unwrap()["kind"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert_eq!(kinds, ["user", "tool_call", "tool_result", "assistant"]);

        let listed = RouteHelpers::list_agent_threads(State(Arc::clone(&state)))
            .await
            .unwrap()
            .0;
        assert_eq!(listed.len(), 1);
        let reloaded = RouteHelpers::get_agent_thread(State(state), AxumPath(created.id))
            .await
            .unwrap()
            .0;
        assert!(reloaded.pending.is_none());
        assert_eq!(reloaded.transcript.len(), 4);
    }

    #[tokio::test]
    async fn agent_plan_and_bang_command_routes() {
        let root = repo();
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::write(root.join("a/f.txt"), "x").unwrap();
        let state = SharedState::new(root.clone(), scripted_turns(vec![]));
        let created = RouteHelpers::create_agent_thread(
            State(Arc::clone(&state)),
            Json(agent::CreateAgentThreadBody {
                scope: "a".to_string(),
                goal: "g".to_string(),
                worktree: Some(false),
                provider: None,
                model: None,
            }),
        )
        .await
        .unwrap()
        .0;
        assert!(!created.plan && created.todos.is_empty());
        let id = created.id;
        let command = |argv: &[&str]| {
            Json(agent::AgentCommandBody {
                argv: argv.iter().map(|s| (*s).to_string()).collect(),
            })
        };

        let ran = RouteHelpers::run_agent_command(
            State(Arc::clone(&state)),
            AxumPath(id.clone()),
            command(&["ls", "a"]),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(ran.end, "done");
        // The `[command]` note shows as the command and its result, as it ran.
        let n = ran.thread.transcript.len();
        assert!(
            matches!(
                &ran.thread.transcript[n - 3..],
                [
                    agent::TranscriptEntry::User { text },
                    agent::TranscriptEntry::ToolCall { name, .. },
                    agent::TranscriptEntry::ToolResult { content, is_error: false, .. },
                ] if text == "! ls a" && name == "run_command" && content.contains("exit 0\n")
            ),
            "{:?}",
            ran.thread.transcript
        );

        let paused = RouteHelpers::run_agent_command(
            State(Arc::clone(&state)),
            AxumPath(id.clone()),
            command(&["touch", "a/new.txt"]),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(paused.end, "paused");
        assert!(paused.thread.pending.is_some());
        let resumed = RouteHelpers::decide_agent_permission(
            State(Arc::clone(&state)),
            AxumPath(id.clone()),
            Json(agent::AgentDecisionBody {
                decision: crate::agent::Decision::AllowOnce,
            }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(resumed.end, "done");
        assert!(root.join("a/new.txt").exists());

        let planned = RouteHelpers::set_agent_plan(
            State(Arc::clone(&state)),
            AxumPath(id.clone()),
            Json(agent::AgentPlanBody { on: true }),
        )
        .await
        .unwrap()
        .0;
        assert!(planned.plan);
        let refused = RouteHelpers::run_agent_command(
            State(Arc::clone(&state)),
            AxumPath(id.clone()),
            command(&["touch", "a/other.txt"]),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(refused.end, "done");
        assert!(refused.thread.plan && !root.join("a/other.txt").exists());
        // The plan mode notice is logged: the reopened thread shows the same lines.
        assert!(refused.thread.transcript.iter().any(|e| matches!(
            e,
            agent::TranscriptEntry::Event { event: crate::agent::AgentEvent::Notice { text } }
                if text.contains("plan mode is on")
        )));
        let reopened =
            RouteHelpers::get_agent_thread(State(Arc::clone(&state)), AxumPath(id.clone()))
                .await
                .unwrap()
                .0;
        assert_eq!(reopened.transcript, refused.thread.transcript);

        let empty = RouteHelpers::run_agent_command(State(state), AxumPath(id), command(&[]))
            .await
            .unwrap_err();
        assert!(matches!(empty, BackendError::BadRequest { .. }));
    }

    #[tokio::test]
    async fn agent_api_needs_a_model_and_a_real_scope() {
        let state = SharedState::new(repo(), Err("no key".to_string()));
        let body = || {
            Json(agent::CreateAgentThreadBody {
                scope: ".".to_string(),
                goal: String::new(),
                worktree: None,
                provider: None,
                model: None,
            })
        };
        let err = RouteHelpers::create_agent_thread(State(state), body())
            .await
            .unwrap_err();
        assert!(matches!(err, BackendError::ModelUnavailable { .. }));
        let state = SharedState::new(repo(), scripted(&[]));
        let err = RouteHelpers::create_agent_thread(
            State(state),
            Json(agent::CreateAgentThreadBody {
                scope: "nope".to_string(),
                goal: String::new(),
                worktree: None,
                provider: None,
                model: None,
            }),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, BackendError::BadRequest { .. }));
    }

    fn text_reply(text: &str) -> ModelResponse {
        ModelResponse {
            message: Message {
                role: Role::Assistant,
                content: vec![ContentBlock::Text {
                    text: text.to_string(),
                }],
                raw: None,
            },
            stop: StopReason::EndTurn,
            usage: Usage::default(),
            notices: Vec::new(),
        }
    }

    /// A scripted client for `provider` in the pool; returns it to read its requests.
    fn add_client(state: &SharedState, provider: Provider, replies: &[&str]) -> Arc<ModelClient> {
        let client = Arc::new(ModelClient::Scripted(ScriptedClient::new(
            replies.iter().map(|r| text_reply(r)).collect(),
        )));
        state.models.insert(provider, Arc::clone(&client));
        client
    }

    fn calls(client: &ModelClient) -> usize {
        match client {
            ModelClient::Scripted(s) => s.requests().len(),
            _ => 0,
        }
    }

    fn create_body(
        provider: Option<&str>,
        model: Option<&str>,
    ) -> Json<agent::CreateAgentThreadBody> {
        Json(agent::CreateAgentThreadBody {
            scope: ".".to_string(),
            goal: "g".to_string(),
            worktree: Some(false),
            provider: provider.map(str::to_string),
            model: model.map(str::to_string),
        })
    }

    async fn send(
        state: &Arc<SharedState>,
        id: &str,
        text: &str,
    ) -> Result<agent::AgentRunResponse, BackendError> {
        RouteHelpers::send_agent_message(
            State(Arc::clone(state)),
            AxumPath(id.to_string()),
            Json(agent::AgentSendBody {
                text: text.to_string(),
                images: Vec::new(),
            }),
        )
        .await
        .map(|j| j.0)
    }

    #[tokio::test]
    async fn images_are_sent_saved_and_served() {
        use axum::response::IntoResponse;
        use base64::Engine;
        let state = SharedState::new(repo(), scripted(&["a picture"]));
        let created =
            RouteHelpers::create_agent_thread(State(Arc::clone(&state)), create_body(None, None))
                .await
                .unwrap()
                .0;
        // A 2x3 PNG header: enough for the type and size checks.
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
        png.extend(b"IHDR");
        png.extend(2u32.to_be_bytes());
        png.extend(3u32.to_be_bytes());
        png.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
        let data = base64::engine::general_purpose::STANDARD.encode(&png);
        let image = |data: String| agent::AgentImageBody {
            media_type: Some("image/png".to_string()),
            data,
            name: Some("shot.png".to_string()),
        };
        let bad = RouteHelpers::send_agent_message(
            State(Arc::clone(&state)),
            AxumPath(created.id.clone()),
            Json(agent::AgentSendBody {
                text: "x".to_string(),
                images: vec![image(
                    base64::engine::general_purpose::STANDARD.encode("text"),
                )],
            }),
        )
        .await
        .unwrap_err();
        assert!(matches!(bad, BackendError::BadRequest { .. }), "{bad}");
        let run = RouteHelpers::send_agent_message(
            State(Arc::clone(&state)),
            AxumPath(created.id.clone()),
            Json(agent::AgentSendBody {
                text: "what is this?".to_string(),
                images: vec![image(format!("data:image/png;base64,{data}"))],
            }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(run.end, "done");
        let agent::TranscriptEntry::Image {
            sha256,
            media_type,
            width,
            ..
        } = &run.thread.transcript[0]
        else {
            panic!("no image entry: {:?}", run.thread.transcript);
        };
        assert_eq!((media_type.as_str(), *width), ("image/png", Some(2)));
        let served = RouteHelpers::agent_attachment(
            State(Arc::clone(&state)),
            AxumPath((created.id.clone(), sha256.clone())),
        )
        .await
        .unwrap()
        .into_response();
        assert_eq!(served.headers()["content-type"], "image/png");
        let body = axum::body::to_bytes(served.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(body.as_ref(), png.as_slice());
        let missing = RouteHelpers::agent_attachment(
            State(Arc::clone(&state)),
            AxumPath((created.id.clone(), "0".repeat(64))),
        )
        .await
        .unwrap_err();
        assert!(matches!(missing, BackendError::NotFound { .. }));
    }

    #[tokio::test]
    async fn thread_runs_on_its_own_provider_and_model() {
        let state = SharedState::new(repo(), scripted(&[]));
        let err = RouteHelpers::create_agent_thread(
            State(Arc::clone(&state)),
            create_body(Some("openrouter"), Some("openai/gpt-5-nano")),
        )
        .await
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            BackendError::BadRequest {
                reason: "no key for openrouter; set OPENROUTER_API_KEY".to_string()
            }
            .to_string()
        );

        let router = add_client(&state, Provider::OpenRouter, &["from openrouter"]);
        let created = RouteHelpers::create_agent_thread(
            State(Arc::clone(&state)),
            create_body(Some("openrouter"), Some("openai/gpt-5-nano")),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(
            (created.provider.as_str(), created.model.as_str()),
            ("openrouter", "openai/gpt-5-nano")
        );
        let run = send(&state, &created.id, "hi").await.unwrap();
        assert_eq!(run.end, "done");
        assert_eq!(calls(&router), 1);

        // The default (provider only → its first curated model when not the default's).
        let default =
            RouteHelpers::create_agent_thread(State(Arc::clone(&state)), create_body(None, None))
                .await
                .unwrap()
                .0;
        assert_eq!(
            (default.provider.as_str(), default.model.as_str()),
            ("anthropic", "test-model")
        );
        let only_provider = RouteHelpers::create_agent_thread(
            State(Arc::clone(&state)),
            create_body(Some("openrouter"), None),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(only_provider.model, "anthropic/claude-sonnet-5-5");
        let bad = RouteHelpers::create_agent_thread(
            State(Arc::clone(&state)),
            create_body(Some("gemini"), None),
        )
        .await
        .unwrap_err();
        assert!(matches!(bad, BackendError::BadRequest { .. }));
    }

    #[tokio::test]
    async fn model_route_switches_the_client_and_missing_key_is_400() {
        let state = SharedState::new(repo(), Err("no default".to_string()));
        let router = add_client(&state, Provider::OpenRouter, &["one"]);
        let openai = add_client(&state, Provider::OpenAi, &["two"]);
        let created = RouteHelpers::create_agent_thread(
            State(Arc::clone(&state)),
            create_body(Some("openrouter"), Some("google/gemini-2.5-pro")),
        )
        .await
        .unwrap()
        .0;
        send(&state, &created.id, "first").await.unwrap();

        let switched = RouteHelpers::set_agent_model(
            State(Arc::clone(&state)),
            AxumPath(created.id.clone()),
            Json(agent::AgentModelBody {
                provider: "openai".to_string(),
                model: "gpt-5-mini".to_string(),
            }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(
            (switched.provider.as_str(), switched.model.as_str()),
            ("openai", "gpt-5-mini")
        );
        let run = send(&state, &created.id, "second").await.unwrap();
        assert_eq!(run.thread.model, "gpt-5-mini");
        assert_eq!((calls(&router), calls(&openai)), (1, 1));
        // The history goes to the new model as it is.
        if let ModelClient::Scripted(s) = &*openai {
            assert_eq!(s.requests()[0].messages.len(), 3);
        }
        let listed = RouteHelpers::list_agent_threads(State(Arc::clone(&state)))
            .await
            .unwrap()
            .0;
        assert_eq!(listed[0].header.model, "gpt-5-mini");

        let no_key = RouteHelpers::set_agent_model(
            State(Arc::clone(&state)),
            AxumPath(created.id.clone()),
            Json(agent::AgentModelBody {
                provider: "anthropic".to_string(),
                model: "claude-haiku-5-5".to_string(),
            }),
        )
        .await
        .unwrap_err();
        assert!(
            no_key
                .to_string()
                .contains("no key for anthropic; set ANTHROPIC_API_KEY")
        );

        // A thread saved for a provider that has no key now: the run is a 400.
        let root = RouteHelpers::canonical_root(&state).unwrap();
        let store = crate::agent::ThreadStore::new(&root);
        let (header, _, _) = store.load(&created.id).unwrap();
        store
            .set_header(&crate::agent::ThreadHeader {
                provider: "anthropic".to_string(),
                model: "claude-haiku-5-5".to_string(),
                ..header
            })
            .unwrap();
        let err = send(&state, &created.id, "third").await.unwrap_err();
        assert!(matches!(err, BackendError::BadRequest { .. }));
        assert!(
            err.to_string()
                .contains("no key for anthropic; set ANTHROPIC_API_KEY")
        );
    }

    #[tokio::test]
    async fn effort_route_stores_a_per_thread_effort_and_status_shows_it() {
        let state = SharedState::new(repo(), scripted(&["hi"]));
        add_client(&state, Provider::OpenRouter, &[]);
        let created =
            RouteHelpers::create_agent_thread(State(Arc::clone(&state)), create_body(None, None))
                .await
                .unwrap()
                .0;
        assert_eq!(created.effort, None);
        let effort = |id: &str, effort: &str| {
            RouteHelpers::set_agent_effort(
                State(Arc::clone(&state)),
                AxumPath(id.to_string()),
                Json(agent::AgentEffortBody {
                    effort: effort.to_string(),
                }),
            )
        };
        let set = effort(&created.id, "Low").await.unwrap().0;
        assert_eq!(set.effort.as_deref(), Some("low"));
        let bad = effort(&created.id, "turbo").await.unwrap_err();
        assert!(matches!(bad, BackendError::BadRequest { .. }));
        // Saved on the thread: a reload and a model switch keep it.
        let root = RouteHelpers::canonical_root(&state).unwrap();
        let (header, _, _) = crate::agent::ThreadStore::new(&root)
            .load(&created.id)
            .unwrap();
        assert_eq!(header.effort.as_deref(), Some("low"));
        send(&state, &created.id, "go").await.unwrap();

        let status = RouteHelpers::agent_thread_status(
            State(Arc::clone(&state)),
            AxumPath(created.id.clone()),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(status.effort.as_deref(), Some("low"));
        assert!(status.effort_set);
        assert_eq!(status.compact_at_tokens, 150_000);

        // OpenRouter ignores effort, so setting one is refused.
        let other = RouteHelpers::create_agent_thread(
            State(Arc::clone(&state)),
            create_body(Some("openrouter"), Some("openai/gpt-5-nano")),
        )
        .await
        .unwrap()
        .0;
        let refused = effort(&other.id, "low").await.unwrap_err();
        assert!(refused.to_string().contains("no reasoning effort"));
    }

    #[tokio::test]
    async fn models_route_lists_keyed_providers_and_the_default() {
        let state = SharedState::new(repo(), scripted(&[]));
        add_client(&state, Provider::OpenRouter, &[]);
        let models = RouteHelpers::list_agent_models(State(state)).await.0;
        let value = serde_json::to_value(&models).unwrap();
        assert_eq!(
            value["default"],
            json!({ "provider": "anthropic", "model": "test-model" })
        );
        assert_eq!(value["providers"], json!(["anthropic", "openrouter"]));
        assert_eq!(
            value["available"][0],
            json!({ "provider": "anthropic", "model": "test-model", "label": "test-model (default)" })
        );
        let ids: Vec<&str> = models.available.iter().map(|o| o.model.as_str()).collect();
        assert!(ids.contains(&"claude-haiku-5-5"));
        assert!(ids.contains(&"google/gemini-2.5-pro"));
        assert!(!ids.contains(&"gpt-5"));
    }

    #[tokio::test]
    async fn fork_takes_a_model_and_pending_context_is_editable() {
        let state = SharedState::new(repo(), scripted(&["done"]));
        add_client(&state, Provider::OpenRouter, &[]);
        let created =
            RouteHelpers::create_agent_thread(State(Arc::clone(&state)), create_body(None, None))
                .await
                .unwrap()
                .0;
        let with_context = RouteHelpers::add_agent_context(
            State(Arc::clone(&state)),
            AxumPath(created.id.clone()),
            Json(agent::AgentMessageBody {
                text: "node a".to_string(),
            }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(with_context.pending_context.as_deref(), Some("node a"));
        let replace = |text: &str| {
            RouteHelpers::replace_agent_context(
                State(Arc::clone(&state)),
                AxumPath(created.id.clone()),
                Json(agent::AgentContextBody {
                    text: text.to_string(),
                }),
            )
        };
        let edited = replace("node a and b").await.unwrap().0;
        assert_eq!(edited.pending_context.as_deref(), Some("node a and b"));
        let reloaded =
            RouteHelpers::get_agent_thread(State(Arc::clone(&state)), AxumPath(created.id.clone()))
                .await
                .unwrap()
                .0;
        assert_eq!(reloaded.pending_context.as_deref(), Some("node a and b"));
        let removed = replace("").await.unwrap().0;
        assert_eq!(removed.pending_context, None);
        let _ = replace("final context").await.unwrap();
        let run = send(&state, &created.id, "go").await.unwrap();
        assert_eq!(run.thread.pending_context, None);
        let first_user = serde_json::to_value(&run.thread.transcript[0]).unwrap();
        assert_eq!(first_user["text"], "[context] final context");

        let forked = RouteHelpers::fork_agent_thread(
            State(Arc::clone(&state)),
            AxumPath(created.id.clone()),
            Json(agent::AgentForkBody {
                keep: None,
                scope: None,
                goal: None,
                mode: None,
                provider: Some("openrouter".to_string()),
                model: Some("anthropic/claude-haiku-5-5".to_string()),
            }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(
            (forked.provider.as_str(), forked.model.as_str()),
            ("openrouter", "anthropic/claude-haiku-5-5")
        );
        let inherited = RouteHelpers::fork_agent_thread(
            State(Arc::clone(&state)),
            AxumPath(forked.id.clone()),
            Json(agent::AgentForkBody {
                keep: None,
                scope: None,
                goal: None,
                mode: None,
                provider: None,
                model: None,
            }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(inherited.model, "anthropic/claude-haiku-5-5");
    }

    fn node_payload(folder: &str) -> ExpandNodePayload {
        ExpandNodePayload {
            title: "Core".to_string(),
            one_liner: "core".to_string(),
            paragraph: "p".to_string(),
            spec: vec!["s".to_string()],
            folder: Some(folder.to_string()),
        }
    }

    #[tokio::test]
    async fn expand_uses_model_children_with_safe_folder_names() {
        let reply = r#"{"children":[
            {"name":"../Evil Name/","title":"Parser","oneLiner":"parses","paragraph":"p","spec":["x"]},
            {"name":"","title":"Writer","oneLiner":"writes","paragraph":"p","spec":[]}]}"#;
        let state = SharedState::new(repo(), scripted(&[reply]));
        let out = RouteHelpers::expand_node(
            State(state),
            Json(ExpandBody {
                goal: "g".to_string(),
                config: HarnessConfig::default(),
                node: node_payload("core"),
            }),
        )
        .await
        .0;
        assert_eq!(out["source"], "model");
        let folders: Vec<&str> = out["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["folder"].as_str().unwrap())
            .collect();
        assert_eq!(folders, ["core/evil-name", "core/part-2"]);
    }

    #[tokio::test]
    async fn expand_falls_back_with_a_warning() {
        let state = SharedState::new(repo(), Err("no key".to_string()));
        let out = RouteHelpers::expand_node(
            State(state),
            Json(ExpandBody {
                goal: String::new(),
                config: HarnessConfig::default(),
                node: node_payload("core"),
            }),
        )
        .await
        .0;
        assert_eq!(out["source"], "deterministic");
        assert_eq!(out["warning"], "model unavailable: no key");
        assert_eq!(out["nodes"].as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn revise_saves_model_text_and_keeps_other_connor_fields() {
        let root = repo();
        std::fs::create_dir_all(root.join("core")).unwrap();
        std::fs::write(
            root.join("core/.connor.jsonc"),
            r#"{ "title": "Core", "oneLiner": "old", "declaredDeps": ["lib"] }"#,
        )
        .unwrap();
        let reply = r#"{"title":"Core","oneLiner":"Parses config files","paragraph":"New para","spec":["one"]}"#;
        let state = SharedState::new(root.clone(), scripted(&[reply]));
        let out = RouteHelpers::revise_node(
            State(state),
            Json(ReviseBody {
                goal: String::new(),
                config: HarnessConfig::default(),
                node: node_payload("core"),
                comments: vec!["be specific".to_string()],
            }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(
            (out["source"].as_str(), out["node"]["oneLiner"].as_str()),
            (Some("model"), Some("Parses config files"))
        );
        let meta = ScopeHelpers::read_connor_meta(&root, "core")
            .unwrap()
            .unwrap();
        assert_eq!(meta.one_liner.as_deref(), Some("Parses config files"));
        assert_eq!(meta.declared_deps, ["lib"]);
        assert_eq!(meta.status, Some(ComponentStatus::Draft));
    }

    #[tokio::test]
    async fn revise_refuses_a_folder_outside_the_repo() {
        let root = repo();
        let outside = root.parent().unwrap().join(format!(
            "{}-outside",
            root.file_name().unwrap().to_string_lossy()
        ));
        let relative = format!("../{}", outside.file_name().unwrap().to_string_lossy());
        for folder in [relative.as_str(), outside.to_str().unwrap(), "a/../../x"] {
            let state = SharedState::new(root.clone(), scripted(&[]));
            let result = RouteHelpers::revise_node(
                State(state),
                Json(ReviseBody {
                    goal: String::new(),
                    config: HarnessConfig::default(),
                    node: node_payload(folder),
                    comments: vec!["x".to_string()],
                }),
            )
            .await;
            assert!(
                matches!(result, Err(BackendError::InvalidPath { .. })),
                "{folder}"
            );
        }
        assert!(!outside.exists(), "nothing is written outside the repo");
    }

    #[tokio::test]
    async fn check_route_reports_intents_specs_and_findings() {
        let root = repo();
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::write(
            root.join("a/.connor.jsonc"),
            "{ \"title\": \"A\", \"oneLiner\": \"a\" }",
        )
        .unwrap();
        std::fs::write(
            root.join("a/.connor.md"),
            "# A\n\n```connor\ncomponent a\nuses .\nnever b\nflow f\n  a -> .\n```\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("b")).unwrap();
        std::fs::write(root.join("b/Cargo.toml"), "").unwrap();
        let state = SharedState::new(root, Err("no model".to_string()));
        let out = RouteHelpers::run_check(State(state), Query(CheckQuery::default()))
            .await
            .unwrap()
            .0;
        let a = out["intents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["component"] == "a")
            .unwrap();
        assert_eq!(
            (a["uses"].clone(), a["never"].clone()),
            (json!(["."]), json!(["b"]))
        );
        assert_eq!(out["specs"][0]["flows"][0]["name"], "f");
        let codes: Vec<&str> = out["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["code"].as_str().unwrap())
            .collect();
        assert!(codes.contains(&"C0001"), "{codes:?}"); // b/Cargo.toml without .connor.jsonc
    }

    #[tokio::test]
    async fn web_state_survives_a_restart() {
        let root = repo();
        let state = SharedState::new(root.clone(), Err("no model".to_string()));
        let created = RouteHelpers::create_thread(
            State(Arc::clone(&state)),
            Json(CreateThreadBody {
                title: "Saved".to_string(),
                scope_folder: "a".to_string(),
                goal: "g".to_string(),
            }),
        )
        .await
        .0;
        let json = PersistHelpers::snapshot(&state).await.unwrap();
        std::fs::create_dir_all(root.join(".connor-state")).unwrap();
        std::fs::write(PersistHelpers::path(&root), json).unwrap();
        let restarted = SharedState::new(root, Err("no model".to_string()));
        let threads = restarted.threads.read().await;
        assert!(
            threads
                .iter()
                .any(|t| t.id == created.id && t.title == "Saved")
        );
        assert_eq!(
            threads.len(),
            2,
            "main thread + saved thread, no duplicate main thread"
        );
    }

    #[tokio::test]
    async fn propose_edges_validates_repairs_and_stores_for_review() {
        let root = repo();
        std::fs::create_dir_all(root.join("a/src")).unwrap();
        std::fs::create_dir_all(root.join("b")).unwrap();
        std::fs::write(
            root.join("a/.connor.jsonc"),
            "{ \"title\": \"A\", \"oneLiner\": \"a\" }",
        )
        .unwrap();
        std::fs::write(
            root.join("b/.connor.jsonc"),
            "{ \"title\": \"B\", \"oneLiner\": \"b\" }",
        )
        .unwrap();
        std::fs::write(
            root.join("a/src/q.rs"),
            "fn send() {\n    queue.push(job);\n}\n",
        )
        .unwrap();
        let first = r#"{"edges":[{"to":"b","label":"jobs queue","evidence":"a/src/q.rs:99"}]}"#;
        let fixed = r#"{"edges":[{"to":"b","label":"jobs queue","evidence":"a/src/q.rs:2"}]}"#;
        let state = SharedState::new(root.clone(), scripted(&[first, fixed]));
        let out = RouteHelpers::propose_edges(
            State(Arc::clone(&state)),
            Json(ProposeEdgesBody {
                folder: "a".to_string(),
            }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(out["added"], 1, "{out}");
        assert_eq!(out["rejected"], json!([]));
        let meta = ScopeHelpers::read_connor_meta(&root, "a").unwrap().unwrap();
        assert_eq!(
            (
                meta.inferred_edges[0].evidence.as_str(),
                meta.inferred_edges[0].approved
            ),
            ("a/src/q.rs:2", false)
        );
        let _ = RouteHelpers::decide_inferred(
            State(state),
            Json(DecideInferredBody {
                folder: "a".to_string(),
                to: "b".to_string(),
                evidence: "a/src/q.rs:2".to_string(),
                approve: true,
            }),
        )
        .await
        .unwrap();
        assert!(
            ScopeHelpers::read_connor_meta(&root, "a")
                .unwrap()
                .unwrap()
                .inferred_edges[0]
                .approved
        );
    }

    /// Sends one request through the real router (path matching, extractors, error
    /// status codes) and returns the status and the JSON body (`Null` when not JSON).
    pub(super) async fn call(
        state: Arc<SharedState>,
        method: &str,
        uri: &str,
        body: Option<Value>,
    ) -> (axum::http::StatusCode, Value) {
        use tower::ServiceExt as _;
        let mut request = axum::http::Request::builder().method(method).uri(uri);
        let body = match body {
            Some(value) => {
                request = request.header("content-type", "application/json");
                axum::body::Body::from(value.to_string())
            }
            None => axum::body::Body::empty(),
        };
        let response = RouteHelpers::build_router(state, AccessGate::disabled())
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    pub(super) fn write(root: &std::path::Path, rel: &str, text: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn git(root: &std::path::Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[tokio::test]
    async fn router_serves_health_and_config_defaults() {
        let root = repo();
        let state = SharedState::new(root.clone(), Err("no key".to_string()));
        let (status, body) = call(Arc::clone(&state), "GET", "/api/health", None).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(
            body,
            json!({
                "ok": true,
                "workspaceRoot": root.display().to_string(),
                "model": { "ok": false, "detail": "no key" },
            })
        );
        let (status, body) = call(state, "GET", "/api/config/defaults", None).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        let mut keys: Vec<&String> = body.as_object().unwrap().keys().collect();
        keys.sort();
        assert_eq!(keys, ["defaultConfig", "hooks", "rules", "skills"]);
    }

    #[tokio::test]
    async fn file_api_round_trips_and_refuses_stale_saves() {
        let root = repo();
        write(&root, "a/x.txt", "one");
        let state = SharedState::new(root.clone(), Err("no model".to_string()));

        let (status, preview) =
            call(Arc::clone(&state), "GET", "/api/file?path=a/x.txt", None).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        let first_sha = ScopeHelpers::sha256_hex("one");
        assert_eq!(
            preview,
            json!({
                "path": "a/x.txt",
                "sha": first_sha,
                "size": 3,
                "binary": false,
                "truncated": false,
                "text": "one",
            })
        );

        let save = |text: &str, sha: &str| json!({ "path": "./a/x.txt", "text": text, "sha": sha });
        let (status, saved) = call(
            Arc::clone(&state),
            "PUT",
            "/api/file",
            Some(save("two", &first_sha)),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(saved, json!({ "sha": ScopeHelpers::sha256_hex("two") }));
        assert_eq!(
            std::fs::read_to_string(root.join("a/x.txt")).unwrap(),
            "two"
        );

        // The editor still holds the first SHA: the save must not overwrite "two".
        let (status, conflict) = call(
            Arc::clone(&state),
            "PUT",
            "/api/file",
            Some(save("three", &first_sha)),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::CONFLICT);
        assert!(
            conflict["error"]
                .as_str()
                .unwrap()
                .contains("changed since it was opened"),
            "{conflict}"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("a/x.txt")).unwrap(),
            "two"
        );

        // A save never creates a file.
        let (status, _) = call(
            state,
            "PUT",
            "/api/file",
            Some(json!({ "path": "a/new.txt", "text": "x", "sha": "" })),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
        assert!(!root.join("a/new.txt").exists());
    }

    #[tokio::test]
    async fn file_api_refuses_paths_outside_the_repo_and_hidden_files() {
        let root = repo();
        let name = root.file_name().unwrap().to_string_lossy().to_string();
        let outside = root.with_file_name(format!("{name}-outside.txt"));
        std::fs::write(&outside, "keep").unwrap();
        write(&root, ".env", "SECRET=1");
        write(&root, ".git/config", "[core]");
        write(&root, "a/x.txt", "x");
        let state = SharedState::new(root.clone(), Err("no model".to_string()));
        let escape = format!("../{name}-outside.txt");
        let nested_escape = format!("a/../../{name}-outside.txt");
        let absolute = outside.display().to_string();
        for bad in [
            escape.as_str(),
            nested_escape.as_str(),
            absolute.as_str(),
            ".env",
            ".git/config",
            "a",
            "",
            "a//x.txt",
        ] {
            let (status, body) = call(
                Arc::clone(&state),
                "GET",
                &format!("/api/file?path={bad}"),
                None,
            )
            .await;
            assert_eq!(status, axum::http::StatusCode::BAD_REQUEST, "GET {bad}");
            assert!(
                body["error"].as_str().unwrap().starts_with("invalid path"),
                "{bad}: {body}"
            );
            let sha = ScopeHelpers::sha256_hex("keep");
            let (status, _) = call(
                Arc::clone(&state),
                "PUT",
                "/api/file",
                Some(json!({ "path": bad, "text": "pwned", "sha": sha })),
            )
            .await;
            assert_eq!(status, axum::http::StatusCode::BAD_REQUEST, "PUT {bad}");
        }
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
        assert_eq!(
            std::fs::read_to_string(root.join(".env")).unwrap(),
            "SECRET=1"
        );
        let _ = std::fs::remove_file(outside);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn file_api_refuses_symlinks_that_leave_the_repo() {
        let root = repo();
        let name = root.file_name().unwrap().to_string_lossy().to_string();
        let outside_dir = root.with_file_name(format!("{name}-outside"));
        std::fs::create_dir_all(&outside_dir).unwrap();
        std::fs::write(outside_dir.join("secret.txt"), "keep").unwrap();
        std::os::unix::fs::symlink(outside_dir.join("secret.txt"), root.join("link.txt")).unwrap();
        std::os::unix::fs::symlink(&outside_dir, root.join("linked")).unwrap();
        let state = SharedState::new(root, Err("no model".to_string()));
        for path in ["link.txt", "linked/secret.txt"] {
            let (status, _) = call(
                Arc::clone(&state),
                "GET",
                &format!("/api/file?path={path}"),
                None,
            )
            .await;
            assert_eq!(status, axum::http::StatusCode::BAD_REQUEST, "GET {path}");
            let (status, _) = call(
                Arc::clone(&state),
                "PUT",
                "/api/file",
                Some(json!({ "path": path, "text": "pwned", "sha": ScopeHelpers::sha256_hex("keep") })),
            )
            .await;
            assert_eq!(status, axum::http::StatusCode::BAD_REQUEST, "PUT {path}");
        }
        assert_eq!(
            std::fs::read_to_string(outside_dir.join("secret.txt")).unwrap(),
            "keep"
        );
        let _ = std::fs::remove_dir_all(outside_dir);
    }

    #[tokio::test]
    async fn file_api_previews_binary_files_but_refuses_to_save_them() {
        let root = repo();
        std::fs::write(root.join("blob.bin"), [1_u8, 0, 2]).unwrap();
        let state = SharedState::new(root.clone(), Err("no model".to_string()));
        let (status, preview) =
            call(Arc::clone(&state), "GET", "/api/file?path=blob.bin", None).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(
            (&preview["binary"], &preview["text"], &preview["size"]),
            (&json!(true), &json!(""), &json!(3))
        );
        let (status, body) = call(
            state,
            "PUT",
            "/api/file",
            Some(json!({ "path": "blob.bin", "text": "x", "sha": preview["sha"] })),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
        assert!(
            body["error"].as_str().unwrap().contains("is binary"),
            "{body}"
        );
        assert_eq!(std::fs::read(root.join("blob.bin")).unwrap(), [1, 0, 2]);
    }

    #[tokio::test]
    async fn check_api_returns_findings_intents_and_specs() {
        let root = repo();
        write(
            &root,
            "a/.connor.jsonc",
            "{ \"title\": \"A\", \"oneLiner\": \"a\" }",
        );
        write(
            &root,
            "a/.connor.md",
            "```connor\ncomponent a\nuses .\n```\n",
        );
        write(&root, "b/Cargo.toml", "");
        let state = SharedState::new(root, Err("no model".to_string()));
        let (status, body) = call(state, "GET", "/api/check", None).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        let mut keys: Vec<&String> = body.as_object().unwrap().keys().collect();
        keys.sort();
        assert_eq!(keys, ["cycles", "diagnostics", "index", "intents", "specs"]);
        let missing = body["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["code"] == "C0001")
            .unwrap();
        let mut fields: Vec<&String> = missing.as_object().unwrap().keys().collect();
        fields.sort();
        assert_eq!(
            fields,
            [
                "code",
                "component",
                "file",
                "help",
                "line",
                "message",
                "stage",
                "target"
            ]
        );
        assert_eq!(
            body["intents"],
            json!([
                // Without a `.connor.md`, the intent comes from `.connor.jsonc` (no deps).
                { "component": ".", "file": ".connor.jsonc", "uses": [], "never": [] },
                { "component": "a", "file": "a/.connor.md", "uses": ["."], "never": [] },
            ])
        );
        assert_eq!(body["specs"][0]["component"], "a");
    }

    #[tokio::test]
    async fn graph_api_builds_components_and_files_for_a_fixture_repo() {
        let root = repo();
        write(
            &root,
            "a/.connor.jsonc",
            "{ \"title\": \"A\", \"oneLiner\": \"a\" }",
        );
        write(&root, "a/src/lib.rs", "pub fn a() {}\n");
        write(
            &root,
            "a/.connor.md",
            "# a\n\n```connor\ncomponent a\nuses b\n```\n",
        );
        write(
            &root,
            "b/.connor.jsonc",
            "{ \"title\": \"B\", \"oneLiner\": \"b\" }",
        );
        write(&root, "b/index.ts", "export const b = 1;\n");
        write(&root, "notes/readme.md", "not a component");
        let state = SharedState::new(root.clone(), Err("no model".to_string()));

        let (status, graph) = call(Arc::clone(&state), "GET", "/api/graph", None).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(graph["version"], crate::graph::GRAPH_VERSION);
        assert_eq!(graph["mode"], "components");
        assert_eq!(graph["commit"], "unknown", "the fixture is not a git repo");
        assert_eq!(graph["workspaceRoot"], root.display().to_string());
        let folders = |g: &Value| -> Vec<String> {
            let mut out: Vec<String> = g["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|n| n["folder"].as_str().unwrap().to_string())
                .collect();
            out.sort();
            out
        };
        assert_eq!(folders(&graph), [".", "a", "b"]);
        // Declared `uses` come apart from the code edges.
        assert_eq!(graph["declared"][0]["from"], "a");
        assert_eq!(graph["declared"][0]["to"], "b");
        assert_eq!(graph["declared"][0]["kind"], "uses");

        // Unknown modes fall back to components.
        let (_, fallback) = call(Arc::clone(&state), "GET", "/api/graph?mode=bogus", None).await;
        assert_eq!(fallback["mode"], "components");
        assert_eq!(folders(&fallback), folders(&graph));

        let (status, files) = call(state, "GET", "/api/graph?mode=files", None).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(files["mode"], "files");
        let file_nodes: Vec<&str> = files["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|n| n["kind"] == "file")
            .map(|n| n["folder"].as_str().unwrap())
            .collect();
        assert!(file_nodes.contains(&"a/src/lib.rs"), "{file_nodes:?}");
        assert!(file_nodes.contains(&"b/index.ts"), "{file_nodes:?}");
    }

    #[tokio::test]
    async fn explore_api_lists_folders_and_refuses_escapes() {
        let root = repo();
        write(&root, "a/x.rs", "pub fn x() {}\n");
        let state = SharedState::new(root, Err("no model".to_string()));
        let (status, level) = call(Arc::clone(&state), "GET", "/api/explore", None).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(
            (&level["path"], &level["kind"]),
            (&json!("."), &json!("folder"))
        );
        let (status, file) =
            call(Arc::clone(&state), "GET", "/api/explore?path=a/x.rs", None).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(file["kind"], "file");
        let (status, _) = call(Arc::clone(&state), "GET", "/api/explore?path=../x", None).await;
        assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
        let (status, _) = call(state, "GET", "/api/explore?path=missing", None).await;
        assert_eq!(status, axum::http::StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn heat_api_counts_changed_files_or_reports_nothing_outside_git() {
        let root = repo();
        write(&root, "a/.connor.jsonc", "{}");
        write(&root, "a/x.rs", "1");
        let state = SharedState::new(root.clone(), Err("no model".to_string()));
        let (status, cold) = call(Arc::clone(&state), "GET", "/api/heat", None).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(cold, json!({ "range": "working tree", "components": {} }));

        git(&root, &["init", "-q"]);
        git(&root, &["config", "user.email", "t@t"]);
        git(&root, &["config", "user.name", "t"]);
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-qm", "one"]);
        write(&root, "a/x.rs", "2");
        git(&root, &["commit", "-qam", "two"]);
        write(&root, "a/y.rs", "new");
        let (status, hot) = call(state, "GET", "/api/heat", None).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(
            hot,
            json!({ "range": "HEAD~1..working tree", "components": { "a": 2 } })
        );
    }

    #[tokio::test]
    async fn generate_records_usage_that_the_usage_api_totals() {
        let state = SharedState::new(repo(), Err("no model".to_string()));
        let (status, _) = call(
            Arc::clone(&state),
            "POST",
            "/api/generate",
            Some(json!({ "goal": "g" })),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        let (status, usage) = call(state, "GET", "/api/usage", None).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        let logs = usage["logs"].as_array().unwrap();
        assert_eq!(logs.len(), 1);
        assert_eq!(usage["totals"]["requests"], 1);
        assert_eq!(usage["totals"]["inputTokens"], logs[0]["inputTokens"]);
        assert_eq!(logs[0]["model"], "unavailable");
    }

    #[tokio::test]
    async fn agent_threads_fork_and_take_context() {
        let root = repo();
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        let state = SharedState::new(root, scripted(&["a1"]));
        let (_, created) = call(
            Arc::clone(&state),
            "POST",
            "/api/agent/threads",
            Some(json!({ "scope": "a", "goal": "g" })),
        )
        .await;
        let id = created["id"].as_str().unwrap().to_string();
        let (status, sent) = call(
            Arc::clone(&state),
            "POST",
            &format!("/api/agent/threads/{id}/messages"),
            Some(json!({ "text": "q1" })),
        )
        .await;
        assert_eq!(status, 200, "{sent}");
        let fork_at = &sent["thread"]["transcript"][1]["fork_at"];
        assert_eq!(fork_at, &json!(2));
        let fork_uri = format!("/api/agent/threads/{id}/fork");
        let fork = |body: Value| call(Arc::clone(&state), "POST", &fork_uri, Some(body));
        let (status, forked) = fork(json!({ "keep": 2, "scope": "a/b", "goal": "narrow" })).await;
        assert_eq!(status, 200, "{forked}");
        assert_eq!(forked["parent"], json!(id));
        assert_eq!(
            (forked["scope"].as_str(), forked["goal"].as_str()),
            (Some("a/b"), Some("narrow"))
        );
        assert_eq!(forked["transcript"].as_array().unwrap().len(), 2);
        assert_eq!(fork(json!({ "keep": 1 })).await.0, 400);
        assert_eq!(fork(json!({ "mode": "bogus" })).await.0, 400);
        assert_eq!(fork(json!({ "scope": "missing" })).await.0, 400);
        let new_id = forked["id"].as_str().unwrap();
        let (status, with_context) = call(
            Arc::clone(&state),
            "POST",
            &format!("/api/agent/threads/{new_id}/context"),
            Some(json!({ "text": "Selected: a/b" })),
        )
        .await;
        assert_eq!(status, 200, "{with_context}");
        let last = with_context["transcript"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()
            .clone();
        assert_eq!(last["text"], json!("[context] Selected: a/b"));
        let (_, source) = call(
            Arc::clone(&state),
            "GET",
            &format!("/api/agent/threads/{id}"),
            None,
        )
        .await;
        assert_eq!(
            source["transcript"].as_array().unwrap().len(),
            2,
            "source unchanged"
        );
    }

    #[tokio::test]
    async fn compact_takes_a_focus_and_context_is_added_and_cleared() {
        let root = repo();
        std::fs::create_dir_all(root.join("a")).unwrap();
        let model = scripted(&["a1", "a2", "SUMMARY"]);
        let client = model.as_ref().unwrap().client.clone();
        let state = SharedState::new(root, model);
        let (_, created) = call(
            Arc::clone(&state),
            "POST",
            "/api/agent/threads",
            Some(json!({ "scope": "a", "goal": "g" })),
        )
        .await;
        let id = created["id"].as_str().unwrap().to_string();
        for text in ["q1", "q2"] {
            let (status, sent) = call(
                Arc::clone(&state),
                "POST",
                &format!("/api/agent/threads/{id}/messages"),
                Some(json!({ "text": text })),
            )
            .await;
            assert_eq!(status, 200, "{sent}");
        }
        let compact_uri = format!("/api/agent/threads/{id}/compact");
        let (status, compacted) = call(
            Arc::clone(&state),
            "POST",
            &compact_uri,
            Some(json!({ "focus": "keep the API decisions" })),
        )
        .await;
        assert_eq!(status, 200, "{compacted}");
        assert_eq!(compacted["thread"]["summary"], json!("SUMMARY"));
        let event = compacted["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["type"] == "compacted")
            .unwrap();
        assert!(event["tokens_before"].is_u64() && event["tokens_after"].is_u64());
        let ModelClient::Scripted(scripted) = client.as_ref() else {
            unreachable!()
        };
        let request = format!("{:?}", scripted.requests()[2].messages);
        assert!(request.contains("FOCUS (from the user): keep the API decisions"));
        // No body still works; the compaction was saved, so nothing is left to compact
        // (a second model call would fail: the script is empty).
        let (status, again) = call(Arc::clone(&state), "POST", &compact_uri, None).await;
        assert_eq!(status, 200, "{again}");
        // The kept turn, then the logged compaction notice; the second call adds its own.
        let shown = compacted["thread"]["transcript"].as_array().unwrap();
        assert_eq!(shown.len(), 3);
        assert_eq!(shown[2]["event"]["type"], json!("compacted"));
        let shown_again = again["thread"]["transcript"].as_array().unwrap();
        assert_eq!(&shown_again[..3], &shown[..]);
        assert_eq!(
            shown_again[3]["event"]["text"],
            json!("nothing to compact: the latest prompt is the first message")
        );

        let context_uri = format!("/api/agent/threads/{id}/context");
        for text in ["the API is v2", "keep it small"] {
            let (status, _) = call(
                Arc::clone(&state),
                "POST",
                &context_uri,
                Some(json!({ "text": text })),
            )
            .await;
            assert_eq!(status, 200);
        }
        let (_, view) = call(
            Arc::clone(&state),
            "GET",
            &format!("/api/agent/threads/{id}"),
            None,
        )
        .await;
        assert_eq!(
            view["pendingContext"],
            json!("the API is v2\n\nkeep it small")
        );
        let (status, cleared) = call(
            Arc::clone(&state),
            "PUT",
            &context_uri,
            Some(json!({ "text": "" })),
        )
        .await;
        assert_eq!(status, 200, "{cleared}");
        assert_eq!(cleared["pendingContext"], Value::Null);
    }

    #[tokio::test]
    async fn change_requests_open_as_scoped_threads_or_are_dismissed() {
        let root = repo();
        write(&root, "a/.connor.jsonc", "{}");
        write(&root, "b/.connor.jsonc", "{}");
        let ask = ContentBlock::ToolUse {
            id: "c1".to_string(),
            name: "request_change".to_string(),
            input: json!({ "component": "b", "title": "Add y to b", "details": "a needs y" }),
        };
        let done = ContentBlock::Text {
            text: "filed".to_string(),
        };
        let state = SharedState::new(
            root.clone(),
            scripted_turns(vec![
                (vec![ask], StopReason::ToolUse),
                (vec![done], StopReason::EndTurn),
            ]),
        );
        let (_, created) = call(
            Arc::clone(&state),
            "POST",
            "/api/agent/threads",
            Some(json!({ "scope": "a", "goal": "g" })),
        )
        .await;
        let from = created["id"].as_str().unwrap().to_string();
        let (status, sent) = call(
            Arc::clone(&state),
            "POST",
            &format!("/api/agent/threads/{from}/messages"),
            Some(json!({ "text": "go" })),
        )
        .await;
        assert_eq!(status, 200, "{sent}");
        let list = |query: &'static str| {
            let state = Arc::clone(&state);
            async move { call(state, "GET", &format!("/api/requests{query}"), None).await }
        };
        let (status, open) = list("?status=open").await;
        assert_eq!(status, 200, "{open}");
        let open = open.as_array().unwrap().clone();
        assert_eq!(open.len(), 1, "{open:?}");
        let id = open[0]["id"].as_str().unwrap().to_string();
        assert_eq!(open[0]["from_thread"], json!(from));
        assert_eq!(open[0]["from_scope"], json!("a"));
        assert_eq!(open[0]["component"], json!("b"));

        let (status, accepted) = call(
            Arc::clone(&state),
            "POST",
            &format!("/api/requests/{id}/accept"),
            None,
        )
        .await;
        assert_eq!(status, 200, "{accepted}");
        let thread = &accepted["thread"];
        assert_eq!(thread["scope"], json!("b"));
        assert_eq!(thread["goal"], json!("Add y to b"));
        let note = thread["transcript"][0]["text"].as_str().unwrap();
        assert!(note.starts_with("[context] Change request `"), "{note}");
        assert!(note.contains("a needs y"), "{note}");
        assert_eq!(accepted["request"]["status"], json!("accepted"));
        assert_eq!(accepted["request"]["thread_id"], thread["id"]);
        let (_, reloaded) = call(
            Arc::clone(&state),
            "GET",
            &format!("/api/agent/threads/{}", thread["id"].as_str().unwrap()),
            None,
        )
        .await;
        assert_eq!(reloaded["transcript"][0]["text"], json!(note));
        assert_eq!(list("?status=open").await.1, json!([]));
        assert_eq!(
            list("?status=accepted").await.1.as_array().unwrap().len(),
            1
        );
        let accept_again = call(
            Arc::clone(&state),
            "POST",
            &format!("/api/requests/{id}/accept"),
            None,
        )
        .await;
        assert_eq!(accept_again.0, 409);

        let other = crate::agent::ChangeRequest::open(crate::agent::NewRequest {
            from_thread: &from,
            from_scope: "a",
            component: "b",
            title: "Other",
            details: "",
        });
        crate::agent::RequestStore::new(&root).save(&other).unwrap();
        let dismiss = |id: String| {
            let state = Arc::clone(&state);
            async move { call(state, "POST", &format!("/api/requests/{id}/dismiss"), None).await }
        };
        let (status, dismissed) = dismiss(other.id.clone()).await;
        assert_eq!(status, 200, "{dismissed}");
        assert_eq!(dismissed["status"], json!("dismissed"));
        assert_eq!(dismiss(other.id.clone()).await.0, 409);
        assert_eq!(dismiss("nope".to_string()).await.0, 404);
        assert_eq!(list("?status=open").await.1, json!([]));
        assert_eq!(list("").await.1.as_array().unwrap().len(), 2);
        assert_eq!(list("?status=bogus").await.0, 400);
    }

    #[tokio::test]
    async fn unknown_threads_are_not_found() {
        let state = SharedState::new(repo(), Err("no model".to_string()));
        let (status, body) = call(state, "POST", "/api/threads/nope/bisect/submit", None).await;
        assert_eq!(status, axum::http::StatusCode::NOT_FOUND, "{body}");
    }

    /// A committed git repo with folder `a`; local identity, no signing.
    fn git_repo() -> PathBuf {
        let root = repo();
        write(&root, "a/f.txt", "hello\n");
        git(&root, &["init", "-q"]);
        git(&root, &["config", "user.email", "t@t"]);
        git(&root, &["config", "user.name", "t"]);
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-qm", "base"]);
        root.canonicalize().unwrap()
    }

    #[tokio::test]
    async fn agent_threads_work_in_their_own_worktree() {
        let root = git_repo();
        let write_call = ContentBlock::ToolUse {
            id: "c1".to_string(),
            name: "write_file".to_string(),
            input: json!({ "path": "a/new.txt", "content": "from agent\n" }),
        };
        let done = ContentBlock::Text {
            text: "done".to_string(),
        };
        let state = SharedState::new(
            root.clone(),
            scripted_turns(vec![
                (vec![write_call], StopReason::ToolUse),
                (vec![done], StopReason::EndTurn),
            ]),
        );
        let (status, created) = call(
            Arc::clone(&state),
            "POST",
            "/api/agent/threads",
            Some(json!({ "scope": "a", "goal": "g" })),
        )
        .await;
        assert_eq!(status, 200, "{created}");
        let id = created["id"].as_str().unwrap().to_string();
        let worktree = &created["worktree"];
        assert_eq!(worktree["branch"], json!(format!("connor/{id}")));
        assert_eq!(worktree["exists"], json!(true));
        let dir = root.join(worktree["path"].as_str().unwrap());
        assert!(dir.join("a/f.txt").is_file(), "full checkout");

        let (status, sent) = call(
            Arc::clone(&state),
            "POST",
            &format!("/api/agent/threads/{id}/messages"),
            Some(json!({ "text": "write" })),
        )
        .await;
        assert_eq!(status, 200, "{sent}");
        assert_eq!(sent["end"], json!("done"));
        assert_eq!(
            std::fs::read_to_string(dir.join("a/new.txt")).unwrap(),
            "from agent\n"
        );
        assert!(!root.join("a/new.txt").exists(), "main tree untouched");

        let (status, diff) = call(
            Arc::clone(&state),
            "GET",
            &format!("/api/agent/threads/{id}/diff"),
            None,
        )
        .await;
        assert_eq!(status, 200, "{diff}");
        assert_eq!(diff["files"], json!(["a/new.txt"]));
        assert!(diff["diff"].as_str().unwrap().contains("+from agent"));

        let (status, forked) = call(
            Arc::clone(&state),
            "POST",
            &format!("/api/agent/threads/{id}/fork"),
            Some(json!({})),
        )
        .await;
        assert_eq!(status, 200, "{forked}");
        let fork_dir = root.join(forked["worktree"]["path"].as_str().unwrap());
        assert!(
            !fork_dir.join("a/new.txt").exists(),
            "uncommitted work stays"
        );
        assert!(
            forked["notices"].to_string().contains("not carried over"),
            "{forked}"
        );

        let uri = format!("/api/agent/threads/{id}/worktree");
        let remove = |body: Value| call(Arc::clone(&state), "POST", &uri, Some(body));
        let (status, refused) = remove(json!({ "action": "remove" })).await;
        assert_eq!(status, 409, "{refused}");
        assert!(dir.is_dir());
        assert_eq!(remove(json!({ "action": "drop" })).await.0, 400);
        let (status, removed) = remove(json!({ "action": "remove", "force": true })).await;
        assert_eq!(status, 200, "{removed}");
        assert_eq!(removed["worktree"]["exists"], json!(false));
        assert!(!dir.exists());

        let (status, plain) = call(
            Arc::clone(&state),
            "POST",
            "/api/agent/threads",
            Some(json!({ "scope": "a", "worktree": false })),
        )
        .await;
        assert_eq!(status, 200, "{plain}");
        assert_eq!(plain["worktree"], Value::Null);
        let plain_id = plain["id"].as_str().unwrap();
        let (status, _) = call(
            state,
            "GET",
            &format!("/api/agent/threads/{plain_id}/diff"),
            None,
        )
        .await;
        assert_eq!(status, 400);
    }

    #[tokio::test]
    async fn non_git_repos_run_threads_in_the_main_tree() {
        let state = SharedState::new(repo(), scripted(&[]));
        let (status, created) = call(
            state,
            "POST",
            "/api/agent/threads",
            Some(json!({ "scope": "." })),
        )
        .await;
        assert_eq!(status, 200, "{created}");
        assert_eq!(created["worktree"], Value::Null);
    }

    /// The latest feedback records through `GET /api/feedback`.
    async fn feedback(state: &Arc<SharedState>) -> Value {
        let (status, body) = call(Arc::clone(state), "GET", "/api/feedback?limit=10", None).await;
        assert_eq!(status, 200, "{body}");
        body
    }

    #[tokio::test]
    async fn inferred_edge_decisions_are_logged() {
        let root = repo();
        write(
            &root,
            "a/.connor.jsonc",
            "{ \"title\": \"A\", \"oneLiner\": \"a\" }",
        );
        write(&root, "a/q.rs", "fn send() {\n    queue.push(job);\n}\n");
        write(
            &root,
            "b/.connor.jsonc",
            "{ \"title\": \"B\", \"oneLiner\": \"b\" }",
        );
        let edge = |evidence: &str| crate::scope::InferredEdgeMeta {
            to: "b".to_string(),
            label: "jobs queue".to_string(),
            data_type: None,
            evidence: evidence.to_string(),
            approved: false,
        };
        crate::graph::InferredHelpers::store(&root, "a", &[edge("a/q.rs:2"), edge("a/q.rs:1")])
            .unwrap();
        let state = SharedState::new(root.clone(), Err("no model".to_string()));
        assert_eq!(feedback(&state).await["total"], 0, "no log yet");
        for (evidence, approve) in [("a/q.rs:2", true), ("a/q.rs:1", false)] {
            let body =
                json!({ "folder": "a", "to": "b", "evidence": evidence, "approve": approve });
            let (status, out) = call(
                Arc::clone(&state),
                "POST",
                "/api/graph/inferred",
                Some(body),
            )
            .await;
            assert_eq!(status, 200, "{out}");
        }
        let log = feedback(&state).await;
        assert_eq!(log["total"], 2, "{log}");
        assert_eq!(
            log["counts"],
            json!({ "inferred_edge": { "approve": 1, "reject": 1 } })
        );
        let newest = &log["records"][0];
        assert_eq!(
            (
                newest["v"].clone(),
                newest["decision"].clone(),
                newest["scope"].clone()
            ),
            (json!(1), json!("reject"), json!("a"))
        );
        assert_eq!(
            newest["subject"],
            json!({ "from": "a", "to": "b", "label": "jobs queue", "evidence": "a/q.rs:1" })
        );
        assert!(newest["at_ms"].as_u64().unwrap() > 0);
    }

    #[tokio::test]
    async fn submitted_review_answers_are_logged() {
        let state = SharedState::new(repo(), Err("no model".to_string()));
        let (thread_id, item_id, title) = {
            let mut threads = state.threads.write().await;
            threads[0].review_queue.push(crate::bisect::ReviewItem {
                id: "item-1".to_string(),
                title: "1. Scope".to_string(),
                prompt: "Keep the scope?".to_string(),
                options: vec!["Approve".to_string()],
                draft_answer: String::new(),
                comments: Vec::new(),
                status: crate::bisect::ReviewItemStatus::Unanswered,
                expanded_detail: None,
                target_files: Vec::new(),
            });
            let item = &threads[0].review_queue[0];
            (threads[0].id.clone(), item.id.clone(), item.title.clone())
        };
        let stage =
            json!({ "itemId": item_id, "draftAnswer": "Approve", "comment": "looks right" });
        let (status, out) = call(
            Arc::clone(&state),
            "POST",
            &format!("/api/threads/{thread_id}/bisect/stage"),
            Some(stage),
        )
        .await;
        assert_eq!(status, 200, "{out}");
        assert_eq!(
            feedback(&state).await["total"],
            0,
            "staging is not a decision"
        );
        let (status, out) = call(
            Arc::clone(&state),
            "POST",
            &format!("/api/threads/{thread_id}/bisect/submit"),
            None,
        )
        .await;
        assert_eq!(status, 200, "{out}");
        let log = feedback(&state).await;
        assert_eq!(log["total"], 1, "only answered items: {log}");
        let record = &log["records"][0];
        assert_eq!(
            (record["source"].clone(), record["decision"].clone()),
            (json!("review_item"), json!("approve"))
        );
        assert_eq!(record["thread_id"], json!(thread_id));
        assert_eq!(record["subject"]["item_id"], json!(item_id));
        assert_eq!(record["subject"]["title"], json!(title));
        assert_eq!(record["subject"]["answer"], json!("Approve"));
        assert_eq!(record["subject"]["comments"], json!(["looks right"]));
    }

    #[tokio::test]
    async fn agent_permission_answers_are_logged_without_contents() {
        let root = repo();
        std::fs::create_dir_all(root.join("a")).unwrap();
        let write_call = ContentBlock::ToolUse {
            id: "c1".to_string(),
            name: "write_file".to_string(),
            input: json!({ "path": "b/x.txt", "content": "secret contents" }),
        };
        let done = ContentBlock::Text {
            text: "ok".to_string(),
        };
        let state = SharedState::new(
            root,
            scripted_turns(vec![
                (vec![write_call], StopReason::ToolUse),
                (vec![done], StopReason::EndTurn),
            ]),
        );
        let (status, created) = call(
            Arc::clone(&state),
            "POST",
            "/api/agent/threads",
            Some(json!({ "scope": "a", "goal": "g" })),
        )
        .await;
        assert_eq!(status, 200, "{created}");
        let id = created["id"].as_str().unwrap().to_string();
        let (status, paused) = call(
            Arc::clone(&state),
            "POST",
            &format!("/api/agent/threads/{id}/messages"),
            Some(json!({ "text": "write b" })),
        )
        .await;
        assert_eq!((status.as_u16(), &paused["end"]), (200, &json!("paused")));
        let (status, out) = call(
            Arc::clone(&state),
            "POST",
            &format!("/api/agent/threads/{id}/decision"),
            Some(json!({ "decision": "deny" })),
        )
        .await;
        assert_eq!(status, 200, "{out}");
        let log = feedback(&state).await;
        assert_eq!(log["total"], 1, "{log}");
        let record = &log["records"][0];
        assert_eq!(
            (record["source"].clone(), record["decision"].clone()),
            (json!("agent_permission"), json!("deny"))
        );
        assert_eq!(
            (
                record["scope"].clone(),
                record["thread_id"].clone(),
                record["model"].clone()
            ),
            (json!("a"), json!(id), json!("test-model"))
        );
        assert_eq!(record["subject"]["kind"], json!("write"));
        assert_eq!(record["subject"]["path"], json!("b/x.txt"));
        assert!(!log.to_string().contains("secret contents"));
    }
}
