//! Checked-in contracts of the HTTP API, compared on each `cargo test`:
//! - `apps/frontend/src/api/generated.ts`: the TypeScript types of the replies, from the
//!   Rust types (`ts-rs`).
//! - `apps/backend/http-routes.txt`: each route and method under `/api`.
//!
//! After a change, `CONNOR_UPDATE_CONTRACTS=1 cargo test -p connor-backend contract`
//! rewrites both files; review the diff and commit it.

use std::collections::BTreeSet;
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

/// `export` + the declaration (with its doc comment) of each type, in this order.
macro_rules! declarations {
    ($cfg:expr; $($ty:ty),+ $(,)?) => {
        vec![$(
            {
                let docs = <$ty as TS>::docs().unwrap_or_default();
                format!("{docs}export {}", <$ty as TS>::decl($cfg))
            }
        ),+]
    };
}

fn typescript() -> String {
    // Counters and times fit in a JS number; `bigint` would not parse from JSON.
    let cfg = Config::new().with_large_int("number");
    let decls = declarations!(&cfg;
        crate::scope::ComponentStatus,
        crate::scope::Freshness,
        crate::scope::FlowNode,
        crate::scope::FlowEdge,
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
        crate::spec::Requirement,
        crate::spec::Required,
        crate::spec::Stability,
        crate::spec::Named,
        crate::spec::TagRule,
        crate::spec::FolderRef,
        crate::spec::Exposed,
        crate::spec::SpecAllow,
        crate::spec::Flow,
        crate::spec::FlowStep,
        crate::spec::StepKind,
        crate::spec::FlowEmit,
        crate::spec::Machine,
        crate::spec::Transition,
        crate::spec::Invariant,
        crate::spec::Endpoint,
        crate::spec::PackageManager,
        crate::spec::PackageRef,
        crate::spec::EffectSet,
        crate::spec::EffectsDecl,
        crate::spec::EffectRef,
        crate::spec::PackageRules,
        super::graph::CodeExplanation,
        crate::runtime::RuntimeEdge,
        crate::runtime::RuntimeReport,
        crate::queue::ItemState,
        crate::queue::ReviewItem,
        super::BlockedTarget,
        crate::spec::StatementProposal,
        crate::spec::PurposeChange,
        super::UsageLogEntry,
        crate::agent::Approval,
        crate::agent::TodoStatus,
        crate::agent::TodoItem,
        crate::llm::Provider,
        crate::llm::Usage,
        crate::llm::ModelChoice,
        super::AgentModelOption,
        super::AgentModels,
        crate::llm::InstanceStatus,
        crate::llm::InstanceDriver,
        super::agent::WorktreeView,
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
        crate::agent::ForgeLink,
        crate::agent::ThreadForge,
        crate::agent::PrDraft,
        crate::agent::PrCheck,
        crate::agent::PrComment,
        crate::agent::PrPanel,
        crate::agent::RunActionState,
        crate::agent::RunActionView,
        crate::commands::CustomCommand,
        crate::explore::FilePreview,
        super::spec_api::PreviewFinding,
        super::spec_api::SpecPreview,
        super::spec_api::SpecProposal,
        super::spec_api::SpecApplied,
    );
    let mut out = String::from(
        "// Generated from the Rust API types by `CONNOR_UPDATE_CONTRACTS=1 cargo test -p connor-backend contract`.\n// Do not edit: `cargo test` fails when this file is stale.\n",
    );
    for decl in decls {
        out.push('\n');
        out.push_str(&decl);
        out.push('\n');
    }
    out
}

/// `METHOD /api/path` per route, sorted by path then method.
fn routes() -> String {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/routes");
    let lines: BTreeSet<(String, String)> = crate::graph::GraphHelpers::extract_routes(&dir)
        .into_iter()
        .map(|route| {
            // `build_router` nests every API router under `/api`; routers merged from
            // other files carry no prefix in the source.
            let path = if route.path.starts_with("/api/") {
                route.path
            } else {
                format!("/api{}", route.path)
            };
            (path, route.method)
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
    check_or_write("apps/frontend/src/api/generated.ts", &typescript());
}

#[test]
fn contract_http_routes_are_fresh() {
    check_or_write("apps/backend/http-routes.txt", &routes());
}
