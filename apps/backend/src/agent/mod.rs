//! Connor's native agent loop and its scoped tools.

mod cancel;
mod checks;
mod cleanup;
pub mod cli_delegate;
mod decisions;
mod delegate;
pub use delegate::{DelegateInput, DelegateRules};
mod display;
mod forge;
mod grants;
mod hooks;
mod inputs;
mod limits;
mod memory;
mod requests;
mod run_phase;
mod runner;
mod scope_pack;
mod status;
mod thread;
mod thread_host;
mod threads;
mod toolbox;
mod turn_gate;
mod worktrees;

use inputs::{attachments, files, kept, mentions, prompt_parts};
use threads::{
    attention, cli_state, export, fallback, fleet, fork, handoff, history_parts, lifecycle, prune,
    queue, store, usage_report, wake,
};
use toolbox::{
    ask, evidence, jobs, mcp, permissions, proposal, rules, sandbox, todo, tools, web_tool,
};
use worktrees::worktree;

pub use ask::{ASK_TOOL, AskHelpers, QuestionAnswer, QuestionChoice};
pub use attachments::{
    ATTACHMENTS_DIR, AttachmentError, AttachmentHelpers, AttachmentStore, MAX_IMAGE_BYTES,
    MAX_IMAGES_PER_MESSAGE, NewImage,
};
pub use attention::{
    AttentionHelpers, AttentionReport, RunHeartbeat, STALL_AFTER, STALL_AFTER_TOOL, ThreadAttention,
};
pub use cancel::RunCancel;
pub use checks::{CheckRun, ChecksHelpers};
pub use cleanup::{Cleanup, Keep, PrState, TrackedWorktree};
pub use cli_state::{
    CLI_PROVIDER_PREFIX, CliModel, CliRunState, CliStateReport, CliStates, CliThreadRecord, CliUse,
};
pub use decisions::DecideInput;
pub use display::{CommandRun, DisplayHelpers, DisplayItem};
pub use evidence::SandboxedEvidence;
pub use export::ThreadExport;
pub use fallback::{FALLBACK_ENV, FallbackChoice, FallbackInput, ModelFallback};
pub use files::{FILE_SEARCH_LIMIT, FileQuery, FileSearch};
pub use fleet::{FleetPlan, FleetStart, FleetWorker};
pub use forge::{
    CreatePr, ForgeError, ForgeItem, ForgeKind, ForgeLink, ForgeRef, ForgeStart, Gh, PrCheck,
    PrComment, PrDraft, PrHelpers, PrPanel, ThreadForge,
};
pub use fork::{ForkHelpers, ForkInput};
pub use grants::{Grant, GrantError, GrantHelpers, GrantKind, ScopeLink, ScopeView};
pub use handoff::HandoffHelpers;
pub use history_parts::{HistoryPart, HistoryPlace};
#[cfg(test)]
pub(crate) use hooks::USER_HOOKS;
pub use hooks::{HookHelpers, HookResult, HookRun, HookView, PermissionAnswer, PermissionAsk};
pub use kept::{KeptContext, KeptFor};
pub use lifecycle::{DeleteError, DeleteInput, DeletedThread, ThreadLifecycle};
pub use limits::RunLimits;
pub use mcp::{McpServerState, McpStart, McpState, McpTools};
pub use memory::{MEMORY_FILE, MemoryHelpers};
pub use mentions::{MentionHelpers, MentionInput, MentionReport, MentionSkip, MentionText};
pub use permissions::{PERMISSIONS_ENV, PermissionMode};
pub use prompt_parts::{
    Lasting, LastingFrom, MAX_PIN_BYTES, MAX_PINS, MESSAGE_PREFIX, MESSAGE_SUFFIX, PinnedFile,
    PromptParts,
};
pub use proposal::{PlanLink, PlanPos, PlanProposal, PlanStep, PlanStepKind, ProposalHelpers};
pub use queue::{MAX_QUEUED, MAX_WAKES, NewQueued, QueuedFrom, QueuedMessage, ThreadQueue};
pub use requests::{
    AcceptRequest, AcceptedRequest, ChangeRequest, NewRequest, RequestError, RequestState,
    RequestStatus, RequestStore,
};
pub use rules::{
    CommandRule, CommandRules, ModeSource, PermissionFile, PermissionStore, PermissionsView,
    RuleAction, RuleHit,
};
pub use run_phase::{
    IllegalTransition, RUN_PHASE_ENUM, RUN_TRANSITIONS, ReplayError, RunEvent, RunMachine,
    RunOutcome, RunPhase, RunPhaseView, RunTransition,
};
pub use runner::{
    AgentError, AgentRunner, LeadBudget, LeadCall, NOTHING_TO_WAIT, PromptPreview, ToolView,
    WrapSource,
};
pub use sandbox::Sandbox;
pub use scope_pack::{PackBudget, ScopePack};
pub use status::{StatusHelpers, StatusInput, StatusWorktree, ThreadStatus};
pub use store::{
    StoreError, ThreadHeader, ThreadLock, ThreadOrigin, ThreadRunStatus, ThreadSaver, ThreadStore,
    ThreadSummary,
};
pub use thread::{
    AgentEvent, AgentThread, Ahead, BackgroundKind, BackgroundTask, ChildProgress, ChildRef,
    ContextItem, Decision, DelegationStatus, ParkedWait, Pending, RunEnd, ThreadNotice, ToolCall,
    ToolStep,
};
pub use thread_host::{
    ChildModel, HostFuture, QueueOutcome, SpawnedThread, ThreadHost, ThreadSpawn,
};
pub use threads::context_use::ContextUse;
pub use threads::migrate::{ImportedThreadModel, LegacyThreadImport};
pub use todo::{TodoHelpers, TodoItem, TodoStatus};
pub use tools::{Approval, Gate, ToolContext, ToolHelpers, ToolOutcome};
pub use turn_gate::{
    GateInput, GateState, GateVerdict, TurnGateHelpers, TurnGateState, TurnGateView,
};
pub use usage_report::{InstanceUsage, UsageReport};
pub use wake::{ChildEnd, LeadWake};
pub use worktree::{
    NewWorktree, ThreadWorktree, WORKTREES_DIR, WorktreeDiff, WorktreeError, WorktreeHelpers,
};
pub use worktrees::actions::{RunActionState, RunActionView, RunActions, STOP_GRACE};
pub use worktrees::apply::{
    ApplyAsk, ApplyCommit, ApplyConfirm, ApplyMethod, ApplyOutcome, ApplyPreview,
};
pub use worktrees::checkouts::{Checkout, CheckoutStatus};
pub use worktrees::scripts::WorktreeScriptHelpers;
