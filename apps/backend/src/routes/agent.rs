//! HTTP API for agent threads. The thread log (`.connor-state/threads/`) is the source of
//! truth. One run per thread at a time; a run is a background task that saves after each
//! step (see [`super::agent_runs`]).

use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{RouteHelpers, SharedState};
use crate::acp::client::CliOneShot;
use crate::agent::{
    AgentEvent, AgentRunner, AgentThread, Approval, AttachmentHelpers, AttachmentStore, CliStates,
    Decision, DisplayHelpers, DisplayItem, ForgeItem, ForgeRef, ForgeStart, ForkHelpers, ForkInput,
    Gh, HandoffHelpers, ModelFallback, NewWorktree, PermissionMode, PlanProposal, PromptPreview,
    ProposalHelpers, RunEnd, RunLimits, StatusHelpers, StatusInput, ThreadHeader, ThreadOrigin,
    ThreadStatus, ThreadStore, ThreadSummary, ThreadWorktree, TodoItem, WorktreeDiff,
    WorktreeHelpers, WorktreeScriptHelpers,
};
use crate::config::{LayeredSettings, SettingLock};
use crate::error::BackendError;
use crate::llm::{
    ApiAccount, ContentBlock, InstanceStatus, LlmError, ModelChoice, ModelClient, ModelSettings,
    Provider, ProviderInstances, Role, SystemHost,
};
use crate::scope::ScopeHelpers;

/// Model calls per web run before it stops and asks the user to continue (other frontends:
/// [`RunLimits::DEFAULT_MAX_STEPS`]).
pub(super) const AGENT_MAX_STEPS: usize = 30;
/// Body limit of `POST …/messages`: 8 images of 5 MB as base64, plus the text.
pub const SEND_BODY_LIMIT: usize =
    crate::agent::MAX_IMAGES_PER_MESSAGE * crate::agent::MAX_IMAGE_BYTES * 4 / 3 + 1024 * 1024;

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
pub struct CreateAgentThreadBody {
    pub scope: String,
    #[serde(default)]
    #[cfg_attr(test, ts(optional = nullable))]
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
    /// Start from a GitHub issue or pull request (`123`, `#123`, `owner/repo#123` or a
    /// URL): its title is the goal (when `goal` is empty), its text a `[context]` note, a
    /// pull request's head commit the start of the worktree. Needs the `gh` CLI.
    #[serde(default)]
    pub issue: Option<String>,
    /// Make a lead thread (#657): the model may start and follow threads on components
    /// (`spawn_thread`, `list_threads`, `read_thread`, `wait_threads`). Only the user sets
    /// it, here; nothing changes it later.
    #[serde(default)]
    #[cfg_attr(test, ts(optional = nullable))]
    pub orchestrate: bool,
}

/// `POST /api/agent/threads/{id}/model`.
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentModelBody {
    pub provider: String,
    pub model: String,
}

/// `POST /api/agent/threads/{id}/effort`.
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentEffortBody {
    /// `low`, `medium`, `high`, `xhigh` or `max`.
    pub effort: String,
}

/// `PUT /api/agent/threads/{id}/context`: the new pending context; empty removes it.
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentContextBody {
    #[serde(default)]
    #[cfg_attr(test, ts(optional = nullable))]
    pub text: String,
}

/// One entry of `GET /api/agent/models`.
#[derive(Debug, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentModelOption {
    /// `openrouter`, or a named API instance `openrouter:work`.
    pub provider: String,
    pub model: String,
    pub label: String,
}

/// `GET /api/agent/models`: what a thread can run on.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentModels {
    /// The server's model (`CONNOR_PROVIDER` / `CONNOR_MODEL`); `None` when it has no key.
    pub default: Option<ModelChoice>,
    /// Curated models of each provider and named API instance with a key, plus the
    /// default. Any other model id of those providers is accepted too.
    pub available: Vec<AgentModelOption>,
    /// Providers with a key, in display order.
    pub providers: Vec<Provider>,
    /// CLI provider instances (`~/.connor/providers.jsonc`) with their status. A thread
    /// moves to one with provider `cli:<id>`; its new session gets the history handoff.
    pub instances: Vec<InstanceStatus>,
    /// `model.*` keys that the managed settings lock: a choice with another value is
    /// refused.
    pub locks: Vec<SettingLock>,
    /// What `model.provider` names (`anthropic`, `openrouter:work`, `cli:claude-work`):
    /// a new thread starts on it. Absent when the setting is not valid.
    #[serde(rename = "defaultProvider", skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub default_provider: Option<String>,
    /// Why `model.provider` cannot be used (an unknown instance).
    #[serde(rename = "defaultError", skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub default_error: Option<String>,
}

impl AgentModels {
    /// Curated models of each provider in `providers` (those with a key), plus `default`
    /// first in its provider's group. Shared by the route and `connor tui`.
    pub fn new(default: Option<ModelChoice>, providers: Vec<Provider>) -> Self {
        let accounts: Vec<ApiAccount> = providers.iter().copied().map(ApiAccount::of).collect();
        let mut models = Self {
            default,
            available: Vec::new(),
            providers,
            instances: Vec::new(),
            default_provider: None,
            default_error: None,
            locks: LayeredSettings::locks()
                .into_iter()
                .filter(|l| l.key.starts_with("model."))
                .collect(),
        };
        models.add_accounts(&accounts);
        models
    }

    /// Adds the curated models of each named API instance with a key (`openrouter:work`).
    #[must_use]
    pub fn with_api_instances(mut self, accounts: &[ApiAccount]) -> Self {
        self.add_accounts(accounts);
        self
    }

    fn add_accounts(&mut self, accounts: &[ApiAccount]) {
        for account in accounts {
            let label = account.label();
            let default_model = self
                .default
                .as_ref()
                .filter(|d| d.account() == *account)
                .map(|d| d.model.clone());
            let curated = account
                .provider
                .curated_models()
                .iter()
                .map(|m| (*m).to_string());
            for model in default_model.clone().into_iter().chain(curated) {
                if self
                    .available
                    .iter()
                    .any(|o| o.provider == label && o.model == model)
                {
                    continue;
                }
                self.available.push(AgentModelOption {
                    provider: label.clone(),
                    label: if Some(&model) == default_model.as_ref() {
                        format!("{model} (default)")
                    } else {
                        model.clone()
                    },
                    model,
                });
            }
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
    /// The GitHub issue or pull request the thread starts from.
    pub forge: Option<ForgeItem>,
    /// A lead thread (`ThreadHeader::orchestrate`), asked for by the user.
    pub orchestrate: bool,
}

/// Provider and model as a request names them; either may be left out.
#[derive(Default)]
pub(super) struct RequestedModel {
    pub provider: Option<String>,
    pub model: Option<String>,
}

/// `POST /api/agent/threads/{id}/worktree`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum WorktreeAction {
    /// Delete the worktree folder; the branch is kept.
    Remove,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentWorktreeBody {
    pub action: WorktreeAction,
    /// Discard uncommitted changes.
    #[serde(default)]
    #[cfg_attr(test, ts(optional = nullable))]
    pub force: bool,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentMessageBody {
    pub text: String,
}

/// `POST /api/agent/threads/{id}/messages`: the text and the images attached to it.
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentSendBody {
    pub text: String,
    #[serde(default)]
    #[cfg_attr(test, ts(as = "Option<Vec<AgentImageBody>>", optional))]
    pub images: Vec<AgentImageBody>,
}

/// One pasted or dropped image: base64 (or a `data:` URL). The type is checked from the
/// bytes; `media_type` is only a hint.
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "ImageBody"))]
pub struct AgentImageBody {
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    pub media_type: Option<String>,
    pub data: String,
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    pub name: Option<String>,
}

/// `POST /api/agent/threads/{id}/fork`.
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentForkBody {
    /// Messages to keep (a `forkAt` value from the transcript); omitted = all finished turns.
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    pub keep: Option<usize>,
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    pub scope: Option<String>,
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    pub goal: Option<String>,
    /// `full` (default) copies the messages; `summary` then compacts them (needs a model).
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    pub mode: Option<String>,
    /// Provider for the fork; default: the source thread's.
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    pub provider: Option<String>,
    /// Model for the fork; default: the source thread's.
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    pub model: Option<String>,
}

/// `POST /api/agent/threads/{id}/compact`; the body is optional.
#[derive(Default, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentCompactBody {
    /// What the summary must keep in detail (e.g. "keep the API decisions").
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    pub focus: Option<String>,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentSummaryBody {
    pub summary: String,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentDecisionBody {
    pub decision: Decision,
    /// The user's pick for a paused `ask_user` question; when set, it answers the question
    /// and `decision` is not used.
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    pub answer: Option<crate::agent::QuestionAnswer>,
}

/// `POST /api/agent/threads/{id}/start`: starts a run without waiting for it.
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum AgentStartBody {
    Message(AgentSendBody),
    Decision(AgentDecisionBody),
    Command(AgentCommandBody),
    Compact(AgentCompactBody),
    /// Resume a lead's interrupted `wait_threads` (#657): `{"resume_wait": {}}`.
    ResumeWait(AgentResumeWaitBody),
}

/// `{"resume_wait": {}}` of `POST /api/agent/threads/{id}/start`: no fields.
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentResumeWaitBody {}

/// A lead's `wait_threads` that a restart of `connor serve` interrupted (#657). Nothing
/// runs until the user resumes it (`{"resume_wait": {}}`).
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct InterruptedWaitView {
    /// The threads it waits on.
    pub threads: usize,
    /// Seconds left before its deadline; `0` = the wait ends at once on resume.
    pub remaining_secs: u64,
}

/// `POST /api/agent/preview`: what a new thread on `scope` would get (#728).
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ScopePreviewBody {
    pub scope: String,
    /// The first message, to show it wrapped; empty shows only the system prompt.
    #[serde(default)]
    #[cfg_attr(test, ts(optional = nullable))]
    pub text: String,
}

/// `PUT /api/agent/threads/{id}/prompt-parts`: the whole new setting (#728).
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PromptPartsBody {
    /// Sources of the parts to leave out (`pack: edges`, `apps/AGENTS.md`, …).
    pub off: Vec<String>,
    /// Repo-relative files pinned into the system prompt, in order. A file pinned already
    /// keeps the text it had when pinned.
    pub pins: Vec<String>,
}

/// The user's changes to the thread's system prompt (#728).
#[derive(Debug, Default, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PromptPartsView {
    pub off: Vec<String>,
    pub pins: Vec<String>,
}

/// `POST /api/agent/threads/{id}/plan`.
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentPlanBody {
    pub on: bool,
}

/// `POST /api/agent/threads/{id}/command`: a `!cmd` from the composer.
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentCommandBody {
    pub argv: Vec<String>,
}

/// One line of the conversation as the UI shows it.
#[derive(Debug, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TranscriptEntry {
    User {
        text: String,
    },
    Assistant {
        text: String,
        /// Set on the last text of a finished turn: pass it as `keep` to fork here.
        #[serde(skip_serializing_if = "Option::is_none")]
        #[cfg_attr(test, ts(optional))]
        fork_at: Option<usize>,
    },
    ToolCall {
        id: String,
        name: String,
        #[cfg_attr(test, ts(type = "unknown"))]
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
    /// The model's readable reasoning for the assistant turn that follows (saved in the
    /// turn's raw output: Anthropic thinking text, OpenAI reasoning summaries).
    Reasoning {
        text: String,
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
#[cfg_attr(test, derive(ts_rs::TS))]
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
    /// The model's plan (`propose_plan` tool); `null` = none.
    pub proposal: Option<PlanProposal>,
    /// The `permissions` setting of this server: `auto` (calls that need approval run
    /// without asking, except the protected ones) or `ask`.
    pub permissions: String,
    /// The thread's git worktree; `None` = it runs in the main tree.
    pub worktree: Option<WorktreeView>,
    /// Things the user should know about this response (e.g. what a fork did not carry over).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, ts(as = "Option<Vec<String>>", optional))]
    pub notices: Vec<String>,
    /// A run is in progress on this server: follow it on `GET …/events`.
    pub running: bool,
    /// A lead's interrupted `wait_threads` waiting for the user's Resume (#657). Ignore it
    /// while `running` (a live wait is saved too).
    pub interrupted_wait: Option<InterruptedWaitView>,
    /// Messages queued on the thread (#781), oldest first: the next one starts when a run
    /// ends done. With no run they wait for the user (after a restart, an error, a cancel).
    pub queued: Vec<crate::agent::QueuedMessage>,
    /// Parts of the system prompt turned off and files pinned in it (#728).
    pub prompt_parts: PromptPartsView,
    /// Tool calls per tool and the pack sections they named (#728).
    pub context_use: crate::agent::ContextUse,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "AgentWorktree"))]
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
    /// Its `scripts.setup` ran and failed (the thread notice has the output).
    pub setup_failed: bool,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct AgentRunResponse {
    /// `end` is the tag: `done`, `paused`, `step_limit`, `blocked` (a prompt hook refused
    /// the message) or `cancelled`; `stop`, `approval` and `reason` sit beside it.
    #[serde(flatten)]
    pub end: RunEnd,
    pub events: Vec<AgentEvent>,
    pub thread: AgentThreadView,
}

/// `POST /api/agent/threads/{id}/cancel`.
#[derive(Debug, PartialEq, Serialize)]
pub struct AgentCancelResponse {
    /// `false` = the thread has no run in progress.
    pub cancelled: bool,
}

impl RouteHelpers {
    pub(super) async fn list_agent_threads(
        State(state): State<Arc<SharedState>>,
    ) -> Result<Json<Vec<ThreadSummary>>, BackendError> {
        Ok(Json(Self::thread_rows(&state)?))
    }

    /// `POST /api/agent/threads/{id}/seen`: the user saw the thread; it stops showing `done`.
    pub(super) async fn mark_agent_thread_seen(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<super::replies::OkReply>, BackendError> {
        ThreadStore::new(&state.workspace_root).mark_seen(&id);
        state.agent_runs.touch();
        Ok(Json(super::replies::OkReply::DONE))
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
            issue,
            orchestrate,
        } = body;
        let forge = match issue {
            Some(reference) => Some(Self::read_forge_item(&state, reference).await?),
            None => None,
        };
        let goal = match &forge {
            Some(item) if goal.trim().is_empty() => ForgeStart::goal(item),
            _ => goal,
        };
        let (root, header, thread) = Self::new_agent_thread(
            &state,
            NewAgentThread {
                scope: &scope,
                goal,
                worktree,
                model: RequestedModel { provider, model },
                forge,
                orchestrate,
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
            forge,
            orchestrate,
        } = input;
        let default_cli = match model.provider {
            None => Self::default_cli()?,
            Some(_) => None,
        };
        let (provider, model) = if let Some(cli) = Self::cli_choice(model.provider.as_deref()) {
            // A model the CLI offers (from its refreshed list); else the CLI's own.
            let (provider, driver) = cli?;
            let picked = model.model.as_deref().map(str::trim).unwrap_or_default();
            (
                provider,
                if picked.is_empty() {
                    driver
                } else {
                    picked.to_string()
                },
            )
        } else if let Some(cli) = default_cli {
            cli
        } else {
            let choice = Self::choose_model(state, model, None)?;
            (choice.account().label(), choice.model)
        };
        let has_key = |p| state.models.has_key(p);
        let root = Self::canonical_root(state)?;
        let fallback = ModelFallback::new_thread(&root, &provider, &has_key);
        let (provider, model) = fallback
            .as_ref()
            .map_or((provider, model), |f| (f.provider.clone(), f.model.clone()));
        let scope = ScopeHelpers::normalize_rel_folder(scope);
        if !state.workspace_root.join(&scope).is_dir() {
            return Err(BackendError::BadRequest {
                reason: format!("scope `{scope}` is not a folder in the repo"),
            });
        }
        let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
        let worktree = match (&forge, worktree) {
            (_, Some(false)) => None,
            (Some(item), _) => {
                let (dir, thread_id, item) = (root.clone(), id.clone(), item.clone());
                Self::off_loop(move || ForgeStart::worktree(&dir, &thread_id, &item))
                    .await?
                    .map_err(Self::forge_error)?
            }
            (None, _) => Self::new_worktree(&root, &id, None).await?,
        };
        let header = ThreadHeader {
            title: None,
            id: id.clone(),
            goal: goal.clone(),
            provider,
            model,
            effort: None,
            created_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            origin: ThreadOrigin::Root,
            worktree,
            archived: false,
            orchestrate,
            wake_on_child_done: false,
            prompted_by_call: None,
        };
        let mut thread = AgentThread::new(id, scope, goal);
        if let Some(item) = &forge {
            thread.add_context(&ForgeStart::first_message(item));
        }
        fallback.inspect(|f| f.note(&mut thread));
        ThreadStore::new(&root).create(&header, &thread)?;
        if let Some(item) = &forge
            && let Err(err) = ForgeStart::save(&root, &header.id, item)
        {
            tracing::warn!("{err}");
        }
        Ok((root, header, thread))
    }

    pub(super) async fn get_agent_thread(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let (root, header, mut thread) = Self::read_thread(&state, &id)?;
        let running = state.agent_runs.is_running(&id);
        // An interrupted wait keeps its open call: the user resumes it (#657).
        let interrupted = (!running)
            .then(|| AgentRunner::parked_wait_of(&thread).map(Self::interrupted_view))
            .flatten();
        if !running && interrupted.is_none() {
            thread.close_interrupted();
        }
        let mut view = Self::view(&root, &header, &thread);
        view.running = running;
        view.interrupted_wait = interrupted;
        if running && let Some(ask) = state.agent_runs.cli_asks.approval(&id) {
            view.pending = Some(ask);
        }
        Ok(Json(view))
    }

    pub(super) async fn send_agent_message(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentSendBody>,
    ) -> Result<Json<AgentRunResponse>, BackendError> {
        let input = Self::message_input(body)?;
        Self::run_agent(&state, &id, input).await
    }

    /// Decodes the images of a message.
    fn message_input(body: AgentSendBody) -> Result<AgentInput, BackendError> {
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
            .collect::<Result<Vec<_>, _>>()?;
        Ok(AgentInput::Message { text, images })
    }

    /// `POST …/start`: what the body asks for, as a run input.
    pub(super) fn start_input(body: AgentStartBody) -> Result<AgentInput, BackendError> {
        match body {
            AgentStartBody::Message(body) => Self::message_input(body),
            AgentStartBody::Decision(body) => Ok(Self::decision_input(body)),
            AgentStartBody::Command(body) => Self::command_input(body),
            AgentStartBody::Compact(AgentCompactBody { focus }) => Ok(AgentInput::Compact(focus)),
            AgentStartBody::ResumeWait(AgentResumeWaitBody {}) => Ok(AgentInput::ResumeWait),
        }
    }

    /// A decision, or the answer to a paused `ask_user` question.
    pub(super) fn decision_input(body: AgentDecisionBody) -> AgentInput {
        let AgentDecisionBody { decision, answer } = body;
        answer.map_or(AgentInput::Decision(decision), AgentInput::Answer)
    }

    /// Refuses an answer when no question waits on the thread or the pick is not one of
    /// its choices.
    pub(super) fn check_answer(
        state: &SharedState,
        id: &str,
        input: &AgentInput,
    ) -> Result<(), BackendError> {
        let AgentInput::Answer(answer) = input else {
            return Ok(());
        };
        let (_, _, thread) = Self::read_thread(state, id)?;
        let reason = match thread.pending.as_ref().map(crate::agent::Pending::approval) {
            None => Some("nothing on this thread waits for an answer".to_string()),
            Some(approval) => crate::agent::AskHelpers::refusal(approval, answer),
        };
        reason.map_or(Ok(()), |reason| Err(BackendError::BadRequest { reason }))
    }

    fn command_input(body: AgentCommandBody) -> Result<AgentInput, BackendError> {
        if body.argv.first().is_none_or(|p| p.trim().is_empty()) {
            return Err(BackendError::BadRequest {
                reason: "`argv` must name a program".to_string(),
            });
        }
        Ok(AgentInput::Command(body.argv))
    }

    /// `GET /api/agent/threads/{id}/attachments/{sha}`: an image attached in the thread.
    pub(super) async fn agent_attachment(
        State(state): State<Arc<SharedState>>,
        AxumPath((id, sha)): AxumPath<(String, String)>,
    ) -> Result<axum::response::Response, BackendError> {
        use axum::response::IntoResponse;
        let (root, _, thread) = Self::read_thread(&state, &id)?;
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

    /// What sending `text` would put in front of the model; no model call, no changes.
    pub(super) async fn preview_agent_message(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentMessageBody>,
    ) -> Result<Json<PromptPreview>, BackendError> {
        let (root, header, thread) = Self::read_thread(&state, &id)?;
        let thread_root = WorktreeHelpers::thread_root(&root, header.worktree.as_ref())?;
        // Blocking: a stale scope pack is built again (repo walk, index on disk), as in
        // `preview_scope`.
        let preview = Self::off_loop(move || {
            Ok::<_, BackendError>(AgentRunner::preview(&thread_root, &thread, &body.text))
        })
        .await??;
        Ok(Json(preview))
    }

    /// What a new thread on `scope` would get before its first message: the system
    /// prompt with its parts, the rules and the scope pack (#728). No thread is made.
    pub(super) async fn preview_scope(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<ScopePreviewBody>,
    ) -> Result<Json<PromptPreview>, BackendError> {
        let root = Self::canonical_root(&state)?;
        let scope = ScopeHelpers::normalize_rel_folder(&body.scope);
        if !root.join(&scope).is_dir() {
            return Err(BackendError::BadRequest {
                reason: format!("scope `{scope}` is not a folder in the repo"),
            });
        }
        let thread = AgentThread::new(String::new(), scope, String::new());
        let preview = Self::off_loop(move || {
            Ok::<_, BackendError>(AgentRunner::preview(&root, &thread, &body.text))
        })
        .await??;
        Ok(Json(preview))
    }

    /// Sets the parts of the thread's system prompt that are off and the files pinned in
    /// it (#728). The prompt changes only here, so the prompt cache stays valid otherwise.
    pub(super) async fn set_prompt_parts(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<PromptPartsBody>,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let mut open = Self::open_thread(&state, &id).await?;
        let thread_root = WorktreeHelpers::thread_root(&open.root, open.header.worktree.as_ref())?;
        open.thread.prompt_parts = open
            .thread
            .prompt_parts
            .update(&thread_root, body.off.into_iter().collect(), &body.pins)
            .map_err(|reason| BackendError::BadRequest { reason })?;
        open.store.save(&mut open.thread, open.saved)?;
        Ok(Json(Self::view(&open.root, &open.header, &open.thread)))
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
        let mut open = Self::open_thread(&state, &id).await?;
        open.thread.summary = Some(body.summary.trim().to_string()).filter(|s| !s.is_empty());
        open.store.save(&mut open.thread, open.saved)?;
        Ok(Json(Self::view(&open.root, &open.header, &open.thread)))
    }

    /// A fresh thread with the same scope, goal and summary; the old one is kept.
    pub(super) async fn handoff_agent_thread(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let root = Self::canonical_root(&state)?;
        let store = ThreadStore::new(&root);
        let (old_header, old, _) = store.load(&id)?;
        let new_id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
        let (worktree, notices) = Self::follow_worktree(&root, &new_id, &old_header).await?;
        let header = ThreadHeader {
            id: new_id.clone(),
            created_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            origin: ThreadOrigin::Forked {
                parent: old_header.id.clone(),
            },
            worktree,
            archived: false,
            ..old_header
        };
        let mut thread = AgentThread::new(new_id, old.scope.clone(), old.goal.clone());
        thread.carry_context_from(&old);
        thread.summary = old.summary;
        store.create(&header, &thread)?;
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
        let (source_header, source, _) = store.load(&id)?;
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
            origin: ThreadOrigin::Forked {
                parent: source_header.id.clone(),
            },
            worktree,
            provider: choice.account().label(),
            model: choice.model,
            effort: source_header.effort.clone(),
            archived: false,
            orchestrate: false,
            wake_on_child_done: false,
            prompted_by_call: None,
        };
        store.create(&header, &thread)?;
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
        let mut open = Self::open_thread(&state, &id).await?;
        if open.thread.pending.is_some() {
            return Err(BackendError::BadRequest {
                reason: "answer the pending permission request first".to_string(),
            });
        }
        open.thread.add_context(text);
        open.store.save(&mut open.thread, open.saved)?;
        Ok(Json(Self::view(&open.root, &open.header, &open.thread)))
    }

    /// Replaces the pending `[context]` notes (not sent yet); empty text removes them.
    pub(super) async fn replace_agent_context(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentContextBody>,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let mut open = Self::open_thread(&state, &id).await?;
        if open.thread.pending.is_some() {
            return Err(BackendError::BadRequest {
                reason: "answer the pending permission request first".to_string(),
            });
        }
        open.thread.replace_context(&body.text);
        open.store.save(&mut open.thread, open.saved)?;
        Ok(Json(Self::view(&open.root, &open.header, &open.thread)))
    }

    /// The models a thread can use: curated ids of each provider with a key, and the default.
    pub(super) async fn list_agent_models(
        State(state): State<Arc<SharedState>>,
    ) -> Json<AgentModels> {
        let default = Self::default_choice(&state);
        let mut models = AgentModels::new(default, state.models.available())
            .with_api_instances(&state.models.available_instances());
        match Self::configured_default() {
            Ok(configured) => models.default_provider = Some(configured.label()),
            Err(reason) => models.default_error = Some(reason),
        }
        models.instances = ProviderInstances::load()
            .map(|instances| instances.statuses_with_quota(&SystemHost, &state.workspace_root))
            .unwrap_or_default();
        Json(models)
    }

    /// Moves a thread to another provider or model between turns; another provider or CLI
    /// instance gets a size-limited history handoff ([`HandoffHelpers`]).
    pub(super) async fn set_agent_model(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentModelBody>,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let AgentModelBody { provider, model } = body;
        let cli = Self::cli_choice(Some(&provider)).transpose()?;
        let (provider, model) = if let Some((provider, driver)) = cli {
            // A model the CLI offers (from its refreshed list); else the CLI's own.
            let picked = model.trim();
            (
                provider,
                if picked.is_empty() {
                    driver
                } else {
                    picked.to_string()
                },
            )
        } else {
            let choice = Self::choose_model(
                &state,
                RequestedModel {
                    provider: Some(provider),
                    model: Some(model),
                },
                None,
            )?;
            (choice.account().label(), choice.model)
        };
        let mut open = Self::open_thread(&state, &id).await?;
        if open.thread.pending.is_some() {
            return Err(BackendError::BadRequest {
                reason: "answer the pending permission request first".to_string(),
            });
        }
        let header = ThreadHeader {
            provider,
            model,
            ..open.header.clone()
        };
        if HandoffHelpers::switch(&open.root, &open.header, &header, &mut open.thread)?.is_some() {
            open.store.save(&mut open.thread, open.saved)?;
        }
        open.store.set_header(&header)?;
        Ok(Json(Self::view(&open.root, &header, &open.thread)))
    }

    /// Sets the thread's reasoning effort for its next model calls. Only providers with an
    /// effort setting (Anthropic) accept it.
    pub(super) async fn set_agent_effort(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentEffortBody>,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let open = Self::open_thread(&state, &id).await?;
        let provider = Self::parse_account(&open.header.provider)?.provider;
        let effort = ModelSettings::check_effort(provider, &body.effort).map_err(|err| {
            BackendError::BadRequest {
                reason: err.to_string(),
            }
        })?;
        Self::model_lock(None, None, Some(&effort))?;
        let header = ThreadHeader {
            effort: Some(effort),
            ..open.header
        };
        open.store.set_header(&header)?;
        Ok(Json(Self::view(&open.root, &header, &open.thread)))
    }

    /// `/status`: model, effort, scope, worktree, tokens, sandbox and MCP servers.
    pub(super) async fn agent_thread_status(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<ThreadStatus>, BackendError> {
        let (root, header, thread) = Self::read_thread(&state, &id)?;
        let thread_root = WorktreeHelpers::thread_root(&root, header.worktree.as_ref())?;
        let has_key =
            ApiAccount::parse(&header.provider).is_some_and(|a| state.models.account_has_key(&a));
        Ok(Json(StatusHelpers::thread(StatusInput {
            thread_root: &thread_root,
            header: &header,
            thread: &thread,
            default_effort: state.models.default_effort(),
            compact_at_tokens: RunLimits::DEFAULT_COMPACT_AT_TOKENS,
            has_key,
        })))
    }

    pub(super) async fn decide_agent_permission(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentDecisionBody>,
    ) -> Result<Json<AgentRunResponse>, BackendError> {
        if state.agent_runs.cli_asks.answer(&id, body.decision) {
            // The CLI run goes on with the answer; wait for it to end.
            let _done = state.agent_lock(&id).await.lock_owned().await;
            let (root, header, thread) = Self::read_thread(&state, &id)?;
            return Ok(Json(AgentRunResponse {
                end: RunEnd::Done(crate::llm::StopReason::EndTurn),
                events: Vec::new(),
                thread: Self::view(&root, &header, &thread),
            }));
        }
        let input = Self::decision_input(body);
        Self::check_answer(&state, &id, &input)?;
        Self::run_agent(&state, &id, input).await
    }

    /// Stops the run in progress on the thread: the model call or tool in progress stops,
    /// and the run ends `cancelled`.
    pub(super) async fn cancel_agent_run(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Json<AgentCancelResponse> {
        Json(AgentCancelResponse {
            cancelled: state.agent_runs.cancel(&id),
        })
    }

    /// Turns plan mode on or off for the thread's next calls. A read-only child of a lead
    /// (#782) stays in plan mode.
    pub(super) async fn set_agent_plan(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentPlanBody>,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let mut open = Self::open_thread(&state, &id).await?;
        open.thread
            .set_plan(body.on)
            .map_err(|reason| BackendError::BadRequest { reason })?;
        open.store.save(&mut open.thread, open.saved)?;
        Ok(Json(Self::view(&open.root, &open.header, &open.thread)))
    }

    /// Approve of the plan (`propose_plan`): plan mode off and the plan's steps become
    /// the todo list. The caller then sends the message that starts the work.
    pub(super) async fn approve_agent_proposal(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let mut open = Self::open_thread(&state, &id).await?;
        ProposalHelpers::approve(&mut open.thread)
            .map_err(|reason| BackendError::BadRequest { reason })?;
        open.store.save(&mut open.thread, open.saved)?;
        Ok(Json(Self::view(&open.root, &open.header, &open.thread)))
    }

    /// `!cmd`: runs `argv` through the agent's command gate; the output becomes a
    /// `[command]` note for the next message. `end` is `paused` when it needs approval.
    pub(super) async fn run_agent_command(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentCommandBody>,
    ) -> Result<Json<AgentRunResponse>, BackendError> {
        let input = Self::command_input(body)?;
        Self::run_agent(&state, &id, input).await
    }

    /// What the thread changed in its worktree against the commit it started from.
    pub(super) async fn agent_thread_diff(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<WorktreeDiff>, BackendError> {
        let (root, header, _) = Self::read_thread(&state, &id)?;
        let worktree = Self::require_worktree(&header)?;
        let (dir, target) = (root.clone(), worktree.clone());
        let diff = Self::off_loop(move || WorktreeHelpers::diff(&dir, &target)).await??;
        Ok(Json(diff))
    }

    /// Components and declared dependencies (`uses`) the thread's worktree added or removed
    /// against its base commit, uncommitted changes included. The chart's thread overlay
    /// draws them.
    pub(super) async fn agent_thread_compare(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<crate::graph::GraphDiff>, BackendError> {
        let (root, header, _) = Self::read_thread(&state, &id)?;
        let worktree = Self::require_worktree(&header)?;
        let dir = root.join(&worktree.path);
        if !dir.is_dir() {
            return Err(BackendError::BadRequest {
                reason: format!("the worktree of thread `{id}` was removed"),
            });
        }
        let base = worktree.base.clone();
        let diff =
            Self::off_loop(move || crate::graph::CompareHelpers::compare(&dir, &base)).await??;
        Ok(Json(diff))
    }

    /// Acts on the thread's worktree. `remove` deletes the folder and keeps the branch; it
    /// refuses uncommitted changes unless `force`.
    pub(super) async fn agent_thread_worktree(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<AgentWorktreeBody>,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let AgentWorktreeBody {
            action: WorktreeAction::Remove,
            force,
        } = body;
        let lock = state.agent_lock(&id).await;
        let _guard = lock.lock().await;
        let (root, header, thread) = Self::read_thread(&state, &id)?;
        let worktree = Self::require_worktree(&header)?;
        // A delegated child works in its parent's checkout; removing it would delete the
        // parent's worktree too.
        if let ThreadOrigin::Delegated { parent, .. } = &header.origin {
            return Err(BackendError::BadRequest {
                reason: format!(
                    "thread `{id}` was delegated by `{parent}` and shares its worktree; remove it from the parent thread"
                ),
            });
        }
        let (dir, target) = (root.clone(), worktree.clone());
        Self::off_loop(move || WorktreeHelpers::remove(&dir, &target, force)).await??;
        let mut view = Self::view(&root, &header, &thread);
        view.notices.push(format!(
            "Worktree removed. Branch `{0}` is kept: merge it with `git merge {0}`, open a pull request, or delete it with `git branch -D {0}`.",
            worktree.branch
        ));
        Ok(Json(view))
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

    /// Reads the issue or pull request `reference` with `gh`. A bad reference is refused
    /// before `gh` runs.
    async fn read_forge_item(
        state: &SharedState,
        reference: String,
    ) -> Result<ForgeItem, BackendError> {
        ForgeRef::parse(&reference).map_err(Self::forge_error)?;
        let root = Self::canonical_root(state)?;
        Self::off_loop(move || ForgeStart::resolve(&Gh::detect()?, &root, &reference))
            .await?
            .map_err(Self::forge_error)
    }

    /// A worktree for a new thread, or `None` when the repo cannot have one.
    pub(super) async fn new_worktree(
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
        .map_err(BackendError::from)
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

    pub(super) fn require_worktree(header: &ThreadHeader) -> Result<&ThreadWorktree, BackendError> {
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

    /// `cli:<instance>`: the thread's provider and model (the driver) when the instance is
    /// configured and available; `None` for any other provider.
    pub(super) fn cli_choice(
        provider: Option<&str>,
    ) -> Option<Result<(String, String), BackendError>> {
        let instance = CliStates::instance_of(provider?.trim())?;
        let bad = |reason: String| BackendError::BadRequest { reason };
        if let Err(err) = Self::model_lock(provider, None, None) {
            return Some(Err(err));
        }
        let instances = ProviderInstances::load().map_err(|err| bad(err.to_string()));
        Some(
            instances
                .and_then(|i| ModelFallback::cli_thread(&i, instance, &SystemHost).map_err(bad)),
        )
    }

    /// The client for the thread's provider or named API instance. One without a key is a
    /// 400; an instance never falls back to another key. A CLI instance (`cli:<id>`) gets
    /// its read-only one-shot client: structured asks only, every tool refused.
    pub(super) fn thread_client(
        state: &SharedState,
        header: &ThreadHeader,
    ) -> Result<Arc<ModelClient>, BackendError> {
        if let Some(client) = Self::cli_client(&header.provider) {
            return client;
        }
        let account = Self::parse_account(&header.provider)?;
        Self::require_key(state, &account)?;
        state
            .models
            .account_client(&account, header.effort.as_deref())
            .map_err(|err| BackendError::Provider {
                reason: err.to_string(),
            })
    }

    /// `cli:<instance>`: the instance's one-shot client ([`CliOneShot`]), or a 400 when it
    /// is not configured or not available; `None` for any other provider.
    pub(super) fn cli_client(provider: &str) -> Option<Result<Arc<ModelClient>, BackendError>> {
        let instance = CliStates::instance_of(provider.trim())?;
        Some(
            CliOneShot::for_instance(instance, &SystemHost)
                .map(CliOneShot::client)
                .map_err(|reason| BackendError::BadRequest { reason }),
        )
    }

    /// A 400 that says what to set when `account` has no key.
    fn require_key(state: &SharedState, account: &ApiAccount) -> Result<(), BackendError> {
        state
            .models
            .require_account_key(account)
            .map_err(|err| match err {
                LlmError::MissingKey { var } => Self::no_key(account.provider, var),
                other => BackendError::BadRequest {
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
        Self::model_lock(provider.as_deref(), model.as_deref(), None)?;
        let fallback = match inherit {
            Some(header) => Some(ModelChoice::on(
                Self::parse_account(&header.provider)?,
                header.model.clone(),
            )),
            None => Self::default_choice(state),
        };
        let choice = match (provider, model, fallback) {
            (None, None, Some(fallback)) => fallback,
            (None, Some(model), Some(fallback)) => ModelChoice::on(fallback.account(), model),
            (None, _, None) => {
                return Err(BackendError::ModelUnavailable {
                    reason: Self::no_default_reason(state),
                });
            }
            (Some(raw), model, fallback) => {
                let account = Self::parse_account(&raw)?;
                let model = model
                    .or_else(|| fallback.filter(|f| f.account() == account).map(|f| f.model))
                    .or_else(|| {
                        let curated = account.provider.curated_models();
                        curated.first().map(|m| (*m).to_string())
                    })
                    .unwrap_or_default();
                ModelChoice::on(account, model)
            }
        };
        Self::require_key(state, &choice.account())?;
        Ok(choice)
    }

    /// A provider (`openrouter`) or a named API instance (`openrouter:work`).
    pub(super) fn parse_account(raw: &str) -> Result<ApiAccount, BackendError> {
        ApiAccount::parse(raw).ok_or_else(|| BackendError::BadRequest {
            reason: format!(
                "provider `{raw}` is not `anthropic`, `openai`, `openrouter` or an API instance `<provider>:<id>`"
            ),
        })
    }

    /// A 400 with the reason when the managed settings lock one of these values.
    fn model_lock(
        provider: Option<&str>,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<(), BackendError> {
        LayeredSettings::model_conflict(provider, model, effort)
            .map_or(Ok(()), |reason| Err(BackendError::BadRequest { reason }))
    }

    fn no_key(provider: Provider, var: &str) -> BackendError {
        BackendError::BadRequest {
            reason: format!("no key for {}; set {var}", provider.as_str()),
        }
    }

    pub(super) fn canonical_root(state: &SharedState) -> Result<PathBuf, BackendError> {
        state
            .canonical_root
            .clone()
            .map_err(|reason| BackendError::Io {
                path: state.workspace_root.display().to_string(),
                source: std::io::Error::other(reason),
            })
    }

    /// The thread's lines as the UI shows them, live or reopened (see [`DisplayHelpers`]).
    pub(super) fn transcript(thread: &AgentThread) -> Vec<TranscriptEntry> {
        let points = ForkHelpers::fork_points(thread);
        let mut transcript = Vec::new();
        let mut reasoned: Option<usize> = None;
        for item in DisplayHelpers::items(thread) {
            match item {
                DisplayItem::Block {
                    message,
                    at,
                    role,
                    block,
                } => {
                    // The turn's reasoning comes before its first shown block.
                    if role == Role::Assistant && reasoned != Some(message) {
                        reasoned = Some(message);
                        if let Some(text) = thread.messages[message]
                            .raw
                            .as_ref()
                            .and_then(crate::llm::RawTurn::reasoning_text)
                        {
                            transcript.push(TranscriptEntry::Reasoning { text });
                        }
                    }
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
            parent: header.origin.parent().map(str::to_string),
            pending: thread.pending.as_ref().map(|p| p.approval().clone()),
            pending_child: thread
                .pending
                .as_ref()
                .and_then(|p| p.child_thread().map(str::to_string)),
            transcript,
            summary: thread.summary.clone(),
            context_tokens: thread.context_tokens,
            pending_context: thread.pending_context(),
            plan: thread.plan,
            todos: thread.todos.clone(),
            proposal: thread.proposal.clone(),
            permissions: PermissionMode::current().name().to_string(),
            worktree: header.worktree.as_ref().map(|w| WorktreeView {
                path: w.path.clone(),
                branch: w.branch.clone(),
                base: w.base.clone(),
                exists: WorktreeHelpers::exists(root, w),
                setup_failed: WorktreeScriptHelpers::setup_failed(root, &w.path),
            }),
            notices: Vec::new(),
            running: false,
            interrupted_wait: None,
            queued: crate::agent::ThreadQueue::open(&ThreadStore::new(root))
                .items(&header.id)
                .unwrap_or_default(),
            prompt_parts: PromptPartsView {
                off: thread.prompt_parts.off.iter().cloned().collect(),
                pins: thread
                    .prompt_parts
                    .pins
                    .iter()
                    .map(|p| p.path.clone())
                    .collect(),
            },
            context_use: thread.context_use.clone(),
        }
    }

    /// The thread view's line for a lead's interrupted `wait_threads` (#657).
    fn interrupted_view(wait: &crate::agent::ParkedWait) -> InterruptedWaitView {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        InterruptedWaitView {
            threads: wait.ids.len(),
            remaining_secs: wait.deadline_ms.saturating_sub(now) / 1000,
        }
    }
}

pub(super) enum AgentInput {
    /// The text and the decoded images `(name, bytes)` attached to it.
    Message {
        text: String,
        images: Vec<(Option<String>, Vec<u8>)>,
    },
    Decision(Decision),
    /// The user's pick for the paused `ask_user` question.
    Answer(crate::agent::QuestionAnswer),
    /// With the optional focus for the summary.
    Compact(Option<String>),
    /// `!cmd`.
    Command(Vec<String>),
    /// The user's Resume of a lead's interrupted `wait_threads` call (#657).
    ResumeWait,
}

/// `RunEnd` has a hand-written `Serialize`; the TypeScript comes from this enum of the same
/// JSON, and the test checks each variant against `RunEnd`'s own JSON.
#[cfg(test)]
mod run_end_ts {
    use serde::Serialize;

    use crate::agent::{Approval, RunEnd};
    use crate::llm::StopReason;

    /// How a run call returned: `end` is the tag; `stop`, `approval` or `reason` sit beside it.
    #[derive(Serialize, ts_rs::TS)]
    #[ts(rename = "RunEnd")]
    #[serde(tag = "end", rename_all = "snake_case")]
    enum RunEndShape {
        Done {
            stop: StopReason,
        },
        Paused {
            approval: Approval,
        },
        StepLimit,
        /// A `user_prompt_submit` hook blocked the message; nothing was sent.
        Blocked {
            reason: String,
        },
        Cancelled,
    }

    impl From<&RunEnd> for RunEndShape {
        fn from(end: &RunEnd) -> Self {
            match end.clone() {
                RunEnd::Done(stop) => Self::Done { stop },
                RunEnd::Paused(approval) => Self::Paused { approval },
                RunEnd::StepLimit => Self::StepLimit,
                RunEnd::Blocked(reason) => Self::Blocked { reason },
                RunEnd::Cancelled => Self::Cancelled,
            }
        }
    }

    impl ts_rs::TS for RunEnd {
        type WithoutGenerics = Self;
        type OptionInnerType = Self;

        fn docs() -> Option<String> {
            <RunEndShape as ts_rs::TS>::docs()
        }

        fn ident(cfg: &ts_rs::Config) -> String {
            <RunEndShape as ts_rs::TS>::ident(cfg)
        }

        fn decl(cfg: &ts_rs::Config) -> String {
            <RunEndShape as ts_rs::TS>::decl(cfg)
        }

        fn decl_concrete(cfg: &ts_rs::Config) -> String {
            <RunEndShape as ts_rs::TS>::decl_concrete(cfg)
        }

        fn name(cfg: &ts_rs::Config) -> String {
            <RunEndShape as ts_rs::TS>::name(cfg)
        }

        fn inline(cfg: &ts_rs::Config) -> String {
            <RunEndShape as ts_rs::TS>::inline(cfg)
        }

        fn inline_flattened(cfg: &ts_rs::Config) -> String {
            <RunEndShape as ts_rs::TS>::inline_flattened(cfg)
        }

        fn visit_dependencies(v: &mut impl ts_rs::TypeVisitor)
        where
            Self: 'static,
        {
            <RunEndShape as ts_rs::TS>::visit_dependencies(v);
        }
    }

    #[test]
    fn the_typescript_shape_of_a_run_end_is_its_json() {
        let approval = Approval::Write {
            path: "a.rs".to_string(),
            reason: "outside the scope".to_string(),
        };
        let ends = [
            RunEnd::Done(StopReason::EndTurn),
            RunEnd::Done(StopReason::Refusal("no".to_string())),
            RunEnd::Paused(approval),
            RunEnd::StepLimit,
            RunEnd::Blocked("hook said no".to_string()),
            RunEnd::Cancelled,
        ];
        for end in &ends {
            assert_eq!(
                serde_json::to_value(end).unwrap(),
                serde_json::to_value(RunEndShape::from(end)).unwrap(),
                "{end:?}"
            );
        }
    }
}
