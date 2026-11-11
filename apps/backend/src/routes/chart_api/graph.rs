//! The chart API: graph builds and exports, layout, explore, file preview and save,
//! model edge inference, and node generate, expand and revise.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::{CompilePromptInput, ConfigHelpers, HarnessConfig};
use crate::error::BackendError;
use crate::explore::{ExploreInput, ExplorerHelpers, ExplorerLevel, TreeStatus, TreeStatusHelpers};
use crate::graph::{
    GraphHelpers, GraphMode, LayoutSaveInput, LayoutSaveRequest, TraceResult, VersionedGraph,
};
use crate::routes::replies::{
    CompiledPrompt, ExpandReply, FallbackWarning, FileSaved, InferReply, LayoutPoint, LayoutReply,
    LayoutSaved, OkReply, RejectedEdge, ReviseReply, RevisedNode,
};
use crate::routes::usage::{RecordUsageInput, UsageHelpers};
use crate::routes::{RouteHelpers, SharedState};
use crate::scope::{
    ComponentStatus, ConnorFolderMeta, ConnorMetaLock, FlowEdge, FlowNode, GraphScanHelpers,
    ScopeHelpers,
};
use crate::spec::StatementWriter;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct CompileBody {
    #[serde(default)]
    #[cfg_attr(test, ts(optional = nullable))]
    pub goal: String,
    #[serde(default = " ScopeHelpers::default_root_scope")]
    #[cfg_attr(test, ts(optional = nullable))]
    pub scope_folder: String,
    #[serde(default)]
    #[cfg_attr(test, ts(optional = nullable))]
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
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct GenerateBody {
    pub goal: String,
    #[serde(default = "ScopeHelpers::default_root_scope")]
    #[cfg_attr(test, ts(optional = nullable))]
    pub scope_folder: String,
    #[serde(default)]
    #[cfg_attr(test, ts(optional = nullable))]
    pub config: HarnessConfig,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
pub struct ExpandNodePayload {
    pub title: String,
    pub one_liner: String,
    pub paragraph: String,
    #[serde(default)]
    #[cfg_attr(test, ts(optional = nullable))]
    pub spec: Vec<String>,
    #[serde(default)]
    pub folder: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ExpandBody {
    #[serde(default)]
    #[cfg_attr(test, ts(optional = nullable))]
    pub goal: String,
    #[serde(default)]
    #[cfg_attr(test, ts(optional = nullable))]
    pub config: HarnessConfig,
    pub node: ExpandNodePayload,
}

/// A component description proposed or revised by the model (or the deterministic fallback).
pub(super) struct ChildSpec {
    /// Folder segment; sanitized before use.
    name: String,
    pub(super) title: String,
    pub(super) one_liner: String,
    pub(super) paragraph: String,
    pub(super) spec: Vec<String>,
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
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct FileSaveBody {
    pub path: String,
    pub text: String,
    /// SHA from the preview the edit started from.
    pub sha: String,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ProposeEdgesBody {
    pub folder: String,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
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

/// `GET /api/check/explain/{code}`: the page of `connor check --explain <code>`.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct CodeExplanation {
    /// The code in upper case, e.g. `C0004`.
    pub code: String,
    /// The full explanation page.
    pub text: String,
}

#[derive(Deserialize)]
pub struct TrendQuery {
    /// How many of the last commits; default 20, at most 100.
    pub limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ReviseBody {
    #[serde(default)]
    #[cfg_attr(test, ts(optional = nullable))]
    pub goal: String,
    #[serde(default)]
    #[cfg_attr(test, ts(optional = nullable))]
    pub config: HarnessConfig,
    pub node: ExpandNodePayload,
    pub comments: Vec<String>,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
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
    #[cfg_attr(test, ts(optional))]
    pub warning: Option<String>,
    /// Components mode: declared `uses` edges (see `VersionedGraph::declared`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, ts(as = "Option<Vec<FlowEdge>>", optional))]
    pub declared: Vec<FlowEdge>,
    /// How each SCIP index behind the graph was obtained; empty when the mode uses none.
    pub index: Vec<crate::scip::LiveIndexStatus>,
    /// Components mode: what the graph was built from; `/api/check` has the same fields.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub snapshot: Option<crate::check::Snapshot>,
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
            snapshot: graph.snapshot,
        }
    }
}

impl RouteHelpers {
    /// Gets a graph off the async runtime: indexers and git can take minutes on a cold cache.
    pub(super) async fn build_graph(
        state: &Arc<SharedState>,
        mode: GraphMode,
    ) -> Result<VersionedGraph, BackendError> {
        let state = Arc::clone(state);
        tokio::task::spawn_blocking(move || {
            state
                .graph_cache
                .load(&state.workspace_root, mode, &state.scip)
        })
        .await
        .map_err(|err| BackendError::Provider {
            reason: format!("graph build task failed: {err}"),
        })?
    }

    pub(in crate::routes) async fn get_repo_graph(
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

    pub(in crate::routes) async fn get_trace(
        State(state): State<Arc<SharedState>>,
        Query(query): Query<TraceQuery>,
    ) -> Result<Json<TraceResult>, BackendError> {
        let mode = GraphMode::parse(query.mode.as_deref());
        let graph = Self::build_graph(&state, mode).await?;
        Ok(Json(GraphHelpers::trace(&graph, &query.from)?))
    }

    pub(in crate::routes) async fn export_archify(
        State(state): State<Arc<SharedState>>,
        Query(query): Query<GraphQuery>,
    ) -> Result<Json<Value>, BackendError> {
        let mode = GraphMode::parse(query.mode.as_deref());
        let graph = Self::build_graph(&state, mode).await?;
        Ok(Json(GraphHelpers::archify_json(&graph)))
    }

    pub(in crate::routes) async fn get_layout(
        State(state): State<Arc<SharedState>>,
        Query(query): Query<GraphQuery>,
    ) -> Json<LayoutReply> {
        let mode = GraphMode::parse(query.mode.as_deref());
        let positions = GraphHelpers::load_layout(&state.workspace_root, mode);
        Json(LayoutReply {
            mode: mode.as_str().to_string(),
            positions: positions
                .into_iter()
                .map(|(id, (x, y))| (id, LayoutPoint { x, y }))
                .collect(),
        })
    }

    pub(in crate::routes) async fn save_layout(
        State(state): State<Arc<SharedState>>,
        Query(query): Query<GraphQuery>,
        Json(body): Json<LayoutSaveInput>,
    ) -> Result<Json<LayoutSaved>, BackendError> {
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
        Ok(Json(LayoutSaved {
            ok: true,
            mode: mode.as_str().to_string(),
        }))
    }

    pub(in crate::routes) async fn explore_level(
        State(state): State<Arc<SharedState>>,
        Query(query): Query<ExploreQuery>,
    ) -> Result<Json<ExplorerLevel>, BackendError> {
        let level = ExplorerHelpers::explore_level(&ExploreInput {
            workspace_root: &state.workspace_root,
            path: &query.path,
        })?;
        Ok(Json(level))
    }

    /// `GET /api/explore/status`: git status of the workspace root for the file tree
    /// (read-only).
    pub(in crate::routes) async fn tree_status(
        State(state): State<Arc<SharedState>>,
    ) -> Result<Json<TreeStatus>, BackendError> {
        let root = state.workspace_root.clone();
        let status = tokio::task::spawn_blocking(move || TreeStatusHelpers::status(&root))
            .await
            .map_err(|err| BackendError::Provider {
                reason: format!("git status task failed: {err}"),
            })??;
        Ok(Json(status))
    }

    /// Asks the model for links static analysis cannot see from one component, validates
    /// each (one repair round with the exact errors), and stores valid ones for review.
    pub(in crate::routes) async fn propose_edges(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<ProposeEdgesBody>,
    ) -> Result<Json<InferReply>, BackendError> {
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
        let mut rejected: Vec<RejectedEdge> = Vec::new();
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
                    rejected.push(RejectedEdge { edge: p, errors });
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
        Ok(Json(InferReply {
            added,
            proposals: valid,
            rejected,
        }))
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

    pub(in crate::routes) async fn decide_inferred(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<DecideInferredBody>,
    ) -> Result<Json<OkReply>, BackendError> {
        let edge = crate::graph::InferredHelpers::decide(
            &state.workspace_root,
            &body.folder,
            &body.to,
            &body.evidence,
            body.approve,
        )?;
        let from = ScopeHelpers::normalize_rel_folder(&body.folder);
        Self::record_inferred_decision(&state.workspace_root, &from, &edge);
        Ok(Json(OkReply::DONE))
    }

    pub(in crate::routes) async fn compare_graph(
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

    /// `GET /api/check/explain/{code}`: the text of `connor check --explain <code>`;
    /// an unknown code is 404.
    pub(in crate::routes) async fn explain_code(
        axum::extract::Path(raw): axum::extract::Path<String>,
    ) -> Result<Json<CodeExplanation>, BackendError> {
        let code = crate::check::Code::parse(&raw.to_ascii_uppercase()).ok_or_else(|| {
            BackendError::NotFound {
                item: format!("check code {raw}"),
            }
        })?;
        Ok(Json(CodeExplanation {
            code: code.to_string(),
            text: code.explain().to_string(),
        }))
    }

    pub(in crate::routes) async fn findings_trend(
        State(state): State<Arc<SharedState>>,
        Query(query): Query<TrendQuery>,
    ) -> Result<Json<crate::check::FindingsTrend>, BackendError> {
        let root = state.workspace_root.clone();
        let limit = query.limit.unwrap_or(20);
        let trend =
            tokio::task::spawn_blocking(move || crate::check::CheckHistory::trend(&root, limit))
                .await
                .map_err(|err| BackendError::Provider {
                    reason: format!("trend task failed: {err}"),
                })?;
        Ok(Json(trend))
    }

    pub(in crate::routes) async fn change_heat(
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

    pub(in crate::routes) async fn file_save(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<FileSaveBody>,
    ) -> Result<Json<FileSaved>, BackendError> {
        let sha = ExplorerHelpers::save(&state.workspace_root, &body.path, &body.text, &body.sha)?;
        Ok(Json(FileSaved { sha }))
    }

    pub(in crate::routes) async fn file_preview(
        State(state): State<Arc<SharedState>>,
        Query(query): Query<ExploreQuery>,
    ) -> Result<Json<crate::explore::FilePreview>, BackendError> {
        Ok(Json(ExplorerHelpers::preview(
            &state.workspace_root,
            &query.path,
            512 * 1024,
        )?))
    }

    pub(in crate::routes) async fn compile_prompt(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<CompileBody>,
    ) -> Json<CompiledPrompt> {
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
        Json(CompiledPrompt {
            prompt,
            injected_agents_files: raw_chain.into_iter().map(|(p, _, _)| p).collect(),
        })
    }

    pub(in crate::routes) async fn generate_graph(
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
        let usage = UsageHelpers::record(&RecordUsageInput {
            model: &model_name,
            source: &body.config.source,
            scope_folder: &body.scope_folder,
            compiled_system_prompt: &system_prompt,
            agents_chain: &raw_chain,
            actual: answered.as_ref().and_then(|call| call.usage),
        });
        state.usage_logs.write().await.push(usage);
        Ok(Json(response))
    }

    pub(in crate::routes) async fn expand_node(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<ExpandBody>,
    ) -> Json<ExpandReply> {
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
                        return Json(ExpandReply {
                            nodes: Self::child_nodes(&base_folder, &children),
                            source: "model".to_string(),
                            warning: None,
                        });
                    }
                    warning = Some("model proposed no sub-components".to_string());
                }
                Err(reason) => warning = Some(format!("model unavailable: {reason}")),
            }
        }
        let children = Self::deterministic_children(&body.node.title);
        Json(ExpandReply {
            nodes: Self::child_nodes(&base_folder, &children),
            source: "deterministic".to_string(),
            warning: Some(FallbackWarning(warning)),
        })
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

    pub(in crate::routes) async fn revise_node(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<ReviseBody>,
    ) -> Result<Json<ReviseReply>, BackendError> {
        if let Some(folder) = &body.node.folder {
            ScopeHelpers::check_folder_in_repo(&state.workspace_root, folder)?;
        }
        let (revised, source, warning) = Self::revision(&state, &body).await;
        let mut statements = None;
        let mut shown_summary = revised.one_liner.clone();
        if let Some(folder) = &body.node.folder {
            let lock = ConnorMetaLock::acquire(&state.workspace_root, folder)?;
            // Keep fields this flow does not edit (declaredDeps, inferredEdges, allow).
            let existing = lock.read()?.unwrap_or_default();
            let in_spec = StatementWriter::has_spec(&state.workspace_root, folder);
            // The model's statements and new summary are written only when the user accepts
            // them (`POST /api/graph/statements`); the response shows them.
            statements = StatementWriter::review(
                &state.workspace_root,
                folder,
                &revised.spec,
                crate::spec::MODEL_REASON,
                &revised.one_liner,
            )?;
            // The summary shown stays the current one until the user accepts the new one.
            if let Some(change) = statements.as_ref().and_then(|p| p.purpose.as_ref()) {
                shown_summary = change.old.clone().unwrap_or_default();
            }
            lock.save(&ConnorFolderMeta {
                title: Some(revised.title.clone()),
                // No copy of the spec `purpose`; a new `oneLiner` waits for the user.
                one_liner: existing.one_liner.clone().filter(|_| !in_spec),
                paragraph: Some(revised.paragraph.clone()),
                status: Some(ComponentStatus::Draft),
                ..existing
            })?;
        }
        Ok(Json(ReviseReply {
            node: RevisedNode {
                title: revised.title,
                one_liner: shown_summary,
                paragraph: revised.paragraph,
                spec: body.node.spec,
            },
            statements,
            source: source.to_string(),
            warning,
        }))
    }

    /// The model's revision, or the deterministic one (`mock`, or the model failed).
    pub(super) async fn revision(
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
            let asked =
                Self::ask_model_as(state, body.config.model.as_ref(), &system, &user, &schema);
            match asked.await {
                Ok(call) => return (ChildSpec::from_json(&call.value), "model", None),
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{
        ContentBlock, Message, ModelClient, ModelPool, ModelResponse, ModelSettings, Provider,
        Role, ScriptedClient, StopReason, Usage,
    };
    use crate::routes::tests::{call, feedback, git, repo, scripted, write};

    fn generate_body() -> Json<GenerateBody> {
        Json(GenerateBody {
            goal: "Ship it".to_string(),
            scope_folder: ".".to_string(),
            config: HarnessConfig::default(),
        })
    }

    #[tokio::test]
    async fn generate_overlays_the_model_summary() {
        let repo_dir = repo();
        let state = SharedState::new(
            repo_dir.to_path_buf(),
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
        let repo_dir = repo();
        let state = SharedState::with_models(
            repo_dir.to_path_buf(),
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
        let repo_dir = repo();
        let state = SharedState::with_models(
            repo_dir.to_path_buf(),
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
        let health = crate::routes::tests::body(&health);
        assert_eq!(health["model"]["ok"], true);
        assert!(!health.to_string().contains("sk-test-login"));
    }

    #[tokio::test]
    async fn generate_without_a_model_warns_and_stays_static() {
        let repo_dir = repo();
        let state = SharedState::new(
            repo_dir.to_path_buf(),
            Err("ANTHROPIC_API_KEY is not set".to_string()),
        );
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
        let repo_dir = repo();
        let state = SharedState::new(repo_dir.to_path_buf(), scripted(&[reply]));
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
        let out = serde_json::to_value(out).unwrap();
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
        let repo_dir = repo();
        let state = SharedState::new(repo_dir.to_path_buf(), Err("no key".to_string()));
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
        let out = serde_json::to_value(out).unwrap();
        assert_eq!(out["source"], "deterministic");
        assert_eq!(out["warning"], "model unavailable: no key");
        assert_eq!(out["nodes"].as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn a_revised_purpose_waits_for_the_user_and_is_written_on_accept() {
        let root = repo();
        std::fs::create_dir_all(root.join("core")).unwrap();
        std::fs::write(root.join("core/.connor.jsonc"), r#"{ "title": "Core" }"#).unwrap();
        let spec = "```connor\ncomponent core\npurpose \"Old summary\"\n```\n";
        std::fs::write(root.join("core/.connor.md"), spec).unwrap();
        let reply = r#"{"title":"Core","oneLiner":"New summary","paragraph":"P","spec":[]}"#;
        let state = SharedState::new(root.to_path_buf(), scripted(&[reply]));
        let out = RouteHelpers::revise_node(
            State(Arc::clone(&state)),
            Json(ReviseBody {
                goal: String::new(),
                config: HarnessConfig::default(),
                node: node_payload("core"),
                comments: vec!["c".to_string()],
            }),
        )
        .await
        .unwrap()
        .0;
        let out = serde_json::to_value(out).unwrap();
        assert_eq!(
            out["statements"]["purpose"],
            json!({ "old": "Old summary", "new": "New summary", "file": "core/.connor.md" })
        );
        assert_eq!(
            out["node"]["oneLiner"], "Old summary",
            "the spec's until accepted"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("core/.connor.md")).unwrap(),
            spec,
            "nothing written before accepting"
        );
        let meta = ScopeHelpers::read_connor_meta(&root, "core")
            .unwrap()
            .unwrap();
        assert_eq!(meta.one_liner, None, "no copy in .connor.jsonc");

        let (status, accepted) = crate::routes::tests::call(
            state,
            "POST",
            "/api/graph/statements",
            Some(json!({ "folder": "core", "statements": [], "purpose": "New summary" })),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK, "{accepted}");
        let text = std::fs::read_to_string(root.join("core/.connor.md")).unwrap();
        assert!(text.contains("purpose \"New summary\""), "{text}");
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
        let state = SharedState::new(root.to_path_buf(), scripted(&[reply]));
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
        let out = serde_json::to_value(out).unwrap();
        // Without a spec the summary is `oneLiner`; it waits for the user too.
        assert_eq!(
            (out["source"].as_str(), out["node"]["oneLiner"].as_str()),
            (Some("model"), Some("old"))
        );
        assert_eq!(
            out["statements"]["purpose"],
            json!({ "old": "old", "new": "Parses config files", "file": "core/.connor.jsonc" })
        );
        let meta = ScopeHelpers::read_connor_meta(&root, "core")
            .unwrap()
            .unwrap();
        assert_eq!(meta.one_liner.as_deref(), Some("old"), "not written yet");
        assert_eq!(meta.declared_deps, ["lib"]);
        assert_eq!(meta.status, Some(ComponentStatus::Draft));
        assert!(meta.spec.is_empty(), "no prose in .connor.jsonc");
        assert_eq!(
            out["statements"]["lines"][0],
            "unverified \"one\" reason \"proposed by model\""
        );
        assert!(
            !root.join("core/.connor.md").exists(),
            "statements wait for the user"
        );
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
            let state = SharedState::new(root.to_path_buf(), scripted(&[]));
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
        let state = SharedState::new(root.to_path_buf(), scripted(&[first, fixed]));
        let out = RouteHelpers::propose_edges(
            State(Arc::clone(&state)),
            Json(ProposeEdgesBody {
                folder: "a".to_string(),
            }),
        )
        .await
        .unwrap()
        .0;
        let out = serde_json::to_value(out).unwrap();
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

    #[tokio::test]
    async fn file_api_round_trips_and_refuses_stale_saves() {
        let root = repo();
        write(&root, "a/x.txt", "one");
        let state = SharedState::new(root.to_path_buf(), Err("no model".to_string()));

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
        let state = SharedState::new(root.to_path_buf(), Err("no model".to_string()));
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
        let state = SharedState::new(root.to_path_buf(), Err("no model".to_string()));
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
        let state = SharedState::new(root.to_path_buf(), Err("no model".to_string()));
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
        let state = SharedState::new(root.to_path_buf(), Err("no model".to_string()));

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
        let state = SharedState::new(root.to_path_buf(), Err("no model".to_string()));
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
        let state = SharedState::new(root.to_path_buf(), Err("no model".to_string()));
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
    async fn tree_status_api_reports_git_status_or_no_git() {
        let root = repo();
        write(&root, "a/x.rs", "1");
        let state = SharedState::new(root.to_path_buf(), Err("no model".to_string()));
        let (status, cold) = call(Arc::clone(&state), "GET", "/api/explore/status", None).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(cold, json!({ "git": false, "entries": [] }));

        git(&root, &["init", "-q"]);
        git(&root, &["config", "user.email", "t@t"]);
        git(&root, &["config", "user.name", "t"]);
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-qm", "one"]);
        write(&root, "a/x.rs", "2");
        let (status, hot) = call(state, "GET", "/api/explore/status", None).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(
            hot,
            json!({ "git": true, "entries": [{ "path": "a/x.rs", "dir": false, "status": "modified" }] })
        );
    }

    #[tokio::test]
    async fn explain_route_returns_the_cli_page_and_404_for_an_unknown_code() {
        let root = repo();
        let state = SharedState::new(root.to_path_buf(), Err("no model".to_string()));
        let (status, body) =
            call(Arc::clone(&state), "GET", "/api/check/explain/c0004", None).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["code"], "C0004");
        assert_eq!(body["text"], crate::check::Code::C0004.explain());
        let (status, _) = call(state, "GET", "/api/check/explain/C9999", None).await;
        assert_eq!(status, axum::http::StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn check_api_saves_the_findings_trend_per_commit() {
        let root = repo();
        write(&root, ".gitignore", ".connor-cache/\n");
        write(
            &root,
            ".connor.jsonc",
            "{ \"title\": \"R\", \"oneLiner\": \"r\" }",
        );
        git(&root, &["init", "-q"]);
        git(&root, &["config", "user.email", "t@t"]);
        git(&root, &["config", "user.name", "t"]);
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-qm", "one"]);
        let state = SharedState::new(root.to_path_buf(), Err("no model".to_string()));
        let (status, _) = call(Arc::clone(&state), "GET", "/api/check", None).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        git(&root, &["commit", "-q", "--allow-empty", "-m", "two"]);
        let (status, trend) = call(state, "GET", "/api/check/history?limit=5", None).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        let commits = trend["commits"].as_array().unwrap();
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0]["subject"], "one");
        assert_eq!(commits[0]["entry"]["total"], 0);
        assert_eq!(commits[0]["entry"]["dirty"], false);
        assert!(commits[1]["entry"].is_null());
    }

    #[tokio::test]
    async fn generate_records_usage_that_the_usage_api_totals() {
        let repo_dir = repo();
        let state = SharedState::new(repo_dir.to_path_buf(), Err("no model".to_string()));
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
        let state = SharedState::new(root.to_path_buf(), Err("no model".to_string()));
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
}
