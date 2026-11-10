//! Small replies of the chart, setup and health routes. Each one was a `json!` object;
//! the tests below compare each type with that object.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::agent::{TurnGateView, UsageReport};
use crate::config::{HarnessConfig, ToggleDef};
use crate::scip::LiveIndexStatus;
use crate::scope::{FlowNode, InferredEdgeMeta};
use crate::spec::StatementProposal;

use super::UsageLogEntry;

/// `{"ok": true}`: the request did what it asked.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(crate) struct OkReply {
    pub(crate) ok: bool,
}

impl OkReply {
    pub(crate) const DONE: Self = Self { ok: true };
}

/// How the last model call ended.
#[derive(Clone, Copy, Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub(crate) enum LastCall {
    Ok,
    Failed,
}

/// How the server's default model stands (`GET /api/health`).
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub(crate) struct ModelHealth {
    pub(crate) ok: bool,
    /// `provider model`, or why there is no model.
    pub(crate) detail: String,
    /// How the last model call ended (`ok` or `failed`); absent before the first call.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub(crate) last_call: Option<LastCall>,
    /// The reason of the last failed call.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub(crate) last_error: Option<String>,
}

/// `GET /api/health`.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub(crate) struct HealthReply {
    pub(crate) ok: bool,
    pub(crate) workspace_root: String,
    /// The checked-out branch of the workspace root; absent when HEAD is detached or the
    /// root is not in git.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub(crate) branch: Option<String>,
    pub(crate) model: ModelHealth,
    pub(crate) turn_gate: TurnGateView,
}

/// `GET /api/config/defaults`: the toggles of the harness config and its default.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub(crate) struct ConfigDefaults {
    pub(crate) rules: Vec<ToggleDef>,
    pub(crate) skills: Vec<ToggleDef>,
    pub(crate) hooks: Vec<ToggleDef>,
    pub(crate) default_config: HarnessConfig,
}

/// `GET /api/usage`.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(crate) struct UsageReply {
    pub(crate) totals: BTreeMap<String, u64>,
    pub(crate) logs: Vec<UsageLogEntry>,
    /// Usage per thread and provider instance, with the estimated cost.
    pub(crate) threads: UsageReport,
}

/// `GET /api/index`.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(crate) struct IndexReply {
    /// The index watcher runs.
    pub(crate) watching: bool,
    pub(crate) indexes: Vec<LiveIndexStatus>,
}

/// A node position on the chart.
#[derive(Clone, Copy, Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(crate) struct LayoutPoint {
    pub(crate) x: f64,
    pub(crate) y: f64,
}

/// `GET /api/graph/layout`: the saved positions of one graph mode.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(crate) struct LayoutReply {
    pub(crate) mode: String,
    pub(crate) positions: BTreeMap<String, LayoutPoint>,
}

/// `POST /api/graph/layout`.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(crate) struct LayoutSaved {
    pub(crate) ok: bool,
    pub(crate) mode: String,
}

/// A model edge that failed validation, with the reasons.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(crate) struct RejectedEdge {
    pub(crate) edge: InferredEdgeMeta,
    pub(crate) errors: Vec<String>,
}

/// `POST /api/graph/infer`: the model's edges of one component.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(crate) struct InferReply {
    /// New edges stored for review.
    pub(crate) added: usize,
    pub(crate) proposals: Vec<InferredEdgeMeta>,
    pub(crate) rejected: Vec<RejectedEdge>,
}

/// `PUT /api/file`: the hash of the saved text.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(crate) struct FileSaved {
    pub(crate) sha: String,
}

/// `POST /api/compile`: the system prompt and the `AGENTS.md` files in it.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub(crate) struct CompiledPrompt {
    pub(crate) prompt: String,
    pub(crate) injected_agents_files: Vec<String>,
}

/// `POST /api/expand`: proposed child components of a node.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(crate) struct ExpandReply {
    pub(crate) nodes: Vec<FlowNode>,
    /// `model` or `deterministic`.
    pub(crate) source: String,
    /// Absent when the model's proposal was used.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub(crate) warning: Option<FallbackWarning>,
}

/// Why the fixed proposal was used instead of the model's; `null` when no model was asked.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(crate) struct FallbackWarning(pub(crate) Option<String>);

/// The node fields a revise rewrote.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub(crate) struct RevisedNode {
    pub(crate) title: String,
    /// The summary shown: the current one until the user accepts the new one.
    pub(crate) one_liner: String,
    pub(crate) paragraph: String,
    pub(crate) spec: Vec<String>,
}

/// `POST /api/revise`.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(crate) struct ReviseReply {
    pub(crate) node: RevisedNode,
    /// The model's statements and summary, written only when the user accepts them.
    pub(crate) statements: Option<StatementProposal>,
    pub(crate) source: String,
    pub(crate) warning: Option<String>,
}

/// `POST /api/graph/approve-facts`.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub(crate) struct FactsApproved {
    pub(crate) ok: bool,
    pub(crate) component: String,
    pub(crate) facts_hash: String,
    /// What changed since the last approval; `null` for the first one.
    pub(crate) changes: Option<String>,
}

/// One component a refresh could not rewrite.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(crate) struct RefreshFailure {
    pub(crate) component: String,
    pub(crate) error: String,
}

/// `POST /api/graph/refresh`.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "RefreshResult"))]
pub(crate) struct RefreshReply {
    pub(crate) refreshed: Vec<String>,
    pub(crate) failed: Vec<RefreshFailure>,
    /// Statements the model proposed, written only when the user accepts them.
    pub(crate) statements: Vec<StatementProposal>,
}

/// `POST /api/graph/statements`.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(crate) struct StatementsWritten {
    /// A spec line or the purpose changed.
    pub(crate) written: bool,
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn value(reply: impl Serialize) -> Value {
        serde_json::to_value(reply).unwrap()
    }

    #[test]
    fn health_matches_the_json_reply() {
        let gate = TurnGateView {
            on: false,
            reason: Some("off".to_string()),
        };
        let reply = |last_call: Option<LastCall>, last_error| HealthReply {
            ok: true,
            workspace_root: "/r".to_string(),
            branch: last_call.map(|_| "main".to_string()),
            model: ModelHealth {
                ok: false,
                detail: "no key".to_string(),
                last_call,
                last_error,
            },
            turn_gate: gate.clone(),
        };
        assert_eq!(
            value(reply(None, None)),
            json!({ "ok": true, "workspaceRoot": "/r",
                "model": { "ok": false, "detail": "no key" }, "turnGate": gate })
        );
        assert_eq!(
            value(reply(Some(LastCall::Failed), Some("down".to_string())))["branch"],
            json!("main")
        );
        assert_eq!(
            value(reply(Some(LastCall::Failed), Some("down".to_string())))["model"],
            json!({ "ok": false, "detail": "no key", "lastCall": "failed", "lastError": "down" })
        );
        assert_eq!(value(LastCall::Ok), json!("ok"));
    }

    #[test]
    fn chart_replies_match_the_json_replies() {
        let edge = InferredEdgeMeta {
            to: "b".to_string(),
            label: "jobs".to_string(),
            data_type: None,
            evidence: "a/q.rs:1".to_string(),
            approved: false,
        };
        assert_eq!(
            value(InferReply {
                added: 1,
                proposals: vec![edge.clone()],
                rejected: vec![RejectedEdge {
                    edge: edge.clone(),
                    errors: vec!["bad".to_string()],
                }],
            }),
            json!({ "added": 1, "proposals": [edge],
                "rejected": [{ "edge": edge, "errors": ["bad"] }] })
        );
        assert_eq!(
            value(LayoutReply {
                mode: "files".to_string(),
                positions: BTreeMap::from([("a".to_string(), LayoutPoint { x: 1.5, y: 2.0 })]),
            }),
            json!({ "mode": "files", "positions": { "a": { "x": 1.5, "y": 2.0 } } })
        );
        assert_eq!(
            value(LayoutSaved {
                ok: true,
                mode: "files".to_string()
            }),
            json!({ "ok": true, "mode": "files" })
        );
        assert_eq!(value(OkReply::DONE), json!({ "ok": true }));
        assert_eq!(
            value(FileSaved {
                sha: "s".to_string()
            }),
            json!({ "sha": "s" })
        );
        assert_eq!(
            value(CompiledPrompt {
                prompt: "p".to_string(),
                injected_agents_files: vec!["AGENTS.md".to_string()],
            }),
            json!({ "prompt": "p", "injectedAgentsFiles": ["AGENTS.md"] })
        );
        let expand = |warning| {
            value(ExpandReply {
                nodes: Vec::new(),
                source: "deterministic".to_string(),
                warning,
            })
        };
        assert_eq!(
            expand(None),
            json!({ "nodes": [], "source": "deterministic" })
        );
        assert_eq!(
            expand(Some(FallbackWarning(None))),
            json!({ "nodes": [], "source": "deterministic", "warning": null })
        );
        assert_eq!(
            value(ReviseReply {
                node: RevisedNode {
                    title: "t".to_string(),
                    one_liner: "o".to_string(),
                    paragraph: "p".to_string(),
                    spec: vec!["s".to_string()],
                },
                statements: None,
                source: "model".to_string(),
                warning: None,
            }),
            json!({
                "node": { "title": "t", "oneLiner": "o", "paragraph": "p", "spec": ["s"] },
                "statements": null, "source": "model", "warning": null,
            })
        );
    }

    #[test]
    fn facts_and_setup_replies_match_the_json_replies() {
        assert_eq!(
            value(FactsApproved {
                ok: true,
                component: "a".to_string(),
                facts_hash: "h".to_string(),
                changes: None,
            }),
            json!({ "ok": true, "component": "a", "factsHash": "h", "changes": null })
        );
        assert_eq!(
            value(RefreshReply {
                refreshed: vec!["a".to_string()],
                failed: vec![RefreshFailure {
                    component: "b".to_string(),
                    error: "e".to_string(),
                }],
                statements: Vec::new(),
            }),
            json!({ "refreshed": ["a"], "failed": [{ "component": "b", "error": "e" }],
                "statements": [] })
        );
        assert_eq!(
            value(StatementsWritten { written: true }),
            json!({ "written": true })
        );
        assert_eq!(
            value(IndexReply {
                watching: false,
                indexes: Vec::new()
            }),
            json!({ "watching": false, "indexes": [] })
        );
        let totals = BTreeMap::from([("requests".to_string(), 0)]);
        let threads = UsageReport::of(&[], crate::llm::PriceTable::current());
        assert_eq!(
            value(UsageReply {
                totals: totals.clone(),
                logs: Vec::new(),
                threads: threads.clone(),
            }),
            json!({ "totals": totals, "logs": [], "threads": threads })
        );
        let defaults = ConfigDefaults {
            rules: crate::config::ConfigHelpers::rules(),
            skills: crate::config::ConfigHelpers::skills(),
            hooks: crate::config::ConfigHelpers::hooks(),
            default_config: HarnessConfig::default(),
        };
        assert_eq!(
            value(&defaults),
            json!({
                "rules": defaults.rules, "skills": defaults.skills, "hooks": defaults.hooks,
                "defaultConfig": defaults.default_config,
            })
        );
    }
}
