//! What `/status` shows for a thread: model and effort, scope, worktree, tokens, sandbox,
//! and MCP servers. Shared by the terminal UI and `GET /api/agent/threads/{id}/status`.

use std::path::Path;

use serde::Serialize;

use super::mcp::{McpServerState, McpStart, McpTools};
use super::run_phase::RunPhaseView;
use super::sandbox::Sandbox;
use super::store::ThreadHeader;
use super::thread::AgentThread;
use super::turn_gate::{TurnGateHelpers, TurnGateView};
use crate::llm::{ApiAccount, CostEstimate, PriceTable, Usage};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ThreadStatus {
    pub thread_id: String,
    pub goal: String,
    pub scope: String,
    pub provider: String,
    pub model: String,
    /// The effort the thread runs with; `None` when the provider has no effort setting.
    pub effort: Option<String>,
    /// `true` when the thread chose its effort (`/effort`); `false` = the default.
    pub effort_set: bool,
    /// The variable to set when the provider has no key; `None` = the key is set.
    pub missing_key: Option<String>,
    pub worktree: Option<StatusWorktree>,
    /// Tokens the last model call used (input incl. cache + output).
    pub context_tokens: u64,
    /// Every model call of the thread, summed.
    pub usage: Usage,
    /// The estimated cost of `usage` (price table and its date in `cost.price_source`).
    pub cost: CostEstimate,
    /// Compaction starts above this many context tokens; `0` = never automatically.
    pub compact_at_tokens: u64,
    /// `seatbelt`, `bubblewrap` or `none`.
    pub sandbox: &'static str,
    pub mcp: Vec<McpServerState>,
    /// Whether the turn-end gate runs in the thread's root, and why not.
    pub turn_gate: TurnGateView,
    /// Problems found while reading the status (e.g. a `.connor.jsonc` that cannot be read).
    pub notes: Vec<String>,
    /// The run phase as last saved, and the transition that led to it.
    pub run: RunPhaseView,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct StatusWorktree {
    /// Repo-relative folder.
    pub path: String,
    pub branch: String,
}

/// Input for [`StatusHelpers::thread`].
pub struct StatusInput<'a> {
    /// The thread's worktree, or the repo root.
    pub thread_root: &'a Path,
    pub header: &'a ThreadHeader,
    pub thread: &'a AgentThread,
    /// The effort of threads that did not choose one.
    pub default_effort: &'a str,
    pub compact_at_tokens: u64,
    /// `true` when the thread's provider has a key.
    pub has_key: bool,
}

pub struct StatusHelpers;

impl StatusHelpers {
    pub fn thread(input: StatusInput<'_>) -> ThreadStatus {
        let StatusInput {
            thread_root,
            header,
            thread,
            default_effort,
            compact_at_tokens,
            has_key,
        } = input;
        let provider = ApiAccount::parse(&header.provider).map(|a| a.provider);
        let (mcp, notes) = McpTools::status(McpStart {
            workspace_root: thread_root,
            thread_id: &header.id,
            scope: &thread.scope,
        });
        ThreadStatus {
            thread_id: header.id.clone(),
            goal: thread.goal.clone(),
            scope: thread.scope.clone(),
            provider: header.provider.clone(),
            model: header.model.clone(),
            effort: provider.filter(|p| p.supports_effort()).map(|_| {
                header
                    .effort
                    .as_deref()
                    .unwrap_or(default_effort)
                    .to_string()
            }),
            effort_set: header.effort.is_some(),
            missing_key: provider
                .filter(|_| !has_key)
                .map(|p| p.key_var().to_string()),
            worktree: header.worktree.as_ref().map(|w| StatusWorktree {
                path: w.path.clone(),
                branch: w.branch.clone(),
            }),
            context_tokens: thread.context_tokens,
            usage: thread.usage,
            cost: PriceTable::current().estimate(&header.provider, &header.model, thread.usage),
            compact_at_tokens,
            sandbox: Sandbox::detect().label(),
            mcp,
            turn_gate: TurnGateHelpers::state(thread_root).view(),
            notes,
            run: thread.run.view(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(provider: &str, effort: Option<&str>) -> ThreadHeader {
        ThreadHeader {
            title: None,
            id: "t1".to_string(),
            goal: "g".to_string(),
            provider: provider.to_string(),
            model: "m".to_string(),
            effort: effort.map(str::to_string),
            created_ms: 0,
            origin: crate::agent::ThreadOrigin::Root,
            worktree: None,
            archived: false,
            orchestrate: false,
            wake_on_child_done: false,
            prompted_by_call: None,
        }
    }

    #[test]
    fn effort_and_key_follow_the_provider() {
        // An empty folder: the status scans the root for components (turn gate).
        let root = crate::scope::TestRepo::new("status");
        let mut thread = AgentThread::new("t1".to_string(), "a".to_string(), "g".to_string());
        thread.usage = Usage {
            input_tokens: 10,
            output_tokens: 5,
            cache_read_tokens: 1,
            cache_write_tokens: 2,
        };
        let status = |header: &ThreadHeader, has_key| {
            StatusHelpers::thread(StatusInput {
                thread_root: &root,
                header,
                thread: &thread,
                default_effort: "high",
                compact_at_tokens: 150_000,
                has_key,
            })
        };
        let s = status(&header("anthropic", None), true);
        assert_eq!(s.effort.as_deref(), Some("high"));
        assert!(!s.effort_set);
        assert_eq!(s.missing_key, None);
        assert_eq!(s.usage.output_tokens, 5);
        assert!(s.mcp.is_empty());

        let s = status(&header("anthropic", Some("low")), false);
        assert_eq!(s.effort.as_deref(), Some("low"));
        assert!(s.effort_set);
        assert_eq!(s.missing_key.as_deref(), Some("ANTHROPIC_API_KEY"));

        let s = status(&header("openai", Some("low")), false);
        assert_eq!(s.effort, None, "openai has no effort setting");
        assert_eq!(s.missing_key.as_deref(), Some("OPENAI_API_KEY"));
    }

    #[test]
    fn the_status_carries_the_run_phase_after_apply() {
        use crate::agent::{RUN_PHASE_ENUM, RunEvent, RunPhase, RunTransition};
        // An empty folder: the status scans the root for components (turn gate).
        let root = crate::scope::TestRepo::new("status-phase");
        let mut thread = AgentThread::new("t1".to_string(), "a".to_string(), "g".to_string());
        thread.run.apply(RunEvent::Send).unwrap();
        let s = StatusHelpers::thread(StatusInput {
            thread_root: &root,
            header: &header("anthropic", None),
            thread: &thread,
            default_effort: "high",
            compact_at_tokens: 150_000,
            has_key: true,
        });
        assert_eq!(s.run.machine, RUN_PHASE_ENUM);
        assert_eq!(s.run.phase, RunPhase::CallingModel);
        assert_eq!(
            s.run.last,
            Some(RunTransition {
                from: RunPhase::Idle,
                event: RunEvent::Send,
                to: RunPhase::CallingModel
            })
        );
        let json = serde_json::to_value(&s).unwrap();
        assert_eq!(json["run"]["phase"], "calling_model");
        assert_eq!(json["run"]["last"]["event"], "send");
    }
}
