//! HTTP API for agent threads. The thread log (`.connor-state/threads/`) is the source of
//! truth: each request loads the thread, runs it, and saves it. One run per thread at a time.

use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{RouteHelpers, SharedState};
use crate::agent::{
    AgentError, AgentEvent, AgentRunner, AgentThread, Approval, AttachmentError, AttachmentHelpers,
    AttachmentStore, Decision, DisplayHelpers, DisplayItem, ForkHelpers, ForkInput, NewImage,
    NewWorktree, PromptPreview, RunEnd, StatusHelpers, StatusInput, StoreError, ThreadHeader,
    ThreadStatus, ThreadStore, ThreadSummary, ThreadWorktree, TodoItem, WorktreeDiff,
    WorktreeError, WorktreeHelpers,
};
use crate::error::BackendError;
use crate::llm::{ContentBlock, LlmError, ModelChoice, ModelClient, ModelSettings, Provider, Role};
use crate::scope::ScopeHelpers;

/// Model calls per request before the run stops and asks the user to continue.
const AGENT_MAX_STEPS: usize = 30;
const AGENT_MAX_TOKENS: u32 = 16_000;
/// Compact a thread once a model call used more tokens than this.
const AGENT_COMPACT_AT_TOKENS: u64 = 150_000;
/// Body limit of `POST …/messages`: 8 images of 5 MB as base64, plus the text.
pub const SEND_BODY_LIMIT: usize =
    crate::agent::MAX_IMAGES_PER_MESSAGE * crate::agent::MAX_IMAGE_BYTES * 4 / 3 + 1024 * 1024;

#[derive(Deserialize)]
pub struct CreateAgentThreadBody {
    pub scope: String,
    #[serde(default)]
    pub goal: String,
    /// `false` = run in the main tree. Default: the thread gets its own git worktree and
    /// branch (when the repo is a git repo and `CONNOR_WORKTREES` is not `off`).
    #[serde(default)]
    pub worktree: Option<bool>,
    /// `anthropic`, `openai` or `openrouter`; default: the server's provider.
    #[serde(default)]
    pub provider: Option<String>,
    /// A model id of the provider; default: the server's model (or the provider's first).
    #[serde(default)]
    pub model: Option<String>,
}

/// `POST /api/agent/threads/{id}/model`.
#[derive(Deserialize)]
pub struct AgentModelBody {
    pub provider: String,
    pub model: String,
}

/// `POST /api/agent/threads/{id}/effort`.
#[derive(Deserialize)]
pub struct AgentEffortBody {
    /// `low`, `medium`, `high`, `xhigh` or `max`.
    pub effort: String,
}

/// `PUT /api/agent/threads/{id}/context`: the new pending context; empty removes it.
#[derive(Deserialize)]
pub struct AgentContextBody {
    #[serde(default)]
    pub text: String,
}

/// One entry of `GET /api/agent/models`.
#[derive(Debug, PartialEq, Serialize)]
pub struct AgentModelOption {
    pub provider: Provider,
    pub model: String,
    pub label: String,
}

/// `GET /api/agent/models`: what a thread can run on.
#[derive(Debug, Serialize)]
pub struct AgentModels {
    /// The server's model (`CONNOR_PROVIDER` / `CONNOR_MODEL`); `None` when it has no key.
    pub default: Option<ModelChoice>,
    /// Curated models of each provider with a key, plus the default. Any other model id of
    /// those providers is accepted too.
    pub available: Vec<AgentModelOption>,
    /// Providers with a key, in display order.
    pub providers: Vec<Provider>,
}

impl AgentModels {
    /// Curated models of each provider in `providers` (those with a key), plus `default`
    /// first in its provider's group. Shared by the route and `connor tui`.
    pub fn new(default: Option<ModelChoice>, providers: Vec<Provider>) -> Self {
        let mut available: Vec<AgentModelOption> = Vec::new();
        for provider in &providers {
            let default_model = default
                .as_ref()
                .filter(|d| d.provider == *provider)
                .map(|d| d.model.as_str());
            let curated = provider.curated_models().iter().copied();
            for model in default_model.into_iter().chain(curated) {
                if available
                    .iter()
                    .any(|o| o.provider == *provider && o.model == model)
                {
                    continue;
                }
                available.push(AgentModelOption {
                    provider: *provider,
                    model: model.to_string(),
                    label: if Some(model) == default_model {
                        format!("{model} (default)")
                    } else {
                        model.to_string()
                    },
                });
            }
        }
        Self {
            default,
            available,
            providers,
        }
    }
}

/// Input for [`RouteHelpers::new_agent_thread`].
pub(super) struct NewAgentThread<'a> {
    pub scope: &'a str,
    pub goal: String,
    /// `Some(false)` = main tree; otherwise the default (own worktree when possible).
    pub worktree: Option<bool>,
    /// Provider and model asked for; fields left out = the server's.
    pub model: RequestedModel,
}

/// Provider and model as a request names them; either may be left out.
#[derive(Default)]
pub(super) struct RequestedModel {
    pub provider: Option<String>,
    pub model: Option<String>,
}

/// `POST /api/agent/threads/{id}/worktree`.
#[derive(Deserialize)]
pub struct AgentWorktreeBody {
    /// `remove`: delete the worktree folder; the branch is kept.
    pub action: String,
    /// Discard uncommitted changes.
    #[serde(default)]
    pub force: bool,
}

#[derive(Deserialize)]
pub struct AgentMessageBody {
    pub text: String,
}

/// `POST /api/agent/threads/{id}/messages`: the text and the images attached to it.
#[derive(Deserialize)]
pub struct AgentSendBody {
    pub text: String,
    #[serde(default)]
    pub images: Vec<AgentImageBody>,
}

/// One pasted or dropped image: base64 (or a `data:` URL). The type is checked from the
/// bytes; `media_type` is only a hint.
#[derive(Deserialize)]
pub struct AgentImageBody {
    #[serde(default)]
    pub media_type: Option<String>,
    pub data: String,
    #[serde(default)]
    pub name: Option<String>,
}

/// `POST /api/agent/threads/{id}/fork`.
#[derive(Deserialize)]
pub struct AgentForkBody {
    /// Messages to keep (a `forkAt` value from the transcript); omitted = all finished turns.
    #[serde(default)]
    pub keep: Option<usize>,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub goal: Option<String>,
    /// `full` (default) copies the messages; `summary` then compacts them (needs a model).
    #[serde(default)]
    pub mode: Option<String>,
    /// Provider for the fork; default: the source thread's.
    #[serde(default)]
    pub provider: Option<String>,
    /// Model for the fork; default: the source thread's.
    #[serde(default)]
    pub model: Option<String>,
}

/// `POST /api/agent/threads/{id}/compact`; the body is optional.
#[derive(Default, Deserialize)]
pub struct AgentCompactBody {
    /// What the summary must keep in detail (e.g. "keep the API decisions").
    #[serde(default)]
    pub focus: Option<String>,
}

#[derive(Deserialize)]
pub struct AgentSummaryBody {
    pub summary: String,
}

#[derive(Deserialize)]
pub struct AgentDecisionBody {
    pub decision: Decision,
}

/// `POST /api/agent/threads/{id}/plan`.
#[derive(Deserialize)]
pub struct AgentPlanBody {
    pub on: bool,
}

/// `POST /api/agent/threads/{id}/command`: a `!cmd` from the composer.
#[derive(Deserialize)]
pub struct AgentCommandBody {
    pub argv: Vec<String>,
}

/// One line of the conversation as the UI shows it.
#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TranscriptEntry {
    User {
        text: String,
    },
    Assistant {
        text: String,
        /// Set on the last text of a finished turn: pass it as `keep` to fork here.
        #[serde(skip_serializing_if = "Option::is_none")]
        fork_at: Option<usize>,
    },
    ToolCall {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        id: String,
        content: String,
        is_error: bool,
    },
    /// A line the run showed: what `@path` mentions attached.
    Notice {
        text: String,
    },
    /// A logged run event shown as a notice line (compaction, a check, a hook, …).
    Event {
        event: AgentEvent,
    },
    /// An attached image; the file is at `GET …/attachments/{sha256}`.
    Image {
        sha256: String,
        media_type: String,
        name: Option<String>,
        width: Option<u32>,
        height: Option<u32>,
        bytes: u64,
    },
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentThreadView {
    pub id: String,
    pub scope: String,
    pub goal: String,
    /// The thread's own name (`/rename`); `None` = lists show the goal.
    pub title: Option<String>,
    pub provider: String,
    pub model: String,
    /// The thread's own effort (`/effort`); `None` = the server default.
    pub effort: Option<String>,
    /// The thread this one was forked or handed off from.
    pub parent: Option<String>,
    pub pending: Option<Approval>,
    /// The delegated child thread that asks for `pending`; the decision resumes it.
    pub pending_child: Option<String>,
    pub transcript: Vec<TranscriptEntry>,
    /// Summary of compacted turns (editable).
    pub summary: Option<String>,
    /// Tokens the last model call used.
    pub context_tokens: u64,
    /// `[context]` notes waiting for the next message (editable until it is sent).
    pub pending_context: Option<String>,
    /// Plan mode: writes and commands that are not read-only are refused.
    pub plan: bool,
    /// The model's todo list (`todo` tool).
    pub todos: Vec<TodoItem>,
    /// The thread's git worktree; `None` = it runs in the main tree.
    pub worktree: Option<WorktreeView>,
    /// Things the user should know about this response (e.g. what a fork did not carry over).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeView {
    /// Repo-relative folder, `.connor-state/worktrees/<id>`.
    pub path: String,
    /// `connor/<id>`. Connor never merges it: `git merge connor/<id>` or open a pull request.
    pub branch: String,
    /// The commit the branch started from.
    pub base: String,
    /// `false` after removal; the next run restores it from the branch.
    pub exists: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentRunResponse {
    /// `done`, `paused`, `step_limit`, or `blocked` (a prompt hook refused the message).
    pub end: &'static str,
    pub events: Vec<AgentEvent>,
    pub thread: AgentThreadView,
}

impl RouteHelpers {
    pub(super) async fn list_agent_threads(
        State(state): State<Arc<SharedState>>,
    ) -> Result<Json<Vec<ThreadSummary>>, BackendError> {
        let store = ThreadStore::new(&state.workspace_root);
        Ok(Json(store.summaries().map_err(Self::store_error)?))
    }

    pub(super) async fn create_agent_thread(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<CreateAgentThreadBody>,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let CreateAgentThreadBody {
            scope,
            goal,
            worktree,
            provider,
            model,
        } = body;
        let (root, header, thread) = Self::new_agent_thread(
            &state,
            NewAgentThread {
                scope: &scope,
                goal,
                worktree,
                model: RequestedModel { provider, model },
            },
        )
        .await?;
        Ok(Json(Self::view(&root, &header, &thread)))
    }

    /// Creates and saves a thread. (Change-request accept: `RequestStore::accept`.)
    pub(super) async fn new_agent_thread(
        state: &SharedState,
        input: NewAgentThread<'_>,
    ) -> Result<(PathBuf, ThreadHeader, AgentThread), BackendError> {
        let NewAgentThread {
            scope,
            goal,
            worktree,
            model,
        } = input;
        let choice = Self::choose_model(state, model, None)?;
        let scope = ScopeHelpers::normalize_rel_folder(scope);
        if !state.workspace_root.join(&scope).is_dir() {
            return Err(BackendError::BadRequest {
                reason: format!("scope `{scope}` is not a folder in the repo"),
            });
        }
        let root = Self::canonical_root(state)?;
        let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
        let worktree = if worktree == Some(false) {
            None
        } else {
            Self::new_worktree(&root, &id, None).await?
        };
        let header = ThreadHeader {
            title: None,
            id: id.clone(),
            goal: goal.clone(),
            provider: choice.provider.as_str().to_string(),
            model: choice.model,
            effort: None,
            created_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            parent: None,
            worktree,
            delegated_by_call: None,
            archived: false,
        };
        let thread = AgentThread::new(id, scope, goal);
        ThreadStore::new(&root)
            .create(&header, &thread)
            .map_err(Self::store_error)?;
        Ok((root, header, thread))
    }

    pub(super) async fn get_agent_thread(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let root = Self::canonical_root(&state)?;
        let (header, thread, _) = ThreadStore::new(&root)
            .load(&id)
            .map_err(Self::store_error)?;
        Ok(Json(Self::view(&root, &header, &thread)))
    }

    pub(super) async fn send_agent_message(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentSendBody>,
    ) -> Result<Json<AgentRunResponse>, BackendError> {
        let AgentSendBody { text, images } = body;
        let images = images
            .iter()
            .map(|image| {
                let AgentImageBody {
                    media_type,
                    data,
                    name,
                } = image;
                let label = name.as_deref().or(media_type.as_deref()).unwrap_or("image");
                AttachmentHelpers::decode(label, data).map(|bytes| (name.clone(), bytes))
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(Self::attachment_error)?;
        Self::run_agent(&state, &id, AgentInput::Message { text, images }).await
    }

    /// `GET /api/agent/threads/{id}/attachments/{sha}`: an image attached in the thread.
    pub(super) async fn agent_attachment(
        State(state): State<Arc<SharedState>>,
        AxumPath((id, sha)): AxumPath<(String, String)>,
    ) -> Result<axum::response::Response, BackendError> {
        use axum::response::IntoResponse;
        let root = Self::canonical_root(&state)?;
        let (_, thread, _) = ThreadStore::new(&root)
            .load(&id)
            .map_err(Self::store_error)?;
        let (bytes, media_type) =
            AttachmentStore::new(&root)
                .file(&thread, &sha)
                .ok_or_else(|| BackendError::NotFound {
                    item: format!("attachment {sha} of agent thread {id}"),
                })?;
        Ok((
            [
                (axum::http::header::CONTENT_TYPE, media_type),
                (
                    axum::http::header::CACHE_CONTROL,
                    "private, max-age=31536000, immutable".to_string(),
                ),
            ],
            bytes,
        )
            .into_response())
    }

    fn attachment_error(err: AttachmentError) -> BackendError {
        match err {
            AttachmentError::Io { .. } => BackendError::Provider {
                reason: err.to_string(),
            },
            other => BackendError::BadRequest {
                reason: other.to_string(),
            },
        }
    }

    /// What sending `text` would put in front of the model; no model call, no changes.
    pub(super) async fn preview_agent_message(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentMessageBody>,
    ) -> Result<Json<PromptPreview>, BackendError> {
        let root = Self::canonical_root(&state)?;
        let (header, thread, _) = ThreadStore::new(&root)
            .load(&id)
            .map_err(Self::store_error)?;
        let thread_root = WorktreeHelpers::thread_root(&root, header.worktree.as_ref())
            .map_err(Self::worktree_error)?;
        Ok(Json(AgentRunner::preview(
            &thread_root,
            &crate::config::HarnessConfig::default(),
            &thread,
            &body.text,
        )))
    }

    /// Compacts now; an optional `focus` guides the summary.
    pub(super) async fn compact_agent_thread(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        body: Option<Json<AgentCompactBody>>,
    ) -> Result<Json<AgentRunResponse>, BackendError> {
        let AgentCompactBody { focus } = body.map(|Json(b)| b).unwrap_or_default();
        Self::run_agent(&state, &id, AgentInput::Compact(focus)).await
    }

    /// Replaces the thread's summary (the user's edit); empty text clears it.
    pub(super) async fn set_agent_summary(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentSummaryBody>,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let lock = state.agent_lock(&id).await;
        let _guard = lock.lock().await;
        let root = Self::canonical_root(&state)?;
        let store = ThreadStore::new(&root);
        let _writer = store.lock(&id).map_err(Self::store_error)?;
        let (header, mut thread, saved) = store.load(&id).map_err(Self::store_error)?;
        thread.summary = Some(body.summary.trim().to_string()).filter(|s| !s.is_empty());
        store.save(&mut thread, saved).map_err(Self::store_error)?;
        Ok(Json(Self::view(&root, &header, &thread)))
    }

    /// A fresh thread with the same scope, goal and summary; the old one is kept.
    pub(super) async fn handoff_agent_thread(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let root = Self::canonical_root(&state)?;
        let store = ThreadStore::new(&root);
        let (old_header, old, _) = store.load(&id).map_err(Self::store_error)?;
        let new_id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
        let (worktree, notices) = Self::follow_worktree(&root, &new_id, &old_header).await?;
        let header = ThreadHeader {
            id: new_id.clone(),
            created_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            parent: Some(old_header.id.clone()),
            worktree,
            delegated_by_call: None,
            ..old_header
        };
        let mut thread = AgentThread::new(new_id, old.scope, old.goal);
        thread.summary = old.summary;
        store.create(&header, &thread).map_err(Self::store_error)?;
        let mut view = Self::view(&root, &header, &thread);
        view.notices = notices;
        Ok(Json(view))
    }

    /// A new thread from a finished turn of `id`; the source is not changed.
    pub(super) async fn fork_agent_thread(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentForkBody>,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let summary = match body.mode.as_deref() {
            None | Some("full") => false,
            Some("summary") => true,
            Some(other) => {
                return Err(BackendError::BadRequest {
                    reason: format!("fork mode `{other}` is not `full` or `summary`"),
                });
            }
        };
        let root = Self::canonical_root(&state)?;
        let store = ThreadStore::new(&root);
        let (source_header, source, _) = store.load(&id).map_err(Self::store_error)?;
        let choice = Self::choose_model(
            &state,
            RequestedModel {
                provider: body.provider,
                model: body.model,
            },
            Some(&source_header),
        )?;
        if let Some(scope) = &body.scope {
            let scope = ScopeHelpers::normalize_rel_folder(scope);
            if !state.workspace_root.join(&scope).is_dir() {
                return Err(BackendError::BadRequest {
                    reason: format!("scope `{scope}` is not a folder in the repo"),
                });
            }
        }
        let new_id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
        let thread = ForkHelpers::fork(ForkInput {
            source: &source,
            new_id: new_id.clone(),
            keep: body.keep,
            scope: body.scope,
            goal: body.goal.filter(|g| !g.trim().is_empty()),
        })
        .map_err(|reason| BackendError::BadRequest { reason })?;
        let (worktree, notices) = Self::follow_worktree(&root, &new_id, &source_header).await?;
        let header = ThreadHeader {
            title: None,
            id: new_id.clone(),
            goal: thread.goal.clone(),
            created_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            parent: Some(source_header.id.clone()),
            worktree,
            delegated_by_call: None,
            provider: choice.provider.as_str().to_string(),
            model: choice.model,
            effort: source_header.effort.clone(),
            archived: false,
        };
        store.create(&header, &thread).map_err(Self::store_error)?;
        let mut view = if summary {
            Self::run_agent(&state, &new_id, AgentInput::Compact(None))
                .await?
                .0
                .thread
        } else {
            Self::view(&root, &header, &thread)
        };
        view.notices = notices;
        Ok(Json(view))
    }

    /// Adds context (e.g. marked chart nodes and edges) to the thread's next message.
    pub(super) async fn add_agent_context(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentMessageBody>,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let text = body.text.trim();
        if text.is_empty() {
            return Err(BackendError::BadRequest {
                reason: "context text is empty".to_string(),
            });
        }
        let lock = state.agent_lock(&id).await;
        let _guard = lock.lock().await;
        let root = Self::canonical_root(&state)?;
        let store = ThreadStore::new(&root);
        let _writer = store.lock(&id).map_err(Self::store_error)?;
        let (header, mut thread, saved) = store.load(&id).map_err(Self::store_error)?;
        if thread.pending.is_some() {
            return Err(BackendError::BadRequest {
                reason: "answer the pending permission request first".to_string(),
            });
        }
        thread.add_context(text);
        store.save(&mut thread, saved).map_err(Self::store_error)?;
        Ok(Json(Self::view(&root, &header, &thread)))
    }

    /// Replaces the pending `[context]` notes (not sent yet); empty text removes them.
    pub(super) async fn replace_agent_context(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentContextBody>,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let lock = state.agent_lock(&id).await;
        let _guard = lock.lock().await;
        let root = Self::canonical_root(&state)?;
        let store = ThreadStore::new(&root);
        let _writer = store.lock(&id).map_err(Self::store_error)?;
        let (header, mut thread, saved) = store.load(&id).map_err(Self::store_error)?;
        if thread.pending.is_some() {
            return Err(BackendError::BadRequest {
                reason: "answer the pending permission request first".to_string(),
            });
        }
        thread.replace_context(&body.text);
        store.save(&mut thread, saved).map_err(Self::store_error)?;
        Ok(Json(Self::view(&root, &header, &thread)))
    }

    /// The models a thread can use: curated ids of each provider with a key, and the default.
    pub(super) async fn list_agent_models(
        State(state): State<Arc<SharedState>>,
    ) -> Json<AgentModels> {
        let default = Self::default_choice(&state);
        Json(AgentModels::new(default, state.models.available()))
    }

    /// Moves a thread to another provider or model between turns. The history is replayed
    /// to the new model as it is (raw provider items only go back to their own provider).
    pub(super) async fn set_agent_model(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentModelBody>,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let AgentModelBody { provider, model } = body;
        let choice = Self::choose_model(
            &state,
            RequestedModel {
                provider: Some(provider),
                model: Some(model),
            },
            None,
        )?;
        let lock = state.agent_lock(&id).await;
        let _guard = lock.lock().await;
        let root = Self::canonical_root(&state)?;
        let store = ThreadStore::new(&root);
        let _writer = store.lock(&id).map_err(Self::store_error)?;
        let (old, thread, _) = store.load(&id).map_err(Self::store_error)?;
        if thread.pending.is_some() {
            return Err(BackendError::BadRequest {
                reason: "answer the pending permission request first".to_string(),
            });
        }
        let header = ThreadHeader {
            provider: choice.provider.as_str().to_string(),
            model: choice.model,
            ..old
        };
        store.set_header(&header).map_err(Self::store_error)?;
        Ok(Json(Self::view(&root, &header, &thread)))
    }

    /// Sets the thread's reasoning effort for its next model calls. Only providers with an
    /// effort setting (Anthropic) accept it.
    pub(super) async fn set_agent_effort(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentEffortBody>,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let lock = state.agent_lock(&id).await;
        let _guard = lock.lock().await;
        let root = Self::canonical_root(&state)?;
        let store = ThreadStore::new(&root);
        let _writer = store.lock(&id).map_err(Self::store_error)?;
        let (old, thread, _) = store.load(&id).map_err(Self::store_error)?;
        let provider = Self::parse_provider(&old.provider)?;
        let effort = ModelSettings::check_effort(provider, &body.effort).map_err(|err| {
            BackendError::BadRequest {
                reason: err.to_string(),
            }
        })?;
        let header = ThreadHeader {
            effort: Some(effort),
            ..old
        };
        store.set_header(&header).map_err(Self::store_error)?;
        Ok(Json(Self::view(&root, &header, &thread)))
    }

    /// `/status`: model, effort, scope, worktree, tokens, sandbox and MCP servers.
    pub(super) async fn agent_thread_status(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<ThreadStatus>, BackendError> {
        let root = Self::canonical_root(&state)?;
        let (header, thread, _) = ThreadStore::new(&root)
            .load(&id)
            .map_err(Self::store_error)?;
        let thread_root = WorktreeHelpers::thread_root(&root, header.worktree.as_ref())
            .map_err(Self::worktree_error)?;
        let has_key = Provider::parse(&header.provider).is_some_and(|p| state.models.has_key(p));
        Ok(Json(StatusHelpers::thread(StatusInput {
            thread_root: &thread_root,
            header: &header,
            thread: &thread,
            default_effort: state.models.default_effort(),
            compact_at_tokens: AGENT_COMPACT_AT_TOKENS,
            has_key,
        })))
    }

    pub(super) async fn decide_agent_permission(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentDecisionBody>,
    ) -> Result<Json<AgentRunResponse>, BackendError> {
        Self::record_permission_decision(&state, &id, body.decision);
        Self::run_agent(&state, &id, AgentInput::Decision(body.decision)).await
    }

    /// Turns plan mode on or off for the thread's next calls.
    pub(super) async fn set_agent_plan(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentPlanBody>,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let lock = state.agent_lock(&id).await;
        let _guard = lock.lock().await;
        let root = Self::canonical_root(&state)?;
        let store = ThreadStore::new(&root);
        let _writer = store.lock(&id).map_err(Self::store_error)?;
        let (header, mut thread, saved) = store.load(&id).map_err(Self::store_error)?;
        thread.plan = body.on;
        store.save(&mut thread, saved).map_err(Self::store_error)?;
        Ok(Json(Self::view(&root, &header, &thread)))
    }

    /// `!cmd`: runs `argv` through the agent's command gate; the output becomes a
    /// `[command]` note for the next message. `end` is `paused` when it needs approval.
    pub(super) async fn run_agent_command(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentCommandBody>,
    ) -> Result<Json<AgentRunResponse>, BackendError> {
        if body.argv.first().is_none_or(|p| p.trim().is_empty()) {
            return Err(BackendError::BadRequest {
                reason: "`argv` must name a program".to_string(),
            });
        }
        Self::run_agent(&state, &id, AgentInput::Command(body.argv)).await
    }

    /// What the thread changed in its worktree against the commit it started from.
    pub(super) async fn agent_thread_diff(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<WorktreeDiff>, BackendError> {
        let lock = state.agent_lock(&id).await;
        let _guard = lock.lock().await;
        let root = Self::canonical_root(&state)?;
        let (header, _, _) = ThreadStore::new(&root)
            .load(&id)
            .map_err(Self::store_error)?;
        let worktree = Self::require_worktree(&header)?;
        let (dir, target) = (root.clone(), worktree.clone());
        let diff = Self::off_loop(move || WorktreeHelpers::diff(&dir, &target))
            .await?
            .map_err(Self::worktree_error)?;
        Ok(Json(diff))
    }

    /// Acts on the thread's worktree. `remove` deletes the folder and keeps the branch; it
    /// refuses uncommitted changes unless `force`.
    pub(super) async fn agent_thread_worktree(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentWorktreeBody>,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let AgentWorktreeBody { action, force } = body;
        if action != "remove" {
            return Err(BackendError::BadRequest {
                reason: format!("worktree action `{action}` is not `remove`"),
            });
        }
        let lock = state.agent_lock(&id).await;
        let _guard = lock.lock().await;
        let root = Self::canonical_root(&state)?;
        let (header, thread, _) = ThreadStore::new(&root)
            .load(&id)
            .map_err(Self::store_error)?;
        let worktree = Self::require_worktree(&header)?;
        // A delegated child works in its parent's checkout; removing it would delete the
        // parent's worktree too.
        if let (Some(_), Some(parent)) = (&header.delegated_by_call, &header.parent) {
            return Err(BackendError::BadRequest {
                reason: format!(
                    "thread `{id}` was delegated by `{parent}` and shares its worktree; remove it from the parent thread"
                ),
            });
        }
        let (dir, target) = (root.clone(), worktree.clone());
        Self::off_loop(move || WorktreeHelpers::remove(&dir, &target, force))
            .await?
            .map_err(Self::worktree_error)?;
        let mut view = Self::view(&root, &header, &thread);
        view.notices.push(format!(
            "Worktree removed. Branch `{0}` is kept: merge it with `git merge {0}`, open a pull request, or delete it with `git branch -D {0}`.",
            worktree.branch
        ));
        Ok(Json(view))
    }

    async fn run_agent(
        state: &SharedState,
        id: &str,
        input: AgentInput,
    ) -> Result<Json<AgentRunResponse>, BackendError> {
        let lock = state.agent_lock(id).await;
        let _guard = lock.lock().await;
        let root = Self::canonical_root(state)?;
        let store = ThreadStore::new(&root);
        let _writer = store.lock(id).map_err(Self::store_error)?;
        let (header, mut thread, saved) = store.load(id).map_err(Self::store_error)?;
        let client = Self::thread_client(state, &header)?;
        let thread_root = WorktreeHelpers::thread_root(&root, header.worktree.as_ref())
            .map_err(Self::worktree_error)?;
        let runner = AgentRunner {
            client: &client,
            workspace_root: &thread_root,
            config: &crate::config::HarnessConfig::default(),
            model: &header.model,
            max_tokens: AGENT_MAX_TOKENS,
            max_steps: AGENT_MAX_STEPS,
            compact_at_tokens: AGENT_COMPACT_AT_TOKENS,
        };
        let mut events = Vec::new();
        if let AgentInput::Message { images, .. } = &input
            && !images.is_empty()
            && thread.pending.is_none()
        {
            let new: Vec<NewImage<'_>> = images
                .iter()
                .map(|(name, bytes)| NewImage {
                    name: name.as_deref(),
                    bytes,
                })
                .collect();
            AttachmentStore::new(&root)
                .attach(&mut thread, &new)
                .map_err(Self::attachment_error)?;
        }
        let calls_model = !matches!(input, AgentInput::Command(_));
        let result = match input {
            AgentInput::Message { text, .. } => {
                runner
                    .send(&mut thread, &text, &mut |e| events.push(e))
                    .await
            }
            AgentInput::Decision(decision) => {
                runner
                    .resume(&mut thread, decision, &mut |e| events.push(e))
                    .await
            }
            AgentInput::Command(argv) => {
                runner
                    .command(&mut thread, argv, &mut |e| events.push(e))
                    .await
            }
            AgentInput::Compact(focus) => runner
                .compact(&mut thread, focus.as_deref(), &mut |e| events.push(e))
                .await
                .map(|_| RunEnd::Done(crate::llm::StopReason::EndTurn)),
        };
        if calls_model {
            match &result {
                Ok(_) => state.note_model_call(None),
                Err(AgentError::Llm(err)) => state.note_model_call(Some(err.to_string())),
                Err(_) => {}
            }
        }
        // Save even when the model call failed: the user's message is kept as the unsent tail.
        store.save(&mut thread, saved).map_err(Self::store_error)?;
        let end = match result.map_err(Self::agent_error)? {
            RunEnd::Done(_) => "done",
            RunEnd::Paused(_) => "paused",
            RunEnd::StepLimit => "step_limit",
            RunEnd::Blocked(_) => "blocked",
        };
        Ok(Json(AgentRunResponse {
            end,
            events,
            thread: Self::view(&root, &header, &thread),
        }))
    }

    /// Runs slow synchronous work (git, a file lock) off the async workers.
    pub(super) async fn off_loop<T, E>(
        work: impl FnOnce() -> Result<T, E> + Send + 'static,
    ) -> Result<Result<T, E>, BackendError>
    where
        T: Send + 'static,
        E: Send + 'static,
    {
        tokio::task::spawn_blocking(work)
            .await
            .map_err(|err| BackendError::Provider {
                reason: format!("background task failed: {err}"),
            })
    }

    /// A worktree for a new thread, or `None` when the repo cannot have one.
    async fn new_worktree(
        root: &std::path::Path,
        id: &str,
        from: Option<&str>,
    ) -> Result<Option<ThreadWorktree>, BackendError> {
        let (root, id, from) = (root.to_path_buf(), id.to_string(), from.map(str::to_string));
        Self::off_loop(move || {
            WorktreeHelpers::create(NewWorktree {
                root: &root,
                thread_id: &id,
                from: from.as_deref(),
            })
        })
        .await?
        .map_err(Self::worktree_error)
    }

    /// A fork or handoff gets its own worktree when the source has one, branched from the
    /// source branch tip. Uncommitted changes in the source worktree are not carried over.
    async fn follow_worktree(
        root: &std::path::Path,
        new_id: &str,
        source: &ThreadHeader,
    ) -> Result<(Option<ThreadWorktree>, Vec<String>), BackendError> {
        let Some(source_wt) = &source.worktree else {
            return Ok((None, Vec::new()));
        };
        let worktree = Self::new_worktree(root, new_id, Some(&source_wt.branch)).await?;
        let mut notices = Vec::new();
        if let Some(new_wt) = &worktree {
            notices.push(format!(
                "New branch `{}` starts from the last commit of `{}`.",
                new_wt.branch, source_wt.branch
            ));
            let (dir, source_dir) = (root.to_path_buf(), source_wt.clone());
            let dirty = Self::off_loop(move || WorktreeHelpers::is_dirty(&dir, &source_dir))
                .await?
                .unwrap_or(false);
            if dirty {
                notices.push(format!(
                    "The worktree of thread `{}` has uncommitted changes; they are not carried over. Commit them there and fork again to keep them.",
                    source.id
                ));
            }
        }
        Ok((worktree, notices))
    }

    fn require_worktree(header: &ThreadHeader) -> Result<&ThreadWorktree, BackendError> {
        header
            .worktree
            .as_ref()
            .ok_or_else(|| BackendError::BadRequest {
                reason: format!(
                    "thread `{}` runs in the main tree; it has no worktree",
                    header.id
                ),
            })
    }

    /// The client for the thread's provider. A provider without a key is a 400.
    pub(super) fn thread_client(
        state: &SharedState,
        header: &ThreadHeader,
    ) -> Result<Arc<ModelClient>, BackendError> {
        let provider = Self::parse_provider(&header.provider)?;
        let effort = header.effort.as_deref();
        state
            .models
            .client_with_effort(provider, effort)
            .map_err(|err| match err {
                LlmError::MissingKey { var } => Self::no_key(provider, var),
                other => BackendError::Provider {
                    reason: other.to_string(),
                },
            })
    }

    /// Resolves the provider and model a request asks for. Unset fields come from
    /// `inherit` (a fork's source), else the server default; a provider without a default
    /// model gets its first curated one. The provider must have a key.
    pub(super) fn choose_model(
        state: &SharedState,
        requested: RequestedModel,
        inherit: Option<&ThreadHeader>,
    ) -> Result<ModelChoice, BackendError> {
        let RequestedModel { provider, model } = requested;
        let provider = provider.filter(|p| !p.trim().is_empty());
        let model = model
            .map(|m| m.trim().to_string())
            .filter(|m| !m.is_empty());
        let fallback = match inherit {
            Some(header) => Some(ModelChoice {
                provider: Self::parse_provider(&header.provider)?,
                model: header.model.clone(),
            }),
            None => Self::default_choice(state),
        };
        let choice = match (provider, model, fallback) {
            (None, None, Some(fallback)) => fallback,
            (None, Some(model), Some(fallback)) => ModelChoice {
                provider: fallback.provider,
                model,
            },
            (None, _, None) => {
                return Err(BackendError::ModelUnavailable {
                    reason: state
                        .model
                        .as_ref()
                        .err()
                        .cloned()
                        .unwrap_or_else(|| "no model configured".to_string()),
                });
            }
            (Some(raw), model, fallback) => {
                let provider = Self::parse_provider(&raw)?;
                let model = model
                    .or_else(|| fallback.filter(|f| f.provider == provider).map(|f| f.model))
                    .or_else(|| provider.curated_models().first().map(|m| (*m).to_string()))
                    .unwrap_or_default();
                ModelChoice { provider, model }
            }
        };
        if !state.models.has_key(choice.provider) {
            return Err(Self::no_key(choice.provider, choice.provider.key_var()));
        }
        Ok(choice)
    }

    /// The server's model: the one built at startup, else the configured one
    /// (`CONNOR_PROVIDER` / `CONNOR_MODEL`) once its provider has a key (a `/login` key).
    pub(super) fn default_choice(state: &SharedState) -> Option<ModelChoice> {
        if let Ok(handle) = &state.model {
            return Some(ModelChoice {
                provider: handle.settings.provider,
                model: handle.settings.model.clone(),
            });
        }
        ModelSettings::from_env()
            .ok()
            .filter(|settings| state.models.has_key(settings.provider))
            .map(|settings| ModelChoice {
                provider: settings.provider,
                model: settings.model,
            })
    }

    /// The default model and its client from the pool, as threads get theirs: a `/login`
    /// key of its provider wins over the startup client and the environment key. The error
    /// says why there is no model (never a key).
    pub(super) fn default_model(
        state: &SharedState,
    ) -> Result<(Arc<ModelClient>, ModelChoice), String> {
        let Some(choice) = Self::default_choice(state) else {
            return Err(state
                .model
                .as_ref()
                .err()
                .cloned()
                .unwrap_or_else(|| "no model configured".to_string()));
        };
        let client = state
            .models
            .client(choice.provider)
            .map_err(|err| err.to_string())?;
        Ok((client, choice))
    }

    /// `anthropic claude-opus-5-5`: the default model's label, or `unavailable`.
    pub(super) fn default_label(state: &SharedState) -> String {
        Self::default_choice(state).map_or_else(
            || "unavailable".to_string(),
            |c| format!("{} {}", c.provider.as_str(), c.model),
        )
    }

    fn parse_provider(raw: &str) -> Result<Provider, BackendError> {
        Provider::parse(raw).ok_or_else(|| BackendError::BadRequest {
            reason: format!("provider `{raw}` is not `anthropic`, `openai` or `openrouter`"),
        })
    }

    fn no_key(provider: Provider, var: &str) -> BackendError {
        BackendError::BadRequest {
            reason: format!("no key for {}; set {var}", provider.as_str()),
        }
    }

    pub(super) fn canonical_root(state: &SharedState) -> Result<PathBuf, BackendError> {
        state
            .workspace_root
            .canonicalize()
            .map_err(|source| BackendError::Io {
                path: state.workspace_root.display().to_string(),
                source,
            })
    }

    /// The thread's lines as the UI shows them, live or reopened (see [`DisplayHelpers`]).
    fn transcript(thread: &AgentThread) -> Vec<TranscriptEntry> {
        let points = ForkHelpers::fork_points(thread);
        let mut transcript = Vec::new();
        for item in DisplayHelpers::items(thread) {
            match item {
                DisplayItem::Block {
                    message,
                    at,
                    role,
                    block,
                } => {
                    // The last text of a finished turn is a fork point.
                    let last_text = thread.messages[message]
                        .content
                        .iter()
                        .rposition(|b| matches!(b, ContentBlock::Text { .. }));
                    let fork_at = (last_text == Some(at) && points.contains(&(message + 1)))
                        .then_some(message + 1);
                    transcript.push(Self::block_entry(role, block, fork_at));
                }
                DisplayItem::Command(run) => transcript.extend([
                    TranscriptEntry::User {
                        text: format!("! {}", run.command),
                    },
                    TranscriptEntry::ToolCall {
                        id: run.id.clone(),
                        name: "run_command".to_string(),
                        input: run.input(),
                    },
                    TranscriptEntry::ToolResult {
                        id: run.id,
                        content: run.output.to_string(),
                        is_error: run.is_error,
                    },
                ]),
                DisplayItem::Attached(text) => transcript.push(TranscriptEntry::Notice { text }),
                DisplayItem::Context(text) => transcript.push(TranscriptEntry::User {
                    text: format!("[context] {text}"),
                }),
                DisplayItem::Event(event) => transcript.push(TranscriptEntry::Event {
                    event: event.clone(),
                }),
            }
        }
        transcript
    }

    fn block_entry(role: Role, block: &ContentBlock, fork_at: Option<usize>) -> TranscriptEntry {
        match (role, block) {
            (Role::User, ContentBlock::Text { text }) => {
                TranscriptEntry::User { text: text.clone() }
            }
            (Role::Assistant, ContentBlock::Text { text }) => TranscriptEntry::Assistant {
                text: text.clone(),
                fork_at,
            },
            (_, ContentBlock::ToolUse { id, name, input }) => TranscriptEntry::ToolCall {
                id: id.clone(),
                name: name.clone(),
                input: input.clone(),
            },
            (
                _,
                ContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                },
            ) => TranscriptEntry::ToolResult {
                id: tool_use_id.clone(),
                content: content.clone(),
                is_error: *is_error,
            },
            (_, ContentBlock::Image(image)) => TranscriptEntry::Image {
                sha256: image.sha256.clone(),
                media_type: image.media_type.clone(),
                name: image.name.clone(),
                width: image.width,
                height: image.height,
                bytes: image.bytes,
            },
        }
    }

    pub(super) fn view(
        root: &std::path::Path,
        header: &ThreadHeader,
        thread: &AgentThread,
    ) -> AgentThreadView {
        let transcript = Self::transcript(thread);
        AgentThreadView {
            id: header.id.clone(),
            scope: thread.scope.clone(),
            goal: thread.goal.clone(),
            title: header.title.clone(),
            provider: header.provider.clone(),
            model: header.model.clone(),
            effort: header.effort.clone(),
            parent: header.parent.clone(),
            pending: thread.pending.as_ref().map(|p| p.approval.clone()),
            pending_child: thread.pending.as_ref().and_then(|p| p.child_thread.clone()),
            transcript,
            summary: thread.summary.clone(),
            context_tokens: thread.context_tokens,
            pending_context: thread.pending_context(),
            plan: thread.plan,
            todos: thread.todos.clone(),
            worktree: header.worktree.as_ref().map(|w| WorktreeView {
                path: w.path.clone(),
                branch: w.branch.clone(),
                base: w.base.clone(),
                exists: WorktreeHelpers::exists(root, w),
            }),
            notices: Vec::new(),
        }
    }

    pub(super) fn store_error(err: StoreError) -> BackendError {
        match err {
            StoreError::NotFound { id } => BackendError::NotFound {
                item: format!("agent thread {id}"),
            },
            StoreError::Locked { .. } => BackendError::Conflict {
                reason: err.to_string(),
            },
            other => BackendError::Provider {
                reason: other.to_string(),
            },
        }
    }

    pub(super) fn worktree_error(err: WorktreeError) -> BackendError {
        match err {
            WorktreeError::Dirty { .. } | WorktreeError::BranchGone { .. } => {
                BackendError::Conflict {
                    reason: err.to_string(),
                }
            }
            other => BackendError::Provider {
                reason: other.to_string(),
            },
        }
    }

    fn agent_error(err: AgentError) -> BackendError {
        match err {
            AgentError::Llm(err) => BackendError::Provider {
                reason: err.to_string(),
            },
            other => BackendError::Conflict {
                reason: other.to_string(),
            },
        }
    }
}

enum AgentInput {
    /// The text and the decoded images `(name, bytes)` attached to it.
    Message {
        text: String,
        images: Vec<(Option<String>, Vec<u8>)>,
    },
    Decision(Decision),
    /// With the optional focus for the summary.
    Compact(Option<String>),
    /// `!cmd`.
    Command(Vec<String>),
}
