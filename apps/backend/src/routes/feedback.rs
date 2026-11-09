//! Feeds human decisions into the feedback log and serves `GET /api/feedback`. Logging
//! never fails the request.

use std::path::Path;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use serde::Deserialize;

use super::{RouteHelpers, SharedState};
use crate::agent::{AgentThread, Approval, Decision, ThreadHeader, ThreadStore};
use crate::bisect::ScopedThread;
use crate::error::BackendError;
use crate::feedback::{
    EdgeSubject, FeedbackDecision, FeedbackEntry, FeedbackLog, FeedbackSubject, FeedbackSummary,
    PermissionSubject, ReviewSubject,
};
use crate::queue::ReviewItem;
use crate::scope::InferredEdgeMeta;

const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 1000;

/// A submitted batch for [`RouteHelpers::record_review_answers`].
pub(super) struct ReviewBatch<'a> {
    pub(super) root: &'a Path,
    pub(super) scope: &'a str,
    pub(super) thread_id: &'a str,
    pub(super) drafted: &'a [(ReviewItem, String)],
}

#[derive(Deserialize)]
pub struct FeedbackQuery {
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Input for [`PermissionFeedback::entry`].
pub struct PermissionFeedbackInput<'a> {
    pub header: &'a ThreadHeader,
    /// The thread before the decision is applied (its `pending` holds the request).
    pub thread: &'a AgentThread,
    pub decision: Decision,
}

/// Builds the log entry for an agent permission answer. Shared by the HTTP route and
/// `connor chat`.
pub struct PermissionFeedback;

impl PermissionFeedback {
    /// `None` when the thread has no pending request.
    pub fn entry(input: PermissionFeedbackInput<'_>) -> Option<FeedbackEntry> {
        let PermissionFeedbackInput {
            header,
            thread,
            decision,
        } = input;
        let pending = thread.pending.as_ref()?;
        Some(FeedbackEntry {
            decision: match decision {
                Decision::AllowOnce => FeedbackDecision::AllowOnce,
                Decision::AllowAlways => FeedbackDecision::AllowAlways,
                Decision::Deny => FeedbackDecision::Deny,
            },
            subject: FeedbackSubject::AgentPermission(Self::subject(pending.approval())),
            scope: thread.scope.clone(),
            thread_id: Some(thread.id.clone()),
            model: Some(header.model.clone()),
        })
    }

    /// The request without tool output: a write's path and reason, a command's argv, an
    /// MCP tool's name (never its input).
    fn subject(approval: &Approval) -> PermissionSubject {
        let (kind, path, reason, argv) = match approval {
            Approval::Write { path, reason } => {
                ("write", Some(path.clone()), Some(reason.clone()), None)
            }
            Approval::Command { argv } => ("command", None, None, Some(argv.clone())),
            Approval::Unsandboxed { argv, .. } => ("unsandboxed", None, None, Some(argv.clone())),
            // Server and tool only: the call input can hold anything the model sent.
            Approval::Mcp { server, tool, .. } => (
                "mcp",
                None,
                None,
                Some(vec![format!("mcp__{server}__{tool}")]),
            ),
        };
        PermissionSubject {
            kind: kind.to_string(),
            path,
            reason,
            argv,
        }
    }
}

impl RouteHelpers {
    /// `GET /api/feedback?limit=N`: the latest N decisions (newest first) and counts.
    pub(super) async fn get_feedback(
        State(state): State<Arc<SharedState>>,
        Query(query): Query<FeedbackQuery>,
    ) -> Result<Json<FeedbackSummary>, BackendError> {
        let limit = query.limit.unwrap_or(DEFAULT_LIMIT).min(MAX_LIMIT);
        let summary =
            FeedbackLog::read(&state.workspace_root, limit).map_err(|source| BackendError::Io {
                path: FeedbackLog::path(&state.workspace_root)
                    .display()
                    .to_string(),
                source,
            })?;
        Ok(Json(summary))
    }

    pub(super) fn record_inferred_decision(root: &Path, from: &str, edge: &InferredEdgeMeta) {
        let InferredEdgeMeta {
            to,
            label,
            data_type,
            evidence,
            approved,
        } = edge;
        FeedbackLog::record(
            root,
            &FeedbackEntry {
                decision: if *approved {
                    FeedbackDecision::Approve
                } else {
                    FeedbackDecision::Reject
                },
                subject: FeedbackSubject::InferredEdge(EdgeSubject {
                    from: from.to_string(),
                    to: to.clone(),
                    label: label.clone(),
                    data_type: data_type.clone(),
                    evidence: evidence.clone(),
                }),
                scope: from.to_string(),
                thread_id: None,
                model: None,
            },
        );
    }

    /// One record per drafted item of a thread's queue batch.
    pub(super) fn record_review_answers(batch: &ReviewBatch<'_>) {
        let ReviewBatch {
            root,
            scope,
            thread_id,
            drafted,
        } = *batch;
        for (item, answer) in drafted {
            FeedbackLog::record(
                root,
                &FeedbackEntry {
                    decision: FeedbackDecision::from_answer(answer),
                    subject: FeedbackSubject::ReviewItem(ReviewSubject {
                        item_id: item.id.clone(),
                        title: item.title.clone(),
                        prompt: item.prompt.clone(),
                        answer: answer.clone(),
                        comments: item.comments.clone(),
                    }),
                    scope: scope.to_string(),
                    thread_id: Some(thread_id.to_string()),
                    model: None,
                },
            );
        }
    }

    /// One record per answered item in the batch about to be submitted.
    pub(super) fn record_legacy_review_answers(root: &Path, thread: &ScopedThread) {
        for item in thread
            .review_queue
            .iter()
            .filter(|item| !item.draft_answer.is_empty())
        {
            FeedbackLog::record(
                root,
                &FeedbackEntry {
                    decision: FeedbackDecision::from_answer(&item.draft_answer),
                    subject: FeedbackSubject::ReviewItem(ReviewSubject {
                        item_id: item.id.clone(),
                        title: item.title.clone(),
                        prompt: item.prompt.clone(),
                        answer: item.draft_answer.clone(),
                        comments: item.comments.clone(),
                    }),
                    scope: thread.scope_folder.clone(),
                    thread_id: Some(thread.id.clone()),
                    model: None,
                },
            );
        }
    }

    /// Logs the answer to the agent thread's pending request, read before the run applies it.
    pub(super) fn record_permission_decision(state: &SharedState, id: &str, decision: Decision) {
        let root = Self::canonical_root(state).unwrap_or_else(|_| state.workspace_root.clone());
        let Ok((header, thread, _)) = ThreadStore::new(&root).load(id) else {
            return;
        };
        if let Some(entry) = PermissionFeedback::entry(PermissionFeedbackInput {
            header: &header,
            thread: &thread,
            decision,
        }) {
            FeedbackLog::record(&root, &entry);
        }
    }
}
