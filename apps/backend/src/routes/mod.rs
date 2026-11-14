mod account;
mod agent;
mod agent_runs;
mod agent_settings;
#[cfg(test)]
#[path = "agent_test.rs"]
mod agent_tests;
mod assets;
mod attention;
mod chart_api;
mod check_reply;
mod cli_delegate;
mod commands;
#[cfg(test)]
#[path = "contract_test.rs"]
mod contract;
mod default_model;
mod errors;
mod feedback;
mod forge_api;
mod gate;
mod grants;
mod index;
mod input;
mod inspect;
mod model_catalog;
mod open_thread;
mod os_notify;
mod persist;
mod queue_api;
mod replies;
mod requests;
mod review;
mod run_actions;
mod schedule_api;
mod search;
mod setup;
mod spec_api;
mod sse;
mod terminal;
mod thread_host;
mod thread_search;
mod usage;
mod worktree_apply;

pub use account::{ProviderView, ProvidersView};
pub use agent::{AgentModelOption, AgentModels};
pub use assets::AssetHelpers;
pub use chart_api::{
    CompareQuery, DecideInferredBody, ExpandBody, ExpandNodePayload, ExploreQuery, FileSaveBody,
    GenerateBody, GraphApiResponse, GraphQuery, ProposeEdgesBody, ReviseBody, TraceQuery,
};
use check_reply::CheckReply;
pub use gate::AccessGate;
use grants::CheckQuery;
use replies::{ConfigDefaults, HealthReply, LastCall, ModelHealth, UsageReply};
use usage::{ReportedUsage, UsageHelpers};

pub use persist::PersistHelpers;
pub use queue_api::{
    AskQueueItemsInput, AskQueueSubitemsInput, BlockedTarget, ImportedThreadModel,
    LegacyThreadImport, QueueFlow, QueuePlace, SubmitOutcome, SubmitQueueInput,
};
pub use usage::UsageLogEntry;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use tokio::sync::RwLock;

use crate::agent::{ThreadStore, UsageReport};
use crate::config::{HarnessConfig, ModelOverride};
use crate::error::BackendError;
use crate::llm::{
    ApiAccount, JsonAskInput, ModelChoice, ModelClient, ModelPool, ModelSettings, PriceTable,
    Provider, StructuredHelpers,
};
use crate::scip::ScipIndex;
use crate::scope::ScopeHelpers;

/// The configured default model and its client, built once at startup.
pub struct ModelHandle {
    pub settings: ModelSettings,
    pub client: Arc<ModelClient>,
}

/// Output budget for one structured ask (review items, summaries).
const STRUCTURED_MAX_TOKENS: u32 = 8_000;

pub struct SharedState {
    pub workspace_root: PathBuf,
    /// `workspace_root` with symlinks resolved once at startup, or why that failed.
    canonical_root: Result<PathBuf, String>,
    /// The model for structured asks and agent runs, or why it is unavailable.
    pub model: Result<ModelHandle, String>,
    /// Clients for agent threads that pick their own provider and model.
    pub models: ModelPool,
    pub usage_logs: RwLock<Vec<UsageLogEntry>>,
    /// How the last model call ended; `None` before the first call.
    model_last_call: std::sync::Mutex<Option<Result<(), String>>>,
    /// Parsed SCIP graph for the current sources; rebuilt when they change.
    pub scip: ScipIndex,
    /// The last built graph of each mode; see [`GraphCache`].
    pub graph_cache: crate::graph::GraphCache,
    /// The cancel handle of each run in progress.
    agent_runs: Arc<agent_runs::AgentRuns>,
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
        let canonical_root = workspace_root.canonicalize().map_err(|err| err.to_string());
        if let Ok(root) = &canonical_root {
            let imported = model.as_ref().map_or_else(
                |_| ImportedThreadModel::first_curated(),
                |handle| ImportedThreadModel {
                    provider: handle.settings.provider,
                    model: handle.settings.model.clone(),
                },
            );
            LegacyThreadImport::run(root, &imported);
        }
        let saved = PersistHelpers::load(&workspace_root).unwrap_or_default();
        Arc::new(Self {
            workspace_root,
            canonical_root,
            model,
            models,
            usage_logs: RwLock::new(saved.usage_logs),
            model_last_call: std::sync::Mutex::new(None),
            scip: ScipIndex::new(),
            graph_cache: crate::graph::GraphCache::default(),
            layout_lock: std::sync::Mutex::new(()),
            agent_runs: Arc::default(),
            agent_locks: tokio::sync::Mutex::new(BTreeMap::new()),
        })
    }
}

/// A structured answer and what it cost.
struct ModelAnswer {
    value: Value,
    label: String,
    /// `None` for a CLI instance: it reports no tokens.
    usage: Option<ReportedUsage>,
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
        // Before any child starts: provider keys stay out of commands, hooks and scripts.
        crate::llm::ProviderKeys::protect();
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
        Self::log_default(&model);
        if !AssetHelpers::built() {
            tracing::warn!("web UI not built; run `npm run build` in apps/frontend");
        }
        let state =
            SharedState::with_models(workspace_root.clone(), model, ModelPool::from_env(&effort));
        PersistHelpers::spawn(Arc::clone(&state));
        Self::warm_scip(&state);
        Self::watch_index(&state);
        Self::spawn_os_notify(&state);
        Self::spawn_schedules(&state);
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
            .route("/trust", post(Self::trust_repo))
            .route("/config/defaults", get(Self::config_defaults))
            .route(
                "/agent-settings",
                get(Self::get_agent_settings).put(Self::save_agent_settings),
            )
            .route("/graph", get(Self::get_repo_graph))
            .route("/graph/trace", get(Self::get_trace))
            .route("/graph/export", get(Self::export_archify))
            .route(
                "/graph/layout",
                get(Self::get_layout).post(Self::save_layout),
            )
            .route("/explore", get(Self::explore_level))
            .route("/explore/status", get(Self::tree_status))
            .route("/generate", post(Self::generate_graph))
            .route("/expand", post(Self::expand_node))
            .route("/revise", post(Self::revise_node))
            .route("/usage", get(Self::get_usage))
            .route(
                "/agent/threads",
                get(Self::list_agent_threads).post(Self::create_agent_thread),
            )
            .route("/agent/threads/search", get(Self::search_agent_threads))
            .route("/agent/threads/{id}", get(Self::get_agent_thread))
            .route(
                "/agent/threads/{id}/seen",
                post(Self::mark_agent_thread_seen),
            )
            .route("/check", get(Self::run_check))
            .route("/check/evidence", post(Self::run_evidence))
            .route("/check/history", get(Self::findings_trend))
            .route("/check/explain/{code}", get(Self::explain_code))
            .route("/spec/propose", post(Self::propose_spec))
            .route("/spec/apply", post(Self::apply_spec))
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
            .route("/graph/statements", post(Self::accept_statements))
            .route(
                "/graph/runtime",
                post(Self::import_runtime).layer(axum::extract::DefaultBodyLimit::max(
                    chart_api::RUNTIME_BODY_LIMIT,
                )),
            )
            .route("/feedback", get(Self::get_feedback))
            .route("/agent/threads/{id}/fork", post(Self::fork_agent_thread))
            .route(
                "/agent/threads/{id}/context",
                post(Self::add_agent_context).put(Self::replace_agent_context),
            )
            .route("/agent/models", get(Self::list_agent_models))
            .route("/agent/models/catalog", get(Self::model_catalog))
            .route(
                "/agent/models/cli/{id}/refresh",
                post(Self::refresh_cli_models),
            )
            .route("/agent/threads/{id}/model", post(Self::set_agent_model))
            .route("/agent/threads/{id}/effort", post(Self::set_agent_effort))
            .route("/agent/threads/{id}/plan", post(Self::set_agent_plan))
            .route(
                "/agent/threads/{id}/proposal",
                axum::routing::put(Self::save_agent_proposal),
            )
            .route(
                "/agent/threads/{id}/proposal/approve",
                post(Self::approve_agent_proposal),
            )
            .route(
                "/agent/threads/{id}/proposal/preview",
                get(Self::preview_agent_proposal),
            )
            .route("/agent/threads/{id}/cancel", post(Self::cancel_agent_run))
            .route(
                "/agent/threads/{id}/cancel-tree",
                post(Self::cancel_agent_tree),
            )
            .route(
                "/agent/threads/{id}/queued",
                get(Self::list_agent_queue).post(Self::queue_agent_message),
            )
            .route(
                "/agent/threads/{id}/queued/{item}",
                axum::routing::delete(Self::drop_queued_message),
            )
            .route(
                "/agent/threads/{id}/queued/send",
                post(Self::send_agent_queue),
            )
            .route("/agent/threads/{id}/wake", post(Self::set_agent_wake))
            .route(
                "/agent/threads/{id}/start",
                post(Self::start_agent_run)
                    .layer(axum::extract::DefaultBodyLimit::max(agent::SEND_BODY_LIMIT)),
            )
            .route("/agent/threads/{id}/events", get(Self::agent_run_events))
            .route("/agent/threads/{id}/command", post(Self::run_agent_command))
            .route("/agent/threads/{id}/status", get(Self::agent_thread_status))
            .route(
                "/agent/threads/{id}/preview",
                post(Self::preview_agent_message),
            )
            .route("/agent/preview", post(Self::preview_scope))
            .route(
                "/agent/threads/{id}/prompt-parts",
                axum::routing::put(Self::set_prompt_parts),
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
                "/agent/threads/{id}/compare",
                get(Self::agent_thread_compare),
            )
            .route(
                "/agent/threads/{id}/worktree",
                post(Self::agent_thread_worktree),
            )
            .route(
                "/agent/threads/{id}/terminal",
                get(Self::worktree_terminal).post(Self::open_worktree_terminal),
            )
            .route(
                "/agent/threads/{id}/apply",
                get(Self::preview_worktree_apply).post(Self::apply_worktree),
            )
            .route("/agent/threads/{id}/forge", get(Self::thread_forge))
            .route("/agent/threads/{id}/pr", post(Self::create_pr))
            .route("/agent/threads/{id}/pr/draft", get(Self::draft_pr))
            .route("/agent/threads/{id}/pr/checks", get(Self::pr_checks))
            .route(
                "/agent/threads/{id}/pr/checks/{check}/prompt",
                get(Self::pr_check_prompt),
            )
            .route("/agent/threads/{id}/run", get(Self::list_run_actions))
            .route(
                "/agent/threads/{id}/run/{name}",
                post(Self::act_on_run_action),
            )
            .route(
                "/agent/threads/{id}/grants",
                get(Self::agent_thread_grants).delete(Self::revoke_agent_grant),
            )
            .route(
                "/agent/permissions",
                get(Self::get_permissions).put(Self::save_permissions),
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
            .merge(Self::attention_routes())
            .merge(Self::account_routes())
            .merge(Self::review_routes())
            .merge(Self::queue_routes())
            .merge(Self::schedule_routes())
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

    /// The turn-end gate state of the workspace; the component scan runs off the async
    /// threads. A failed scan task reads as off, with the error as the reason.
    async fn turn_gate(state: &Arc<SharedState>) -> crate::agent::TurnGateView {
        let root = state.workspace_root.clone();
        let view =
            tokio::task::spawn_blocking(move || crate::agent::TurnGateHelpers::state(&root).view())
                .await;
        view.unwrap_or_else(|err| crate::agent::TurnGateView {
            on: false,
            reason: Some(format!("state unknown: {err}")),
        })
    }

    /// `POST /api/trust`: the user trusts this repo from the web UI, the same record the
    /// CLI's trust prompt writes (in the home folder, so a repo cannot trust itself). Only
    /// the user's browser can call it: child processes never get the session token
    /// (`ChildEnv::scrub`) and other origins are refused (`AccessGate`). Takes effect at
    /// once; the next check and turn gate read the record.
    async fn trust_repo(
        State(state): State<Arc<SharedState>>,
    ) -> Result<Json<replies::OkReply>, BackendError> {
        let root = state.workspace_root.clone();
        Self::off_loop(move || crate::scope::RepoTrust::trust(&root))
            .await?
            .map_err(|reason| BackendError::BadRequest { reason })?;
        Ok(Json(replies::OkReply::DONE))
    }

    async fn health(State(state): State<Arc<SharedState>>) -> Json<HealthReply> {
        let (ok, detail) = match Self::default_model(&state) {
            Ok(_) => (true, Self::default_label(&state)),
            Err(reason) => (false, reason),
        };
        let (last_call, last_error) = match state.last_model_call() {
            Some(Ok(())) => (Some(LastCall::Ok), None),
            Some(Err(reason)) => (Some(LastCall::Failed), Some(reason)),
            None => (None, None),
        };
        let root = state.workspace_root.clone();
        let branch = tokio::task::spawn_blocking(move || crate::graph::GraphHelpers::branch(&root))
            .await
            .ok()
            .flatten();
        Json(HealthReply {
            ok: true,
            workspace_root: state.workspace_root.display().to_string(),
            branch,
            model: ModelHealth {
                ok,
                detail,
                last_call,
                last_error,
            },
            turn_gate: Self::turn_gate(&state).await,
        })
    }

    /// `connor check` for the chart overlays: findings, each component's declared intent,
    /// and the parsed specs (flows). Runs on a blocking thread; reuses the SCIP cache.
    /// `GET /api/check`: every finding. `?component=<folder>` keeps that component's
    /// findings (it must be a component); `?scope=<folder>` keeps those of the component
    /// that holds the folder. Both add `component` to the reply. `?thread=<id>` checks
    /// that thread's worktree (see [`crate::check::CheckHistory::run_all`]).
    async fn run_check(
        State(state): State<Arc<SharedState>>,
        Query(query): Query<CheckQuery>,
    ) -> Result<Json<CheckReply>, BackendError> {
        let target = query.target();
        let worktree = match query.thread.as_deref() {
            Some(id) => ThreadStore::new(&state.workspace_root)
                .worktree_root(&Self::canonical_root(&state)?, id)?,
            None => None,
        };
        // A worktree's index has no live state: the server watches the main tree only.
        let fresh = ScipIndex::new();
        let live = if worktree.is_some() {
            &fresh
        } else {
            &state.scip
        };
        let worker = Arc::clone(&state);
        let report = tokio::task::spawn_blocking(move || match &worktree {
            Some(root) => crate::check::CheckHistory::run_all(root, None),
            None => crate::check::CheckHistory::run_all(&worker.workspace_root, Some(&worker.scip)),
        })
        .await
        .map_err(|err| BackendError::Provider {
            reason: format!("check task failed: {err}"),
        })??;
        let Some(target) = target else {
            return Ok(Json(Self::check_reply(live, report)));
        };
        let found = crate::check::CheckHelpers::component_findings(report.clone(), &target)?;
        let mut reply = Self::check_reply(
            live,
            crate::check::CheckReport {
                diagnostics: found.diagnostics,
                stopped_at: None,
                claims: found.claims,
                ..report
            },
        );
        reply.component = Some(found.component);
        Ok(Json(reply))
    }

    /// `POST /api/check/evidence {"component"?}`: the check with the `holds` evidence of
    /// `component` (every component when absent) run in the agent's sandbox; the same
    /// reply as `GET /api/check`. Needs repo trust: the tests run repo code.
    async fn run_evidence(
        State(state): State<Arc<SharedState>>,
        Json(query): Json<CheckQuery>,
    ) -> Result<Json<CheckReply>, BackendError> {
        if !crate::scope::RepoTrust::is_trusted(&state.workspace_root) {
            return Err(BackendError::BadRequest {
                reason: crate::scope::RepoTrust::refusal(&state.workspace_root),
            });
        }
        let worker = Arc::clone(&state);
        let report = tokio::task::spawn_blocking(move || {
            let root = &worker.workspace_root;
            let options = crate::check::CheckOptions {
                mode: crate::check::CheckMode::AllStages,
                today: crate::spec::SpecDate::today(),
                evidence: crate::check::EvidenceMode::Run {
                    runner: Arc::new(crate::agent::SandboxedEvidence::new(root)),
                    only: query
                        .component
                        .map(|c| vec![ScopeHelpers::normalize_rel_folder(&c)]),
                },
            };
            crate::check::CheckHelpers::run_with(root, &worker.scip, &options)
        })
        .await
        .map_err(|err| BackendError::Provider {
            reason: format!("evidence task failed: {err}"),
        })??;
        Ok(Json(Self::check_reply(&state.scip, report)))
    }

    fn check_reply(scip: &ScipIndex, report: crate::check::CheckReport) -> CheckReply {
        let index = scip.annotate(report.index.clone());
        CheckReply::new(report, index)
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
        if let Some(cli) = chosen.and_then(|m| Self::cli_client(&m.provider)) {
            let client = cli.map_err(|err| err.to_string())?;
            let label = chosen.map(|m| m.provider.clone()).unwrap_or_default();
            let asked = StructuredHelpers::ask_json(&JsonAskInput {
                client: &client,
                model: "",
                system,
                user,
                schema,
                max_tokens: STRUCTURED_MAX_TOKENS,
            })
            .await
            .map_err(|err| err.to_string())?;
            return Ok(ModelAnswer {
                value: asked,
                label,
                usage: None,
            });
        }
        let (client, choice) = match chosen {
            Some(m) => {
                let account = ApiAccount::parse(&m.provider)
                    .ok_or_else(|| format!("unknown provider `{}`", m.provider))?;
                let client = state
                    .models
                    .account_client(&account, None)
                    .map_err(|err| err.to_string())?;
                (client, ModelChoice::on(account, m.model.clone()))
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
            label: format!("{} {}", choice.account().label(), choice.model),
            usage: Some(ReportedUsage {
                input,
                output: usage.output_tokens,
                cached: usage.cache_read_tokens,
            }),
        })
    }

    async fn config_defaults() -> Json<ConfigDefaults> {
        Json(ConfigDefaults {
            default_config: HarnessConfig::default(),
        })
    }

    async fn get_usage(State(state): State<Arc<SharedState>>) -> Json<UsageReply> {
        let logs = state.usage_logs.read().await;
        let threads = ThreadStore::new(&state.workspace_root)
            .summaries()
            .unwrap_or_default();
        Json(UsageReply {
            totals: UsageHelpers::totals(&logs),
            logs: logs.clone(),
            threads: UsageReport::of(&threads, PriceTable::current())
                .with_cli_quota(&state.workspace_root),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{
        ContentBlock, Message, ModelResponse, Role, ScriptedClient, StopReason, Usage,
    };

    pub(super) fn repo() -> crate::scope::TestRepo {
        let dir = crate::scope::TestRepo::new("routes-test");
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

    #[test]
    fn the_canonical_root_is_resolved_once_at_startup() {
        let root = repo();
        let state = SharedState::new(root.to_path_buf(), Err("no key".to_string()));
        let resolved = RouteHelpers::canonical_root(&state).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(RouteHelpers::canonical_root(&state).unwrap(), resolved);

        let missing = SharedState::new(root.to_path_buf(), Err("no key".to_string()));
        assert!(matches!(
            RouteHelpers::canonical_root(&missing),
            Err(BackendError::Io { .. })
        ));
    }

    #[tokio::test]
    async fn health_reports_the_model_or_why_not() {
        let repo_dir = repo();
        let ok = RouteHelpers::health(State(SharedState::new(
            repo_dir.to_path_buf(),
            scripted(&[]),
        )))
        .await;
        assert_eq!(
            body(&ok)["model"],
            json!({ "ok": true, "detail": "anthropic test-model" })
        );
        assert_eq!(
            body(&ok)["turnGate"]["on"],
            json!(crate::agent::TurnGateHelpers::state(&repo_dir).is_on()),
            "the health reply carries the turn-gate state"
        );
        let repo_dir = repo();
        let missing = RouteHelpers::health(State(SharedState::new(
            repo_dir.to_path_buf(),
            Err("no key".to_string()),
        )))
        .await;
        assert_eq!(
            body(&missing)["model"],
            json!({ "ok": false, "detail": "no key" })
        );
    }

    #[tokio::test]
    async fn health_reports_how_the_last_model_call_ended() {
        let repo_dir = repo();
        let state = SharedState::new(repo_dir.to_path_buf(), scripted(&[]));
        state.note_model_call(Some("HTTP 401".to_string()));
        let failed = RouteHelpers::health(State(Arc::clone(&state))).await;
        assert_eq!(body(&failed)["model"]["lastCall"], "failed");
        assert_eq!(body(&failed)["model"]["lastError"], "HTTP 401");
        state.note_model_call(None);
        let fine = RouteHelpers::health(State(state)).await;
        assert_eq!(body(&fine)["model"]["lastCall"], "ok");
        assert!(body(&fine)["model"].get("lastError").is_none());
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
        let state = SharedState::new(root.to_path_buf(), Err("no model".to_string()));
        let out = RouteHelpers::run_check(State(state), Query(CheckQuery::default()))
            .await
            .unwrap()
            .0;
        let out = serde_json::to_value(out).unwrap();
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

    /// The JSON of a handler's reply.
    pub(super) fn body<T: serde::Serialize>(reply: &Json<T>) -> Value {
        serde_json::to_value(&reply.0).unwrap()
    }

    pub(super) fn write(root: &std::path::Path, rel: &str, text: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    pub(super) fn git(root: &std::path::Path, args: &[&str]) {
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
        let state = SharedState::new(root.to_path_buf(), Err("no key".to_string()));
        let (status, body) = call(Arc::clone(&state), "GET", "/api/health", None).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(
            body,
            json!({
                "ok": true,
                "workspaceRoot": root.display().to_string(),
                "model": { "ok": false, "detail": "no key" },
                "turnGate": crate::agent::TurnGateHelpers::state(&root).view(),
            })
        );
        let (status, body) = call(state, "GET", "/api/config/defaults", None).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        let mut keys: Vec<&String> = body.as_object().unwrap().keys().collect();
        keys.sort();
        assert_eq!(keys, ["defaultConfig"]);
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
        let state = SharedState::new(root.to_path_buf(), Err("no model".to_string()));
        let (status, body) = call(state, "GET", "/api/check", None).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        let mut keys: Vec<&String> = body.as_object().unwrap().keys().collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "claims",
                "coverage",
                "cycles",
                "diagnostics",
                "evidence",
                "exceptions",
                "index",
                "intents",
                "snapshot",
                "specs"
            ]
        );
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

    /// The latest feedback records through `GET /api/feedback`.
    pub(super) async fn feedback(state: &Arc<SharedState>) -> Value {
        let (status, body) = call(Arc::clone(state), "GET", "/api/feedback?limit=10", None).await;
        assert_eq!(status, 200, "{body}");
        body
    }
}
