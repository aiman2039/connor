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
    AgentError, AgentEvent, AgentRunner, AgentThread, Approval, Decision, PromptPreview, RunEnd,
    StoreError, ThreadHeader, ThreadStore,
};
use crate::error::BackendError;
use crate::llm::{ContentBlock, Role};
use crate::scope::ScopeHelpers;

/// Model calls per request before the run stops and asks the user to continue.
const AGENT_MAX_STEPS: usize = 30;
const AGENT_MAX_TOKENS: u32 = 16_000;
/// Compact a thread once a model call used more tokens than this.
const AGENT_COMPACT_AT_TOKENS: u64 = 150_000;

#[derive(Deserialize)]
pub struct CreateAgentThreadBody {
    pub scope: String,
    #[serde(default)]
    pub goal: String,
}

#[derive(Deserialize)]
pub struct AgentMessageBody {
    pub text: String,
}

#[derive(Deserialize)]
pub struct AgentSummaryBody {
    pub summary: String,
}

#[derive(Deserialize)]
pub struct AgentDecisionBody {
    pub decision: Decision,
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
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentThreadView {
    pub id: String,
    pub scope: String,
    pub goal: String,
    pub provider: String,
    pub model: String,
    pub pending: Option<Approval>,
    pub transcript: Vec<TranscriptEntry>,
    /// Summary of compacted turns (editable).
    pub summary: Option<String>,
    /// Tokens the last model call used.
    pub context_tokens: u64,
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
    ) -> Result<Json<Vec<ThreadHeader>>, BackendError> {
        let store = ThreadStore::new(&state.workspace_root);
        Ok(Json(store.list().map_err(Self::store_error)?))
    }

    pub(super) async fn create_agent_thread(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<CreateAgentThreadBody>,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let handle = Self::model_handle(&state)?;
        let scope = ScopeHelpers::normalize_rel_folder(&body.scope);
        if !state.workspace_root.join(&scope).is_dir() {
            return Err(BackendError::BadRequest {
                reason: format!("scope `{scope}` is not a folder in the repo"),
            });
        }
        let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
        let header = ThreadHeader {
            id: id.clone(),
            goal: body.goal.clone(),
            provider: handle.settings.provider.as_str().to_string(),
            model: handle.settings.model.clone(),
            created_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
        };
        let thread = AgentThread::new(id, scope, body.goal);
        ThreadStore::new(&state.workspace_root)
            .create(&header, &thread)
            .map_err(Self::store_error)?;
        Ok(Json(Self::view(&header, &thread)))
    }

    pub(super) async fn get_agent_thread(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let (header, thread, _) = ThreadStore::new(&state.workspace_root)
            .load(&id)
            .map_err(Self::store_error)?;
        Ok(Json(Self::view(&header, &thread)))
    }

    pub(super) async fn send_agent_message(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentMessageBody>,
    ) -> Result<Json<AgentRunResponse>, BackendError> {
        Self::run_agent(&state, &id, AgentInput::Message(body.text)).await
    }

    /// What sending `text` would put in front of the model; no model call, no changes.
    pub(super) async fn preview_agent_message(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentMessageBody>,
    ) -> Result<Json<PromptPreview>, BackendError> {
        let root = Self::canonical_root(&state)?;
        let (_, thread, _) = ThreadStore::new(&root)
            .load(&id)
            .map_err(Self::store_error)?;
        Ok(Json(AgentRunner::preview(
            &root,
            &crate::config::HarnessConfig::default(),
            &thread,
            &body.text,
        )))
    }

    pub(super) async fn compact_agent_thread(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<AgentRunResponse>, BackendError> {
        Self::run_agent(&state, &id, AgentInput::Compact).await
    }

    /// Replaces the thread's summary (the user's edit); empty text clears it.
    pub(super) async fn set_agent_summary(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentSummaryBody>,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let lock = state.agent_lock(&id).await;
        let _guard = lock.lock().await;
        let store = ThreadStore::new(&state.workspace_root);
        let (header, mut thread, saved) = store.load(&id).map_err(Self::store_error)?;
        thread.summary = Some(body.summary.trim().to_string()).filter(|s| !s.is_empty());
        store.save(&thread, saved).map_err(Self::store_error)?;
        Ok(Json(Self::view(&header, &thread)))
    }

    /// A fresh thread with the same scope, goal and summary; the old one is kept.
    pub(super) async fn handoff_agent_thread(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let store = ThreadStore::new(&state.workspace_root);
        let (old_header, old, _) = store.load(&id).map_err(Self::store_error)?;
        let new_id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
        let header = ThreadHeader {
            id: new_id.clone(),
            created_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            ..old_header
        };
        let mut thread = AgentThread::new(new_id, old.scope, old.goal);
        thread.summary = old.summary;
        store.create(&header, &thread).map_err(Self::store_error)?;
        Ok(Json(Self::view(&header, &thread)))
    }

    pub(super) async fn decide_agent_permission(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentDecisionBody>,
    ) -> Result<Json<AgentRunResponse>, BackendError> {
        Self::run_agent(&state, &id, AgentInput::Decision(body.decision)).await
    }

    async fn run_agent(
        state: &SharedState,
        id: &str,
        input: AgentInput,
    ) -> Result<Json<AgentRunResponse>, BackendError> {
        let handle = Self::model_handle(state)?;
        let lock = state.agent_lock(id).await;
        let _guard = lock.lock().await;
        let root = Self::canonical_root(state)?;
        let store = ThreadStore::new(&root);
        let (header, mut thread, saved) = store.load(id).map_err(Self::store_error)?;
        if header.provider != handle.settings.provider.as_str()
            || header.model != handle.settings.model
        {
            return Err(BackendError::BadRequest {
                reason: format!(
                    "thread `{id}` uses {} {}, but the server runs {}",
                    header.provider,
                    header.model,
                    handle.settings.label()
                ),
            });
        }
        let runner = AgentRunner {
            client: &handle.client,
            workspace_root: &root,
            config: &crate::config::HarnessConfig::default(),
            model: &handle.settings.model,
            max_tokens: AGENT_MAX_TOKENS,
            max_steps: AGENT_MAX_STEPS,
            compact_at_tokens: AGENT_COMPACT_AT_TOKENS,
        };
        let mut events = Vec::new();
        let result = match input {
            AgentInput::Message(text) => {
                runner
                    .send(&mut thread, &text, &mut |e| events.push(e))
                    .await
            }
            AgentInput::Decision(decision) => {
                runner
                    .resume(&mut thread, decision, &mut |e| events.push(e))
                    .await
            }
            AgentInput::Compact => runner
                .compact(&mut thread, &mut |e| events.push(e))
                .await
                .map(|_| RunEnd::Done(crate::llm::StopReason::EndTurn)),
        };
        // Save even when the model call failed: the user's message is kept as the unsent tail.
        store.save(&thread, saved).map_err(Self::store_error)?;
        let end = match result.map_err(Self::agent_error)? {
            RunEnd::Done(_) => "done",
            RunEnd::Paused(_) => "paused",
            RunEnd::StepLimit => "step_limit",
            RunEnd::Blocked(_) => "blocked",
        };
        Ok(Json(AgentRunResponse {
            end,
            events,
            thread: Self::view(&header, &thread),
        }))
    }

    fn model_handle(state: &SharedState) -> Result<&super::ModelHandle, BackendError> {
        state
            .model
            .as_ref()
            .map_err(|reason| BackendError::ModelUnavailable {
                reason: reason.clone(),
            })
    }

    fn canonical_root(state: &SharedState) -> Result<PathBuf, BackendError> {
        state
            .workspace_root
            .canonicalize()
            .map_err(|source| BackendError::Io {
                path: state.workspace_root.display().to_string(),
                source,
            })
    }

    fn view(header: &ThreadHeader, thread: &AgentThread) -> AgentThreadView {
        let mut transcript = Vec::new();
        for message in &thread.messages {
            for block in &message.content {
                transcript.push(match (message.role, block) {
                    (Role::User, ContentBlock::Text { text }) => {
                        TranscriptEntry::User { text: text.clone() }
                    }
                    (Role::Assistant, ContentBlock::Text { text }) => {
                        TranscriptEntry::Assistant { text: text.clone() }
                    }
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
                });
            }
        }
        AgentThreadView {
            id: header.id.clone(),
            scope: thread.scope.clone(),
            goal: thread.goal.clone(),
            provider: header.provider.clone(),
            model: header.model.clone(),
            pending: thread.pending.as_ref().map(|p| p.approval.clone()),
            transcript,
            summary: thread.summary.clone(),
            context_tokens: thread.context_tokens,
        }
    }

    fn store_error(err: StoreError) -> BackendError {
        match err {
            StoreError::NotFound { id } => BackendError::NotFound {
                item: format!("agent thread {id}"),
            },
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
    Message(String),
    Decision(Decision),
    Compact,
}
