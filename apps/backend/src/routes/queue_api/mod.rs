//! The review queue of an agent thread over HTTP: `GET/POST /api/agent/threads/{id}/queue…`
//! and `/api/agent/queues…`. The items live in `.connor-state/queues/<id>.json`, not in
//! the thread log; a submit adds the answers to the thread as a `[context]` note.

mod flow;
mod migrate;

pub use flow::{
    AskQueueItemsInput, AskQueueSubitemsInput, BlockedTarget, QueueFlow, QueuePlace, SubmitOutcome,
    SubmitQueueInput,
};

pub use migrate::{ImportedThreadModel, LegacyThreadImport};

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::{Path as AxumPath, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use super::agent::{NewAgentThread, RequestedModel};
use super::usage::{RecordUsageInput, ReportedUsage, UsageHelpers};
use super::{ModelAnswer, RouteHelpers, SharedState};
use crate::agent::{AgentThread, GrantHelpers, ThreadHeader, ThreadStore};
use crate::config::{ConfigHelpers, HarnessConfig, ModelOverride};
use crate::error::BackendError;
use crate::queue::{ProposedItems, QueueCount, QueueStore, ReviewItem, ReviewQueue, StageInput};
use crate::scope::{ScopeHelpers, WriteCheckInput, WriteGateDecision};
use crate::spec::StatementProposal;

/// A thread's queue as the UI shows it.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "ThreadQueue"))]
#[serde(rename_all = "camelCase")]
pub struct ThreadQueueView {
    pub thread_id: String,
    pub title: Option<String>,
    pub scope: String,
    pub goal: String,
    pub items: Vec<ReviewItem>,
    pub active: usize,
    pub last_reply: Option<String>,
}

/// `POST /api/agent/queues/open`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
pub struct OpenQueueBody {
    pub scope: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    #[cfg_attr(test, ts(optional = nullable))]
    pub goal: String,
}

/// `POST /api/agent/threads/{id}/queue/items`.
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct QueueItemsBody {
    pub request: String,
    #[serde(default)]
    #[cfg_attr(test, ts(optional = nullable))]
    pub config: HarnessConfig,
}

/// `POST /api/agent/threads/{id}/queue/stage`; absent fields stay as they are.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
pub struct QueueStageBody {
    pub item_id: String,
    #[serde(default)]
    pub answer: Option<String>,
    #[serde(default)]
    pub comment: Option<String>,
    #[serde(default)]
    pub active_item_index: Option<usize>,
}

/// `POST /api/agent/threads/{id}/queue/reopen`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct QueueItemBody {
    pub item_id: String,
}

/// `POST /api/agent/threads/{id}/queue/split`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
pub struct QueueSplitBody {
    pub item_id: String,
    #[serde(default)]
    pub question: Option<String>,
    #[serde(default)]
    #[cfg_attr(test, ts(optional = nullable))]
    pub config: HarnessConfig,
}

/// `POST /api/agent/threads/{id}/queue/submit`; the body is optional.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
pub struct QueueSubmitBody {
    /// Targets outside the scope the user allowed once.
    #[serde(default)]
    #[cfg_attr(test, ts(optional = nullable))]
    pub allow_targets: Vec<String>,
    /// The statements the user accepted from `confirm`; absent asks first, empty submits
    /// without writing any.
    #[serde(default)]
    pub statements: Option<Vec<String>>,
}

/// `POST /api/agent/threads/{id}/queue/widen`.
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct QueueWidenBody {
    /// A target from a blocked submit: the thread's scope is widened to cover its folder.
    pub target: String,
}

/// The result of a submit.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "QueueSubmitResult"))]
#[serde(rename_all = "camelCase")]
pub struct QueueSubmitView {
    pub queue: ThreadQueueView,
    /// Answers submitted.
    pub saved: usize,
    /// Set when a staged answer targets a file outside the scope; nothing was saved.
    pub blocked: Option<BlockedTarget>,
    /// The `unverified` lines the answers would add to the scope's `.connor.md`; nothing
    /// was saved. Submit again with `statements` to accept (all or some) or reject (`[]`).
    pub confirm: Option<StatementProposal>,
}

impl ThreadQueueView {
    fn new(header: &ThreadHeader, thread: &AgentThread, queue: &ReviewQueue) -> Self {
        Self {
            thread_id: header.id.clone(),
            title: header.label().map(str::to_string),
            scope: thread.scope.clone(),
            goal: thread.goal.clone(),
            items: queue.items().to_vec(),
            active: queue.active(),
            last_reply: queue.last_reply().map(str::to_string),
        }
    }
}

impl RouteHelpers {
    /// The routes of this file, merged into `/api`.
    pub(super) fn queue_routes() -> Router<Arc<SharedState>> {
        Router::new()
            .route("/agent/queues", get(Self::queue_counts))
            .route("/agent/queues/open", post(Self::open_scope_queue))
            .route("/agent/threads/{id}/queue", get(Self::get_queue))
            .route(
                "/agent/threads/{id}/queue/items",
                post(Self::ask_queue_items),
            )
            .route(
                "/agent/threads/{id}/queue/stage",
                post(Self::stage_queue_item),
            )
            .route(
                "/agent/threads/{id}/queue/reopen",
                post(Self::reopen_queue_item),
            )
            .route(
                "/agent/threads/{id}/queue/split",
                post(Self::split_queue_item),
            )
            .route("/agent/threads/{id}/queue/submit", post(Self::submit_queue))
            .route(
                "/agent/threads/{id}/queue/widen",
                post(Self::widen_for_queue),
            )
    }

    async fn queue_counts(
        State(state): State<Arc<SharedState>>,
    ) -> Result<Json<Vec<QueueCount>>, BackendError> {
        let root = Self::canonical_root(&state)?;
        Ok(Json(QueueStore::new(&root).counts()))
    }

    /// The newest thread of `scope`, else a new one; for the Inspector and the chart.
    async fn open_scope_queue(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<OpenQueueBody>,
    ) -> Result<Json<ThreadQueueView>, BackendError> {
        let OpenQueueBody { scope, title, goal } = body;
        let root = Self::canonical_root(&state)?;
        let scope = ScopeHelpers::normalize_rel_folder(&scope);
        if let Some(found) = Self::newest_thread_of_scope(&root, &scope)? {
            return Self::queue_view(&state, &found);
        }
        let id = Self::create_queue_thread(&state, NewQueueThread { scope, goal, title }).await?;
        Self::queue_view(&state, &id)
    }

    /// The newest thread on `scope` that is not archived or delegated.
    fn newest_thread_of_scope(
        root: &std::path::Path,
        scope: &str,
    ) -> Result<Option<String>, BackendError> {
        let mut candidates: Vec<_> = ThreadStore::new(root)
            .summaries()?
            .into_iter()
            .filter(|s| {
                !s.header.archived
                    && !s.header.origin.is_delegated()
                    && s.scope.as_deref() == Some(scope)
            })
            .collect();
        candidates.sort_by_key(|s| s.last_ms);
        Ok(candidates.pop().map(|s| s.header.id))
    }

    /// A new thread for a queue. Without a configured model it still gets a thread, on
    /// the first curated model, so the queue works in `Deterministic` mode; a chat then
    /// reports the missing key as any thread does.
    async fn create_queue_thread(
        state: &SharedState,
        input: NewQueueThread,
    ) -> Result<String, BackendError> {
        let NewQueueThread { scope, goal, title } = input;
        if !state.workspace_root.join(&scope).is_dir() {
            return Err(BackendError::BadRequest {
                reason: format!("scope `{scope}` is not a folder in the repo"),
            });
        }
        let created = Self::new_agent_thread(
            state,
            NewAgentThread {
                forge: None,
                scope: &scope,
                goal: goal.clone(),
                worktree: None,
                model: RequestedModel::default(),
                orchestrate: false,
            },
        )
        .await;
        let (root, mut header) = match created {
            Ok((root, header, _)) => (root, header),
            Err(BackendError::ModelUnavailable { .. }) => {
                Self::create_offline_thread(state, &scope, &goal)?
            }
            Err(err) => return Err(err),
        };
        if let Some(title) = title.as_deref().and_then(ThreadHeader::clean_title) {
            header.title = Some(title);
            ThreadStore::new(&root).set_header(&header)?;
        }
        Ok(header.id)
    }

    fn create_offline_thread(
        state: &SharedState,
        scope: &str,
        goal: &str,
    ) -> Result<(PathBuf, ThreadHeader), BackendError> {
        let root = Self::canonical_root(state)?;
        let ImportedThreadModel { provider, model } = ImportedThreadModel::first_curated();
        let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
        let header = ThreadHeader {
            title: None,
            id: id.clone(),
            goal: goal.to_string(),
            provider: provider.as_str().to_string(),
            model,
            effort: None,
            created_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            origin: crate::agent::ThreadOrigin::Root,
            worktree: None,
            archived: false,
            orchestrate: false,
            wake_on_child_done: false,
            prompted_by_call: None,
        };
        let thread = AgentThread::new(id, scope.to_string(), goal.to_string());
        ThreadStore::new(&root).create(&header, &thread)?;
        Ok((root, header))
    }

    async fn get_queue(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<ThreadQueueView>, BackendError> {
        Self::queue_view(&state, &id)
    }

    fn queue_view(state: &SharedState, id: &str) -> Result<Json<ThreadQueueView>, BackendError> {
        let (root, header, thread) = Self::read_thread(state, id)?;
        let queue = QueueStore::new(&root).load(id)?;
        Ok(Json(ThreadQueueView::new(&header, &thread, &queue)))
    }

    /// The model (the request's override, else the thread's) adds items about `request`;
    /// the fallback item when it fails or the source is deterministic.
    async fn ask_queue_items(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<QueueItemsBody>,
    ) -> Result<Json<ThreadQueueView>, BackendError> {
        let QueueItemsBody { request, config } = body;
        if request.trim().is_empty() {
            return Err(BackendError::BadRequest {
                reason: "a review request needs text".to_string(),
            });
        }
        let (root, header, thread) = Self::read_thread(&state, &id)?;
        let store = QueueStore::new(&root);
        let next_index = store.load(&id)?.items().len() + 1;
        let ask = QueueAsk {
            state: &state,
            root: &root,
            header: &header,
            thread: &thread,
            config: &config,
        };
        let system = ask.system_prompt();
        let (proposed, answered) = ask.propose_items(&system, &request, next_index).await;
        let queue = store.update::<_, BackendError>(&id, |queue| {
            queue.add_items(proposed);
            Ok(queue.clone())
        })?;
        ask.record_usage(&system, answered).await;
        Ok(Json(ThreadQueueView::new(&header, &thread, &queue)))
    }

    /// Stages an answer or note, and moves the selection. Refused on a locked item.
    async fn stage_queue_item(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<QueueStageBody>,
    ) -> Result<Json<ThreadQueueView>, BackendError> {
        let QueueStageBody {
            item_id,
            answer,
            comment,
            active_item_index,
        } = body;
        let (root, header, thread) = Self::read_thread(&state, &id)?;
        let queue = QueueStore::new(&root).update::<_, BackendError>(&id, |queue| {
            if answer.is_some() || comment.is_some() {
                queue.stage(StageInput {
                    item_id,
                    answer,
                    comment,
                })?;
            }
            if let Some(index) = active_item_index {
                queue.select(index);
            }
            Ok(queue.clone())
        })?;
        Ok(Json(ThreadQueueView::new(&header, &thread, &queue)))
    }

    /// Makes a locked item editable again.
    async fn reopen_queue_item(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<QueueItemBody>,
    ) -> Result<Json<ThreadQueueView>, BackendError> {
        let QueueItemBody { item_id } = body;
        let (root, header, thread) = Self::read_thread(&state, &id)?;
        let queue = QueueStore::new(&root).update::<_, BackendError>(&id, |queue| {
            queue.reopen(&item_id)?;
            Ok(queue.clone())
        })?;
        Ok(Json(ThreadQueueView::new(&header, &thread, &queue)))
    }

    /// Splits an item with the model; Part A / Part B in place when the model fails.
    async fn split_queue_item(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<QueueSplitBody>,
    ) -> Result<Json<ThreadQueueView>, BackendError> {
        let QueueSplitBody {
            item_id,
            question,
            config,
        } = body;
        let (root, header, thread) = Self::read_thread(&state, &id)?;
        let store = QueueStore::new(&root);
        let item = store
            .load(&id)?
            .items()
            .iter()
            .find(|candidate| candidate.id == item_id)
            .cloned();
        let ask = QueueAsk {
            state: &state,
            root: &root,
            header: &header,
            thread: &thread,
            config: &config,
        };
        let subitems = match item {
            Some(item) if ConfigHelpers::uses_model(&config.source) => {
                ask.subitems(&item, question.as_deref()).await
            }
            _ => Vec::new(),
        };
        let queue = store.update::<_, BackendError>(&id, |queue| {
            if !queue.replace_with_subitems(&item_id, subitems)? {
                queue.split_in_place(&item_id, question.as_deref())?;
            }
            Ok(queue.clone())
        })?;
        Ok(Json(ThreadQueueView::new(&header, &thread, &queue)))
    }

    /// Submit Batch. Takes the thread's locks, so it is refused while a run is in
    /// progress; the answers then join the thread as a `[context]` note.
    async fn submit_queue(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        body: Option<Json<QueueSubmitBody>>,
    ) -> Result<Json<QueueSubmitView>, BackendError> {
        let QueueSubmitBody {
            allow_targets,
            statements,
        } = body.map(|Json(b)| b).unwrap_or_default();
        Self::refuse_during_run(&state, &id).await?;
        let mut open = Self::open_thread(&state, &id).await?;
        let allowed: BTreeSet<String> = allow_targets.into_iter().collect();
        let scope = open.thread.scope.clone();
        let root = open.root.clone();
        let store = QueueStore::new(&root);
        let outcome = store.update::<_, BackendError>(&id, |queue| {
            QueueFlow::submit(SubmitQueueInput {
                root: &root,
                scope: &scope,
                thread_id: &id,
                allowed: &allowed,
                statements: statements.as_deref(),
                queue,
            })
        })?;
        let (saved, blocked, confirm) = match outcome {
            SubmitOutcome::Blocked(blocked) => (0, Some(blocked), None),
            SubmitOutcome::Confirm(proposal) => (0, None, Some(proposal)),
            SubmitOutcome::Submitted { saved, note } => {
                if let Some(note) = note {
                    open.thread.add_context(&note);
                    open.saved = open.store.save(&mut open.thread, open.saved)?;
                }
                (saved, None, None)
            }
        };
        let queue = store.load(&id)?;
        Ok(Json(QueueSubmitView {
            queue: ThreadQueueView::new(&open.header, &open.thread, &queue),
            saved,
            blocked,
            confirm,
        }))
    }

    /// Widens the thread's scope to cover a blocked target's folder ("Widen scope"), as
    /// "allow always" on a write does. Refused during a run.
    async fn widen_for_queue(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<QueueWidenBody>,
    ) -> Result<Json<ThreadQueueView>, BackendError> {
        let QueueWidenBody { target } = body;
        Self::refuse_during_run(&state, &id).await?;
        let mut open = Self::open_thread(&state, &id).await?;
        let outside = ScopeHelpers::check_write_gate(&WriteCheckInput {
            workspace_root: &open.root,
            active_scope_folder: ".",
            candidate_path: &target,
            approved_once_paths: &BTreeSet::new(),
        });
        if matches!(outside, WriteGateDecision::RequiresApproval { .. }) {
            return Err(BackendError::BadRequest {
                reason: format!("`{target}` is outside the workspace; the scope cannot cover it"),
            });
        }
        let folder = target.rsplit_once('/').map_or(".", |(dir, _)| dir);
        if GrantHelpers::grant_path(&mut open.thread, folder) {
            open.saved = open.store.save(&mut open.thread, open.saved)?;
        }
        let queue = QueueStore::new(&open.root).load(&id)?;
        Ok(Json(ThreadQueueView::new(
            &open.header,
            &open.thread,
            &queue,
        )))
    }

    async fn refuse_during_run(state: &SharedState, id: &str) -> Result<(), BackendError> {
        let lock = state.agent_lock(id).await;
        if lock.try_lock().is_err() {
            return Err(BackendError::Conflict {
                reason: "a run is in progress; submit when it ends".to_string(),
            });
        }
        Ok(())
    }
}

/// Input for [`RouteHelpers::create_queue_thread`].
struct NewQueueThread {
    scope: String,
    goal: String,
    title: Option<String>,
}

/// One model ask about a thread's queue.
struct QueueAsk<'a> {
    state: &'a SharedState,
    root: &'a Path,
    header: &'a ThreadHeader,
    thread: &'a AgentThread,
    config: &'a HarnessConfig,
}

impl QueueAsk<'_> {
    fn system_prompt(&self) -> String {
        let place = QueuePlace {
            root: self.root,
            scope: &self.thread.scope,
            goal: &self.thread.goal,
        };
        QueueFlow::system_prompt(place, self.config)
    }

    /// The request's model, else the thread's.
    fn model(&self) -> ModelOverride {
        self.config.model.clone().unwrap_or_else(|| ModelOverride {
            provider: self.header.provider.clone(),
            model: self.header.model.clone(),
        })
    }

    /// Items from the model, else the fallback item.
    async fn propose_items(
        &self,
        system: &str,
        request: &str,
        next_index: usize,
    ) -> (ProposedItems, Option<ModelAnswer>) {
        let scope = self.thread.scope.as_str();
        let mut proposed = ProposedItems::default();
        let mut answered = None;
        if ConfigHelpers::uses_model(&self.config.source) {
            let chosen = self.model();
            match RouteHelpers::ask_model_as(
                self.state,
                Some(&chosen),
                system,
                &QueueFlow::items_prompt(scope, request),
                &QueueFlow::items_schema(),
            )
            .await
            {
                Err(reason) => {
                    proposed.reply =
                        format!("Model unavailable ({reason}); default review items shown.");
                }
                Ok(call) => {
                    proposed = QueueFlow::parse_items(&call.value, next_index);
                    answered = Some(call);
                }
            }
        }
        if proposed.items.is_empty() {
            proposed
                .items
                .push(QueueFlow::fallback_item(scope, request, next_index));
        }
        (proposed, answered)
    }

    /// Sub-items of `item`; empty when the model fails.
    async fn subitems(&self, item: &ReviewItem, question: Option<&str>) -> Vec<ReviewItem> {
        let system = self.system_prompt();
        let chosen = self.model();
        let asked = RouteHelpers::ask_model_as(
            self.state,
            Some(&chosen),
            &system,
            &QueueFlow::subitems_prompt(item, question),
            &QueueFlow::subitems_schema(),
        )
        .await;
        asked
            .map(|call| QueueFlow::parse_subitems(&call.value, item))
            .unwrap_or_default()
    }

    async fn record_usage(&self, system: &str, answered: Option<ModelAnswer>) {
        let chain = ScopeHelpers::collect_agents_chain(self.root, &self.thread.scope);
        let (label, actual): (String, Option<ReportedUsage>) = match answered {
            Some(call) => (call.label, call.usage),
            None => (RouteHelpers::default_label(self.state), None),
        };
        let usage = UsageHelpers::record(&RecordUsageInput {
            model: &label,
            source: &self.config.source,
            scope_folder: &self.thread.scope,
            compiled_system_prompt: system,
            agents_chain: &chain,
            actual,
        });
        self.state.usage_logs.write().await.push(usage);
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{call, feedback, repo, scripted};
    use super::*;
    use serde_json::{Value, json};

    async fn new_thread(state: &Arc<SharedState>, scope: &str) -> String {
        std::fs::create_dir_all(state.workspace_root.join(scope)).unwrap();
        let (status, body) = call(
            Arc::clone(state),
            "POST",
            "/api/agent/threads",
            Some(json!({ "scope": scope, "goal": "g", "worktree": false })),
        )
        .await;
        assert_eq!(status, 200, "{body}");
        body["id"].as_str().unwrap().to_string()
    }

    fn items_reply() -> &'static str {
        r#"{"assistantReply":"Plan ready","items":[
            {"title":"Name","prompt":"Pick","options":["keep","rename"],"targetFiles":["a/.connor.jsonc"]},
            {"title":"Tests","prompt":"Add?","options":[],"targetFiles":[]}]}"#
    }

    async fn post(state: &Arc<SharedState>, uri: &str, body: Value) -> Value {
        let (status, out) = call(Arc::clone(state), "POST", uri, Some(body)).await;
        assert_eq!(status, 200, "{uri}: {out}");
        out
    }

    #[tokio::test]
    async fn a_queue_goes_from_items_to_a_submitted_batch() {
        let root = repo();
        let state = SharedState::new(root.to_path_buf(), scripted(&[items_reply()]));
        let id = new_thread(&state, "a").await;
        std::fs::write(root.join("a/.connor.jsonc"), r#"{ "title": "A" }"#).unwrap();

        let (status, empty) = call(
            Arc::clone(&state),
            "GET",
            &format!("/api/agent/threads/{id}/queue"),
            None,
        )
        .await;
        assert_eq!(status, 200, "{empty}");
        assert_eq!(empty["items"], json!([]));
        assert_eq!(empty["scope"], "a");

        let added = post(
            &state,
            &format!("/api/agent/threads/{id}/queue/items"),
            json!({ "request": "tidy" }),
        )
        .await;
        assert_eq!(added["items"].as_array().unwrap().len(), 2);
        assert_eq!(added["items"][0]["title"], "1. Name");
        assert_eq!(added["lastReply"], "Plan ready");
        assert_eq!(added["items"][1]["options"][0], "Approve");
        let item = added["items"][0]["id"].as_str().unwrap().to_string();

        let staged = post(
            &state,
            &format!("/api/agent/threads/{id}/queue/stage"),
            json!({ "itemId": item, "answer": "rename", "comment": "yes", "activeItemIndex": 1 }),
        )
        .await;
        assert_eq!(staged["items"][0]["state"]["kind"], "drafted");
        assert_eq!(staged["items"][0]["state"]["answer"], "rename");
        assert_eq!(staged["active"], 1);

        let confirm = post(
            &state,
            &format!("/api/agent/threads/{id}/queue/submit"),
            json!({}),
        )
        .await;
        assert_eq!(confirm["saved"], 0);
        assert_eq!(
            confirm["confirm"]["lines"][0],
            "unverified \"1. Name: rename\" reason \"proposed by model\""
        );
        assert_eq!(confirm["queue"]["items"][0]["state"]["kind"], "drafted");
        assert!(
            !root.join("a/.connor.md").exists(),
            "nothing written before accepting"
        );
        let submitted = post(
            &state,
            &format!("/api/agent/threads/{id}/queue/submit"),
            json!({ "statements": confirm["confirm"]["statements"] }),
        )
        .await;
        assert_eq!(submitted["saved"], 1);
        assert_eq!(submitted["confirm"], Value::Null);
        assert_eq!(submitted["blocked"], Value::Null);
        assert_eq!(submitted["queue"]["items"][0]["state"]["kind"], "locked");
        let meta = std::fs::read_to_string(root.join("a/.connor.jsonc")).unwrap();
        assert!(
            !meta.contains("rename"),
            "no prose spec in .connor.jsonc: {meta}"
        );
        let spec = std::fs::read_to_string(root.join("a/.connor.md")).unwrap();
        assert!(
            spec.contains("unverified \"1. Name: rename\" reason \"proposed by model\""),
            "{spec}"
        );
        let log = feedback(&state).await;
        assert_eq!(log["total"], 1, "one record for the staged answer: {log}");
        assert_eq!(log["records"][0]["thread_id"], json!(id));
        assert_eq!(log["records"][0]["subject"]["answer"], json!("rename"));

        // The answers reach the thread as context for the next message.
        let (_, thread) = call(
            Arc::clone(&state),
            "GET",
            &format!("/api/agent/threads/{id}"),
            None,
        )
        .await;
        let context = thread["pendingContext"].as_str().unwrap();
        assert!(context.contains("1. Name: rename"), "{context}");

        // A locked item refuses edits; Reopen makes it editable.
        let (status, refused) = call(
            Arc::clone(&state),
            "POST",
            &format!("/api/agent/threads/{id}/queue/stage"),
            Some(json!({ "itemId": item, "answer": "other" })),
        )
        .await;
        assert_eq!(status, 409, "{refused}");
        let reopened = post(
            &state,
            &format!("/api/agent/threads/{id}/queue/reopen"),
            json!({ "itemId": item }),
        )
        .await;
        assert_eq!(reopened["items"][0]["state"]["kind"], "drafted");
    }

    #[tokio::test]
    async fn a_submit_outside_the_scope_is_blocked_then_allowed_or_widened() {
        let root = repo();
        let state = SharedState::new(root.to_path_buf(), scripted(&[]));
        let id = new_thread(&state, "a").await;
        std::fs::create_dir_all(root.join("b")).unwrap();
        let store = QueueStore::new(&root.canonicalize().unwrap());
        let mut item = QueueFlow::fallback_item("a", "x", 1);
        item.target_files = vec!["b/out.rs".to_string()];
        let item_id = item.id.clone();
        store
            .update::<_, BackendError>(&id, |q| {
                q.add_items(ProposedItems {
                    reply: String::new(),
                    items: vec![item],
                });
                q.stage(StageInput {
                    item_id,
                    answer: Some("yes".to_string()),
                    comment: None,
                })?;
                Ok(())
            })
            .unwrap();

        let blocked = post(
            &state,
            &format!("/api/agent/threads/{id}/queue/submit"),
            json!({}),
        )
        .await;
        assert_eq!(blocked["blocked"]["targetPath"], "b/out.rs");
        assert_eq!(blocked["saved"], 0);
        assert_eq!(blocked["queue"]["items"][0]["state"]["kind"], "drafted");

        let widened = post(
            &state,
            &format!("/api/agent/threads/{id}/queue/widen"),
            json!({ "target": "b/out.rs" }),
        )
        .await;
        assert_eq!(widened["scope"], ".");

        let allowed = post(
            &state,
            &format!("/api/agent/threads/{id}/queue/submit"),
            json!({ "allowTargets": ["b/out.rs"], "statements": [] }),
        )
        .await;
        assert_eq!(allowed["saved"], 1);
    }

    #[tokio::test]
    async fn a_queue_opens_on_the_newest_thread_of_its_scope_and_works_without_a_model() {
        let root = repo();
        std::fs::create_dir_all(root.join("a")).unwrap();
        let state = SharedState::new(root.to_path_buf(), Err("no key".to_string()));
        let opened = post(
            &state,
            "/api/agent/queues/open",
            json!({ "scope": "a/", "goal": "g", "title": "Scope: a" }),
        )
        .await;
        assert_eq!(opened["scope"], "a");
        assert_eq!(opened["title"], "Scope: a");
        let id = opened["threadId"].as_str().unwrap().to_string();
        let again = post(&state, "/api/agent/queues/open", json!({ "scope": "a" })).await;
        assert_eq!(again["threadId"], json!(id), "one thread per scope, reused");

        // No model: the deterministic fallback item.
        let added = post(
            &state,
            &format!("/api/agent/threads/{id}/queue/items"),
            json!({ "request": "x" }),
        )
        .await;
        assert_eq!(added["items"].as_array().unwrap().len(), 1);
        let counts = call(Arc::clone(&state), "GET", "/api/agent/queues", None)
            .await
            .1;
        assert_eq!(counts[0]["threadId"], json!(id));
        assert_eq!(counts[0]["items"], 1);

        let (status, missing) = call(
            Arc::clone(&state),
            "POST",
            "/api/agent/queues/open",
            Some(json!({ "scope": "no/such/folder" })),
        )
        .await;
        assert_eq!(status, 400, "{missing}");
    }

    #[tokio::test]
    async fn an_unknown_thread_has_no_queue() {
        let repo_dir = repo();
        let state = SharedState::new(repo_dir.to_path_buf(), Err("no key".to_string()));
        let (status, body) = call(
            Arc::clone(&state),
            "GET",
            "/api/agent/threads/nope/queue",
            None,
        )
        .await;
        assert_eq!(status, 404, "{body}");
    }

    #[tokio::test]
    async fn items_are_refused_while_the_request_is_blank() {
        let repo_dir = repo();
        let state = SharedState::new(repo_dir.to_path_buf(), scripted(&[]));
        let id = new_thread(&state, "a").await;
        let (status, body) = call(
            Arc::clone(&state),
            "POST",
            &format!("/api/agent/threads/{id}/queue/items"),
            Some(json!({ "request": "   " })),
        )
        .await;
        assert_eq!(status, 400, "{body}");
    }
}
