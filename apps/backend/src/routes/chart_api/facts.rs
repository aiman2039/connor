//! Stale components: accept the current code facts, or re-ask the model to rewrite the
//! descriptions of components whose facts changed.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use serde::Deserialize;

use super::graph::{ExpandNodePayload, ReviseBody};
use crate::check::CheckHelpers;
use crate::config::{HarnessConfig, ModelOverride};
use crate::error::BackendError;
use crate::graph::{FactsHelpers, GraphMode, VersionedGraph};
use crate::routes::replies::{FactsApproved, RefreshFailure, RefreshReply, StatementsWritten};
use crate::routes::{RouteHelpers, SharedState};
use crate::scope::{ComponentStatus, ConnorFolderMeta, ConnorMetaLock, FlowNode, ScopeHelpers};
use crate::spec::{MODEL_REASON, StatementProposal, StatementWriter};

/// Code edges listed in the refresh prompt at most.
const MAX_PROMPT_EDGES: usize = 30;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
pub struct RefreshBody {
    /// Component folders to refresh. Absent = every stale component.
    #[serde(default)]
    pub components: Option<Vec<String>>,
    /// The model to ask (an API provider or a CLI instance `cli:<id>`). Absent = the
    /// server's default model.
    #[serde(default)]
    pub model: Option<ModelOverride>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ApproveFactsBody {
    pub component: String,
}

/// `POST /api/graph/statements`: the user accepts statements a model proposed.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
pub struct AcceptStatementsBody {
    pub folder: String,
    pub statements: Vec<String>,
    /// The accepted new `purpose`, if the proposal had one.
    #[serde(default)]
    pub purpose: Option<String>,
}

/// What one refresh writes into `.connor.jsonc`.
struct RefreshedMeta<'a> {
    folder: &'a str,
    title: String,
    one_liner: String,
    paragraph: String,
    spec: Vec<String>,
}

impl RouteHelpers {
    /// The owner's approval from the chart, as `connor approve`: stores the component's
    /// current facts fingerprint and facts list and sets `status: approved`. The
    /// component is fresh afterwards.
    pub(in crate::routes) async fn approve_facts(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<ApproveFactsBody>,
    ) -> Result<Json<FactsApproved>, BackendError> {
        let worker = Arc::clone(&state);
        let component = body.component.clone();
        let approvals = tokio::task::spawn_blocking(move || {
            CheckHelpers::approve(&worker.workspace_root, &worker.scip, &[component])
        })
        .await
        .map_err(|err| BackendError::Provider {
            reason: format!("approve task failed: {err}"),
        })??;
        let approval = approvals
            .into_iter()
            .next()
            .ok_or_else(|| BackendError::NotFound {
                item: format!("component '{}'", body.component),
            })?;
        Ok(Json(FactsApproved {
            ok: true,
            component: approval.folder,
            facts_hash: approval.fingerprint,
            changes: approval.changes,
        }))
    }

    /// Re-asks the model for the description of each stale (or listed) component, saves
    /// it as a draft with the current facts fingerprint, and reports each result.
    pub(in crate::routes) async fn refresh_stale(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<RefreshBody>,
    ) -> Result<Json<RefreshReply>, BackendError> {
        if body.model.is_none()
            && let Err(reason) = Self::default_model(&state)
        {
            return Err(BackendError::BadRequest {
                reason: format!(
                    "no model is configured ({reason}); configure a model to refresh descriptions, or use approve-facts to accept the current facts"
                ),
            });
        }
        let graph = Self::build_graph(&state, GraphMode::Components).await?;
        let targets = Self::refresh_targets(&graph, body.components.as_deref())?;
        let mut refreshed = Vec::new();
        let mut failed = Vec::new();
        let mut statements = Vec::new();
        for node in targets {
            match Self::refresh_one(&state, &graph, node, body.model.as_ref()).await {
                Ok(proposal) => {
                    refreshed.push(node.folder.clone());
                    statements.extend(proposal);
                }
                Err(reason) => failed.push(RefreshFailure {
                    component: node.folder.clone(),
                    error: reason,
                }),
            }
        }
        Ok(Json(RefreshReply {
            refreshed,
            failed,
            statements,
        }))
    }

    /// Writes what the user accepted from a revise or a refresh: the new `purpose` and the
    /// statements as `unverified "…" reason "proposed by model"` lines of `.connor.md`.
    pub(in crate::routes) async fn accept_statements(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<AcceptStatementsBody>,
    ) -> Result<Json<StatementsWritten>, BackendError> {
        ScopeHelpers::check_folder_in_repo(&state.workspace_root, &body.folder)?;
        let purpose = match &body.purpose {
            Some(purpose) => {
                StatementWriter::set_purpose(&state.workspace_root, &body.folder, purpose)?
            }
            None => false,
        };
        let written = StatementWriter::propose(
            &state.workspace_root,
            &body.folder,
            &body.statements,
            MODEL_REASON,
        )?;
        Ok(Json(StatementsWritten {
            written: written || purpose,
        }))
    }

    /// The node for `component` (a folder) and its current facts fingerprint.
    fn component_facts<'a>(
        graph: &'a VersionedGraph,
        component: &str,
    ) -> Result<(&'a FlowNode, &'a String), BackendError> {
        let folder = ScopeHelpers::normalize_rel_folder(component);
        let node = graph
            .nodes
            .iter()
            .find(|n| n.folder == folder)
            .ok_or_else(|| BackendError::NotFound {
                item: format!("component '{folder}'"),
            })?;
        let facts = graph
            .facts
            .get(&node.id)
            .ok_or_else(|| BackendError::NotFound {
                item: format!("facts of component '{folder}'"),
            })?;
        Ok((node, facts))
    }

    fn refresh_targets<'a>(
        graph: &'a VersionedGraph,
        components: Option<&[String]>,
    ) -> Result<Vec<&'a FlowNode>, BackendError> {
        match components {
            // A refreshed draft stays stale until the owner approves it; it is not asked again.
            None => Ok(graph
                .nodes
                .iter()
                .filter(|n| n.freshness.is_stale() && n.status == ComponentStatus::Approved)
                .collect()),
            Some(list) => list
                .iter()
                .map(|c| Self::component_facts(graph, c).map(|(node, _)| node))
                .collect(),
        }
    }

    /// One component: the existing revise path with the facts as the review comment.
    async fn refresh_one(
        state: &SharedState,
        graph: &VersionedGraph,
        node: &FlowNode,
        model: Option<&ModelOverride>,
    ) -> Result<Option<StatementProposal>, String> {
        let body = ReviseBody {
            goal: String::new(),
            config: HarnessConfig {
                model: model.cloned(),
                ..HarnessConfig::default()
            },
            node: ExpandNodePayload {
                title: node.title.clone(),
                one_liner: node.one_liner.clone(),
                paragraph: node.paragraph.clone(),
                spec: node.spec.clone(),
                folder: Some(node.folder.clone()),
            },
            comments: vec![Self::refresh_comment(graph, node)],
        };
        let (revised, source, warning) = Self::revision(state, &body).await;
        if source != "model" {
            return Err(warning.unwrap_or_else(|| "the model gave no answer".to_string()));
        }
        Self::save_refreshed(
            state,
            &RefreshedMeta {
                folder: &node.folder,
                title: revised.title,
                one_liner: revised.one_liner,
                paragraph: revised.paragraph,
                spec: revised.spec,
            },
        )
        .map_err(|err| err.to_string())
    }

    fn refresh_comment(graph: &VersionedGraph, node: &FlowNode) -> String {
        let edges = FactsHelpers::describe_edges(&node.id, &graph.edges);
        let mut listed: Vec<String> = edges.iter().take(MAX_PROMPT_EDGES).cloned().collect();
        if edges.len() > MAX_PROMPT_EDGES {
            listed.push(format!("(+{} more)", edges.len() - MAX_PROMPT_EDGES));
        }
        format!(
            "The code of this component changed since this description was reviewed ({}). Rewrite the description so it matches the code now; keep what is still true. Current code edges of '{}':\n{}",
            node.freshness.stale_reason().unwrap_or("refresh requested"),
            node.folder,
            if listed.is_empty() {
                "(none)".to_string()
            } else {
                listed.join("\n")
            }
        )
    }

    /// Saves the new description; the model's statements are returned for the user to
    /// accept, not written.
    fn save_refreshed(
        state: &SharedState,
        refreshed: &RefreshedMeta<'_>,
    ) -> Result<Option<StatementProposal>, BackendError> {
        let RefreshedMeta {
            folder,
            title,
            one_liner,
            paragraph,
            spec,
        } = refreshed;
        let lock = ConnorMetaLock::acquire(&state.workspace_root, folder)?;
        let existing = lock.read()?.unwrap_or_default();
        let in_spec = StatementWriter::has_spec(&state.workspace_root, folder);
        // The new summary and statements wait for the user (`POST /api/graph/statements`).
        let statements =
            StatementWriter::review(&state.workspace_root, folder, spec, MODEL_REASON, one_liner)?;
        lock.save(&ConnorFolderMeta {
            title: Some(title.clone()),
            // No copy of the spec `purpose`; a new `oneLiner` waits for the user.
            one_liner: existing.one_liner.clone().filter(|_| !in_spec),
            paragraph: Some(paragraph.clone()),
            // The owner approves the new text (`connor approve`, the chart); until then the
            // stored approval (`factsHash`, `facts`) stays as it was.
            status: Some(ComponentStatus::Draft),
            ..existing
        })?;
        Ok(statements)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::tests::{call, scripted, write};
    use axum::http::StatusCode;
    use serde_json::{Value, json};

    fn repo() -> crate::scope::TestRepo {
        let root = crate::routes::tests::repo();
        write(
            &root,
            "a/.connor.jsonc",
            r#"{ "title": "A", "oneLiner": "old a", "declaredDeps": ["b"] }"#,
        );
        write(&root, "a/notes.md", "a");
        write(
            &root,
            "b/.connor.jsonc",
            r#"{ "title": "B", "oneLiner": "b" }"#,
        );
        write(&root, "b/readme.txt", "b");
        root
    }

    fn node<'a>(graph: &'a Value, folder: &str) -> &'a Value {
        graph["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["folder"] == folder)
            .unwrap()
    }

    async fn graph(state: &Arc<SharedState>) -> Value {
        let (status, graph) = call(Arc::clone(state), "GET", "/api/graph", None).await;
        assert_eq!(status, StatusCode::OK);
        graph
    }

    #[tokio::test]
    async fn approve_facts_marks_fresh_and_new_files_make_stale() {
        let root = repo();
        let state = SharedState::new(root.to_path_buf(), Err("no model".to_string()));
        let before = graph(&state).await;
        assert_eq!(
            node(&before, "a")["freshness"],
            json!({ "state": "unreviewed" }),
            "no hash = never reviewed"
        );
        assert_eq!(node(&before, "a")["status"], "draft", "no status = draft");

        let (status, body) = call(
            Arc::clone(&state),
            "POST",
            "/api/graph/approve-facts",
            Some(json!({ "component": "a" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["changes"], Value::Null, "first approval");
        let meta = ScopeHelpers::read_connor_meta(&root, "a").unwrap().unwrap();
        assert_eq!(meta.facts_hash.as_deref(), body["factsHash"].as_str());
        assert_eq!(meta.status, Some(ComponentStatus::Approved));
        assert!(meta.facts.is_some(), "the facts list is stored");
        assert_eq!(meta.declared_deps, ["b"], "other fields are kept");
        assert_eq!(
            node(&graph(&state).await, "a")["freshness"],
            json!({ "state": "fresh" })
        );

        // A new file is not a fact; a new package is.
        write(&root, "a/more.md", "more");
        assert_eq!(
            node(&graph(&state).await, "a")["freshness"]["state"],
            "fresh"
        );
        write(
            &root,
            "a/package.json",
            r#"{ "dependencies": { "zod": "3" } }"#,
        );
        let after = graph(&state).await;
        assert_eq!(
            node(&after, "a")["freshness"],
            json!({ "state": "stale", "reason": "1 new package (`npm|dependencies|zod`)" })
        );
        assert_eq!(node(&after, "b")["freshness"]["state"], "unreviewed");

        call(
            Arc::clone(&state),
            "POST",
            "/api/graph/approve-facts",
            Some(json!({ "component": "a" })),
        )
        .await;
        assert_eq!(
            node(&graph(&state).await, "a")["freshness"]["state"],
            "fresh"
        );

        let (status, _) = call(
            state,
            "POST",
            "/api/graph/approve-facts",
            Some(json!({ "component": "nope" })),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn refresh_rewrites_stale_components_as_drafts() {
        let root = repo();
        write(
            &root,
            "a/.connor.jsonc",
            r#"{ "title": "A", "oneLiner": "old a", "status": "approved", "factsHash": "edges:0:000000000000 files:0:000000000000 items:? deps:0:000000000000" }"#,
        );
        let reply =
            r#"{"title":"A","oneLiner":"Reads notes","paragraph":"New para","spec":["one"]}"#;
        let state = SharedState::new(root.to_path_buf(), scripted(&[reply]));
        assert_eq!(
            node(&graph(&state).await, "a")["freshness"]["state"],
            "stale"
        );
        assert_eq!(node(&graph(&state).await, "a")["status"], "approved");

        let (status, body) = call(
            Arc::clone(&state),
            "POST",
            "/api/graph/refresh",
            Some(json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["refreshed"], json!(["a"]), "only the stale component");
        assert_eq!(body["failed"], json!([]));
        // The model's statements wait for the user; accepting writes the exact lines.
        assert_eq!(body["statements"][0]["path"], "a/.connor.md");
        assert!(!root.join("a/.connor.md").exists(), "nothing written yet");
        let proposal = &body["statements"][0];
        assert_eq!(
            proposal["purpose"],
            json!({ "old": "old a", "new": "Reads notes", "file": "a/.connor.jsonc" })
        );
        let before = ScopeHelpers::read_connor_meta(&root, "a").unwrap().unwrap();
        assert_eq!(
            before.one_liner.as_deref(),
            Some("old a"),
            "summary waits too"
        );
        let (status, accepted) = call(
            Arc::clone(&state),
            "POST",
            "/api/graph/statements",
            Some(json!({
                "folder": "a",
                "statements": proposal["statements"],
                "purpose": proposal["purpose"]["new"],
            })),
        )
        .await;
        assert_eq!(
            (status, &accepted["written"]),
            (StatusCode::OK, &json!(true))
        );
        let spec = std::fs::read_to_string(root.join("a/.connor.md")).unwrap();
        assert!(
            spec.contains("unverified \"one\" reason \"proposed by model\""),
            "{spec}"
        );
        let (status, _) = call(
            Arc::clone(&state),
            "POST",
            "/api/graph/statements",
            Some(json!({ "folder": "../x", "statements": ["s"] })),
        )
        .await;
        assert_ne!(
            status,
            StatusCode::OK,
            "a folder outside the repo is refused"
        );

        let meta = ScopeHelpers::read_connor_meta(&root, "a").unwrap().unwrap();
        assert_eq!(meta.one_liner.as_deref(), Some("Reads notes"));
        assert_eq!(meta.paragraph.as_deref(), Some("New para"));
        assert_eq!(meta.status, Some(ComponentStatus::Draft));
        // The model's text is not an approval: the stored fingerprint stays.
        assert!(meta.facts_hash.as_deref().unwrap().starts_with("edges:0:"));
        let after = graph(&state).await;
        assert_eq!(node(&after, "a")["freshness"]["state"], "stale");
        assert_eq!(node(&after, "a")["status"], "draft");
        assert_eq!(node(&after, "a")["oneLiner"], "Reads notes");

        // The refreshed draft waits for the owner: nothing is asked again.
        let (status, body) = call(state, "POST", "/api/graph/refresh", Some(json!({}))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["refreshed"], json!([]));
    }

    #[tokio::test]
    async fn refresh_without_a_model_is_a_bad_request() {
        let repo_dir = repo();
        let state = SharedState::new(
            repo_dir.to_path_buf(),
            Err("ANTHROPIC_API_KEY is not set".to_string()),
        );
        let (status, body) = call(
            state,
            "POST",
            "/api/graph/refresh",
            Some(json!({ "components": ["a"] })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let error = body["error"].as_str().unwrap();
        assert!(error.contains("no model is configured"), "{error}");
        assert!(error.contains("ANTHROPIC_API_KEY is not set"), "{error}");
    }

    #[tokio::test]
    async fn refresh_reports_model_failures_without_saving() {
        let root = repo();
        let state = SharedState::new(root.to_path_buf(), scripted(&["not json"]));
        let (status, body) = call(
            state,
            "POST",
            "/api/graph/refresh",
            Some(json!({ "components": ["a"] })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["refreshed"], json!([]));
        assert_eq!(body["failed"][0]["component"], "a");
        let meta = ScopeHelpers::read_connor_meta(&root, "a").unwrap().unwrap();
        assert_eq!(meta.one_liner.as_deref(), Some("old a"));
        assert!(meta.facts_hash.is_none());
    }
}
