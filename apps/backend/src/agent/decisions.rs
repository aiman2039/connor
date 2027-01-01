//! The user's answer to a paused call: one path for every frontend, so each answer goes
//! into the feedback log and then resumes the run.

use super::runner::{AgentError, AgentRunner};
use super::store::ThreadHeader;
use super::thread::{AgentEvent, AgentThread, Decision, RunEnd};
use super::tools::Approval;
use super::worktree::WorktreeHelpers;
use crate::feedback::{
    FeedbackDecision, FeedbackEntry, FeedbackLog, FeedbackSubject, PermissionSubject,
};

/// Input for [`AgentRunner::decide`].
pub struct DecideInput<'a> {
    pub header: &'a ThreadHeader,
    /// The thread, paused on the request the decision answers.
    pub thread: &'a mut AgentThread,
    pub decision: Decision,
}

impl AgentRunner<'_> {
    /// Records the user's decision on the paused call in the feedback log, then resumes
    /// the run. A logging failure never stops the run.
    pub async fn decide(
        &self,
        input: DecideInput<'_>,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<RunEnd, AgentError> {
        let DecideInput {
            header,
            thread,
            decision,
        } = input;
        if let Some(entry) = Self::feedback_entry(header, thread, decision) {
            FeedbackLog::record(&WorktreeHelpers::main_root(self.workspace_root), &entry);
        }
        self.resume(thread, decision, on_event).await
    }

    /// `None` when the thread has no pending request.
    fn feedback_entry(
        header: &ThreadHeader,
        thread: &AgentThread,
        decision: Decision,
    ) -> Option<FeedbackEntry> {
        let pending = thread.pending.as_ref()?;
        Some(FeedbackEntry {
            decision: match decision {
                Decision::AllowOnce => FeedbackDecision::AllowOnce,
                Decision::AllowAlways => FeedbackDecision::AllowAlways,
                Decision::Deny => FeedbackDecision::Deny,
            },
            subject: FeedbackSubject::AgentPermission(Self::feedback_subject(pending.approval())),
            scope: thread.scope.clone(),
            thread_id: Some(thread.id.clone()),
            model: Some(header.model.clone()),
        })
    }

    /// The request without tool output: a write's path and reason, a command's argv, an
    /// MCP tool's name (never its input).
    fn feedback_subject(approval: &Approval) -> PermissionSubject {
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
            // The host only: a URL can hold anything the model sent.
            Approval::Fetch { host, .. } => (
                "fetch",
                None,
                None,
                Some(vec!["web_fetch".to_string(), host.clone()]),
            ),
            Approval::TurnGate { reason } => ("turn_gate", None, Some(reason.clone()), None),
            // The question only: the user's pick is not feedback on a permission.
            Approval::Question { question, .. } => ("question", None, Some(question.clone()), None),
        };
        PermissionSubject {
            kind: kind.to_string(),
            path,
            reason,
            argv,
        }
    }
}
