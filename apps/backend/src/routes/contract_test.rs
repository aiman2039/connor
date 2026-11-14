//! Checked-in contracts of the HTTP API, compared on each `cargo test`:
//! - `apps/frontend/src/api/generated-<module>.ts`: the TypeScript types of the replies,
//!   from the Rust types (`ts-rs`), one file per backend module; `generated.ts` exports
//!   them all.
//! - `apps/backend/http-routes.txt`: each route and method under `/api`.
//!
//! After a change, `CONNOR_UPDATE_CONTRACTS=1 cargo test -p connor-backend contract`
//! rewrites both files; review the diff and commit it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use ts_rs::{Config, TS};

const UPDATE_VAR: &str = "CONNOR_UPDATE_CONTRACTS";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Compares `path` with `expected`, or writes it when `CONNOR_UPDATE_CONTRACTS` is set.
fn check_or_write(relative: &str, expected: &str) {
    let path = repo_root().join(relative);
    if std::env::var_os(UPDATE_VAR).is_some() {
        std::fs::write(&path, expected).unwrap();
        return;
    }
    let actual = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        actual == expected,
        "{relative} is stale. Run `{UPDATE_VAR}=1 cargo test -p connor-backend contract` and commit it."
    );
}

/// Where the generated TypeScript goes, relative to the repo root.
const TS_DIR: &str = "apps/frontend/src/api";
/// Each module file is `generated-<module>.ts`.
const TS_PREFIX: &str = "generated-";
const TS_INDEX: &str = "apps/frontend/src/api/generated.ts";
const TS_HEADER: &str = "// Generated from the Rust API types by `CONNOR_UPDATE_CONTRACTS=1 cargo test -p connor-backend contract`.\n// Do not edit: `cargo test` fails when this file is stale.\n";

/// One generated type: the backend module that owns it, its name, and its declaration.
struct Declaration {
    module: String,
    name: String,
    text: String,
}

/// `export` + the declaration (with its doc comment) of each type, in this order.
macro_rules! declarations {
    ($cfg:expr; $($ty:ty),+ $(,)?) => {
        vec![$(
            {
                let docs = <$ty as TS>::docs().unwrap_or_default();
                // `connor_backend::<module>::…::Type`.
                let module = std::any::type_name::<$ty>()
                    .split("::")
                    .nth(1)
                    .unwrap_or("api")
                    .to_string();
                Declaration {
                    module,
                    name: <$ty as TS>::ident($cfg),
                    text: format!("{docs}export {}", <$ty as TS>::decl($cfg)),
                }
            }
        ),+]
    };
}

/// The words of a declaration outside its comments and string literals.
fn words(text: &str) -> BTreeSet<String> {
    let mut code = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("/*") {
        code.push_str(&rest[..start]);
        rest = rest[start..]
            .find("*/")
            .map_or("", |end| &rest[start + end + 2..]);
    }
    code.push_str(rest);
    code.split('"')
        .step_by(2)
        .flat_map(|part| part.split(|c: char| !c.is_alphanumeric() && c != '_'))
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect()
}

/// One file per backend module (with `import type` lines for the types of the other
/// modules), and the index that exports them all: path relative to the repo root -> text.
fn typescript() -> BTreeMap<String, String> {
    let decls = declaration_list();
    let owner: BTreeMap<&str, &str> = decls
        .iter()
        .map(|d| (d.name.as_str(), d.module.as_str()))
        .collect();
    let mut modules: BTreeMap<&str, Vec<&Declaration>> = BTreeMap::new();
    for decl in &decls {
        modules.entry(decl.module.as_str()).or_default().push(decl);
    }
    let mut files = BTreeMap::new();
    let mut index = String::from(TS_HEADER);
    index.push('\n');
    for (module, list) in &modules {
        let own: BTreeSet<&str> = list.iter().map(|d| d.name.as_str()).collect();
        let mut imports: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
        for decl in list {
            for word in words(&decl.text) {
                if let Some(from) = owner.get(word.as_str()).filter(|m| *m != module)
                    && !own.contains(word.as_str())
                {
                    imports.entry(from).or_default().insert(word);
                }
            }
        }
        let mut out = String::from(TS_HEADER);
        if !imports.is_empty() {
            out.push('\n');
        }
        for (from, names) in &imports {
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            out.push_str(&format!(
                "import type {{ {} }} from './{TS_PREFIX}{from}';\n",
                names.join(", ")
            ));
        }
        for decl in list {
            out.push('\n');
            out.push_str(&decl.text);
            out.push('\n');
        }
        files.insert(format!("{TS_DIR}/{TS_PREFIX}{module}.ts"), out);
        index.push_str(&format!("export type * from './{TS_PREFIX}{module}';\n"));
    }
    files.insert(TS_INDEX.to_string(), index);
    files
}

fn declaration_list() -> Vec<Declaration> {
    // Counters and times fit in a JS number; `bigint` would not parse from JSON.
    let cfg = Config::new().with_large_int("number");
    declarations!(&cfg;
        crate::scope::ComponentStatus,
        crate::scope::Freshness,
        crate::scope::FlowNode,
        crate::scope::FlowEdge,
        crate::scope::EdgeMark,
        crate::graph::TraceResult,
        crate::graph::HeatReport,
        crate::graph::GraphDiff,
        crate::scip::LiveIndexStatus,
        crate::scip::IndexStatus,
        super::GraphApiResponse,
        crate::check::Snapshot,
        crate::check::ClaimKind,
        crate::check::WitnessHop,
        crate::check::EvidenceSummary,
        crate::check::EvidenceTier,
        crate::check::HistoryEntry,
        crate::check::TrendCommit,
        crate::check::FindingsTrend,
        crate::check::Code,
        crate::check::Diagnostic,
        crate::check::Verdict,
        crate::check::Claim,
        crate::check::Exception,
        crate::check::CycleEdge,
        crate::check::Cycle,
        crate::check::CoverageGap,
        crate::check::RuleCoverage,
        crate::check::Coverage,
        super::check_reply::ComponentIntent,
        super::check_reply::CheckReply,
        crate::spec::Spec,
        crate::spec::Holds,
        crate::spec::Evidence,
        crate::spec::EvidenceTest,
        crate::spec::Unverified,
        crate::spec::EntryPoint,
        crate::spec::Guard,
        crate::spec::Requirement,
        crate::spec::Required,
        crate::spec::RequiredTier,
        crate::spec::HoldsTier,
        crate::spec::Stability,
        crate::spec::Named,
        crate::spec::TagRule,
        crate::spec::FolderRef,
        crate::spec::Exposed,
        crate::spec::Generated,
        crate::spec::Forbid,
        crate::spec::ForbidRule,
        crate::spec::SpecAllow,
        crate::spec::Flow,
        crate::spec::FlowStep,
        crate::spec::StepKind,
        crate::spec::FlowEmit,
        crate::spec::Machine,
        crate::spec::Transition,
        crate::spec::MachineVar,
        crate::spec::VarTest,
        crate::spec::CompareOp,
        crate::spec::VarUpdate,
        crate::spec::UpdateOp,
        crate::spec::Invariant,
        crate::spec::Composition,
        crate::spec::MachineRef,
        crate::spec::StateProperty,
        crate::spec::PropertyKind,
        crate::spec::StateAtom,
        crate::spec::Endpoint,
        crate::spec::PackageManager,
        crate::spec::PackageRef,
        crate::spec::EffectSet,
        crate::spec::EffectsDecl,
        crate::spec::EffectRef,
        crate::spec::PackageRules,
        super::chart_api::CodeExplanation,
        crate::runtime::RuntimeEdge,
        crate::runtime::RuntimeReport,
        crate::queue::ItemState,
        crate::queue::ReviewItem,
        super::BlockedTarget,
        crate::spec::StatementProposal,
        crate::spec::PurposeChange,
        super::UsageLogEntry,
        crate::agent::Approval,
        crate::agent::QuestionChoice,
        crate::agent::QuestionAnswer,
        crate::agent::TodoStatus,
        crate::agent::TodoItem,
        crate::agent::PlanStepKind,
        crate::agent::PlanLink,
        crate::agent::PlanPos,
        crate::agent::PlanPreview,
        crate::agent::PlanStep,
        crate::agent::PlanProposal,
        crate::llm::Provider,
        crate::llm::Usage,
        crate::llm::RateLimit,
        crate::llm::ModelChoice,
        super::AgentModelOption,
        super::AgentModels,
        crate::llm::InstanceStatus,
        crate::llm::QuotaWindow,
        crate::llm::CliQuota,
        crate::llm::InstanceDriver,
        super::agent::WorktreeView,
        super::agent::InterruptedWaitView,
        crate::agent::ThreadStatus,
        crate::llm::CostEstimate,
        crate::llm::ModelPrice,
        crate::llm::PriceRow,
        crate::agent::InstanceUsage,
        crate::agent::UsageReport,
        crate::agent::ThreadRunStatus,
        crate::agent::ThreadAttention,
        crate::agent::AttentionReport,
        crate::config::NotifySettings,
        crate::config::SettingLock,
        crate::agent::StatusWorktree,
        crate::agent::RunPhaseView,
        crate::agent::RunTransition,
        crate::agent::RunPhase,
        crate::agent::RunEvent,
        crate::agent::TurnGateView,
        crate::agent::McpServerState,
        crate::agent::McpState,
        crate::agent::RequestState,
        crate::agent::ChangeRequest,
        crate::agent::WorktreeDiff,
        crate::agent::ApplyMethod,
        crate::agent::ApplyCommit,
        crate::agent::ApplyPreview,
        crate::agent::ApplyOutcome,
        super::worktree_apply::ApplyReply,
        super::terminal::WorktreeTerminal,
        crate::agent::ForgeLink,
        crate::agent::ThreadForge,
        crate::agent::OutcomeKind,
        crate::agent::ScheduledRun,
        crate::agent::ScheduleOutcome,
        crate::agent::Schedule,
        crate::agent::ScheduleInput,
        crate::agent::PrDraft,
        crate::agent::PrCheck,
        crate::agent::PrComment,
        crate::agent::PrPanel,
        crate::agent::RunActionState,
        crate::agent::RunActionView,
        crate::commands::CustomCommand,
        crate::explore::FilePreview,
        crate::explore::ExplorerLevel,
        crate::explore::TreeGitStatus,
        crate::explore::TreeStatusEntry,
        crate::explore::TreeStatus,
        super::search::SymbolHit,
        super::search::SearchResponse,
        super::thread_search::ThreadSearchMatch,
        super::thread_search::ThreadSearchHit,
        super::thread_search::ThreadSearchReply,
        crate::scope::InferredEdgeMeta,
        crate::config::ModelOverride,
        crate::config::HarnessConfig,
        super::replies::OkReply,
        super::replies::LastCall,
        super::replies::ModelHealth,
        super::replies::HealthReply,
        super::replies::ConfigDefaults,
        super::replies::UsageReply,
        super::replies::IndexReply,
        super::replies::LayoutPoint,
        super::replies::LayoutReply,
        super::replies::LayoutSaved,
        super::replies::RejectedEdge,
        super::replies::InferReply,
        super::replies::FileSaved,
        super::replies::FallbackWarning,
        super::replies::ExpandReply,
        super::replies::RevisedNode,
        super::replies::ReviseReply,
        super::replies::FactsApproved,
        super::replies::RefreshFailure,
        super::replies::RefreshReply,
        super::replies::StatementsWritten,
        super::spec_api::PreviewFinding,
        super::spec_api::SpecPreview,
        super::spec_api::SpecProposal,
        super::spec_api::SpecApplied,
        crate::queue::QueueCount,
        super::queue_api::ThreadQueueView,
        super::queue_api::QueueSubmitView,
        crate::commands::ArgKind,
        crate::commands::ArgSpec,
        crate::commands::CommandGroup,
        crate::commands::Surfaces,
        crate::commands::CommandSpec,
        crate::commands::GroupView,
        crate::commands::CustomCommandSet,
        crate::commands::CommandCatalog,
        crate::scope::PromptWrap,
        crate::agent::ContextItem,
        crate::agent::WrapSource,
        crate::agent::PromptPreview,
        crate::agent::ToolView,
        crate::llm::StopReason,
        crate::scope::HookEvent,
        crate::agent::CheckRun,
        crate::agent::DelegationStatus,
        crate::agent::ChildProgress,
        crate::agent::AgentEvent,
        super::agent::TranscriptEntry,
        super::agent::AgentThreadView,
        crate::agent::MentionSkip,
        super::input::MentionsResponse,
        super::agent_runs::AgentRunStarted,
        super::agent_runs::AgentRunFailed,
        crate::agent::QueuedFrom,
        crate::agent::QueuedMessage,
        super::agent_runs::queue::AgentQueueReply,
        super::agent_runs::queue::QueueSender,
        super::agent_runs::queue::AgentQueueBody,
        super::agent_runs::wake::AgentWakeBody,
        crate::agent::Decision,
        super::agent::AgentImageBody,
        super::agent::AgentSendBody,
        super::agent::AgentDecisionBody,
        super::agent::AgentCommandBody,
        super::agent::AgentCompactBody,
        super::agent::AgentResumeWaitBody,
        super::agent::AgentStartBody,
        super::agent::AgentForkBody,
        super::agent::CreateAgentThreadBody,
        super::schedule_api::PauseScheduleBody,
        super::agent_settings::AgentSettingsBody,
        crate::llm::CatalogModel,
        super::model_catalog::CatalogProvider,
        super::model_catalog::ModelCatalogReply,
        super::agent_settings::AgentSettings,
        super::agent_settings::InheritedSettings,
        super::agent_settings::AgentSettingsReply,
        crate::scope::HookEntry,
        crate::scope::ComponentCheck,
        crate::scope::McpServerConfig,
        super::agent::AgentModelBody,
        super::agent::AgentEffortBody,
        super::agent::AgentContextBody,
        super::agent::WorktreeAction,
        super::agent::AgentWorktreeBody,
        super::agent::AgentMessageBody,
        super::agent::AgentSummaryBody,
        super::agent::AgentPlanBody,
        super::agent::ScopePreviewBody,
        super::agent::PromptPartsBody,
        super::agent::PromptPartsView,
        crate::agent::ContextUse,
        super::inspect::AgentGoalBody,
        super::inspect::AgentTitleBody,
        super::review::AgentReviewBody,
        super::run_actions::RunActionCommand,
        super::run_actions::RunActionBody,
        crate::agent::GrantKind,
        super::grants::RevokeGrantBody,
        crate::agent::RuleAction,
        crate::agent::CommandRule,
        crate::agent::ModeSource,
        crate::agent::PermissionsView,
        super::grants::PermissionsBody,
        super::worktree_apply::ApplyBody,
        super::commands::ExpandBody,
        super::account::ProviderKeyBody,
        super::account::ArchiveBody,
        super::account::DeleteBody,
        super::setup::InitBody,
        super::queue_api::OpenQueueBody,
        super::queue_api::QueueItemsBody,
        super::queue_api::QueueStageBody,
        super::queue_api::QueueItemBody,
        super::queue_api::QueueSplitBody,
        super::queue_api::QueueSubmitBody,
        super::queue_api::QueueWidenBody,
        super::chart_api::GenerateBody,
        super::chart_api::ExpandNodePayload,
        super::chart_api::ExpandBody,
        super::chart_api::FileSaveBody,
        super::chart_api::ProposeEdgesBody,
        super::chart_api::DecideInferredBody,
        super::chart_api::ReviseBody,
        super::chart_api::RefreshBody,
        super::chart_api::ApproveFactsBody,
        super::chart_api::AcceptStatementsBody,
        super::spec_api::SpecEditBody,
        crate::spec::SpecEdit,
        crate::agent::ThreadWorktree,
        crate::agent::ThreadHeader,
        crate::agent::ThreadSummary,
        super::agent::AgentRunResponse,
        super::agent_runs::AgentRunEnded<'static>,
    )
}

/// `METHOD /api/path` per route, sorted by path then method.
fn routes() -> String {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/routes");
    let lines: BTreeSet<(String, String)> = crate::graph::GraphHelpers::extract_routes(&dir)
        .into_iter()
        .map(|route| {
            // The scan applies `build_router`'s `.nest("/api", api)`, also to the routers
            // that `api` merges from other files.
            assert!(
                route.path.starts_with("/api/"),
                "{} {} ({}:{}) is not under /api",
                route.method,
                route.path,
                route.file,
                route.line
            );
            (route.path, route.method)
        })
        .collect();
    let mut out = String::from(
        "# The HTTP routes under /api, from `.route(...)` calls in apps/backend/src/routes.\n# Generated by `CONNOR_UPDATE_CONTRACTS=1 cargo test -p connor-backend contract`.\n",
    );
    for (path, method) in lines {
        out.push_str(&format!("{method} {path}\n"));
    }
    out
}

#[test]
fn contract_typescript_types_are_fresh() {
    let files = typescript();
    // A module that has no generated types any more leaves no stale file behind.
    for entry in std::fs::read_dir(repo_root().join(TS_DIR))
        .unwrap()
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        let relative = format!("{TS_DIR}/{name}");
        if !name.starts_with(TS_PREFIX) || files.contains_key(&relative) {
            continue;
        }
        assert!(
            std::env::var_os(UPDATE_VAR).is_some(),
            "{relative} is not generated any more. Run `{UPDATE_VAR}=1 cargo test -p connor-backend contract` and commit the change."
        );
        std::fs::remove_file(entry.path()).unwrap();
    }
    for (relative, text) in &files {
        check_or_write(relative, text);
    }
}

#[test]
fn contract_http_routes_are_fresh() {
    check_or_write("apps/backend/http-routes.txt", &routes());
}
