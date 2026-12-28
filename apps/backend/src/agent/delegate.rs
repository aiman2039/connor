//! `delegate { component, task }`: a sub-agent scoped to a child component.
//!
//! The child is a normal saved thread (`parent` = the caller, `delegated_by_call` = the
//! call id) on the caller's provider, model and worktree, with a narrower scope and its
//! own step limit. It runs to the end inside the tool call. When it needs approval, the
//! caller pauses with that request (tagged with the child id) and the decision resumes
//! the child, only while the child still asks that request (it can move on when the user
//! answers in the child itself). The caller gets the child's final message and a one-line
//! summary, never the child's transcript.
//!
//! While the child runs, the caller's stream gets a compact progress update each time the
//! child's state changes ([`ChildWatch`]: model calls, phase, active tool, todo count).
//! It is for display only: not saved, and never in the caller's model context.
//!
//! Persistence: the child is saved after each of its steps, and the caller's pending state
//! names the child, so a paused delegation survives a restart. A child that cannot be
//! loaded on resume gives the error result "delegation interrupted; open thread <id>".

use std::future::Future;
use std::pin::Pin;

use serde_json::Value;

use super::checks::ChecksHelpers;
use super::hooks::HookHelpers;
use super::limits::RunLimits;
use super::run_phase::{RunEvent, RunOutcome, RunPhase};
use super::runner::{AgentError, AgentRunner, CANCELLED};
use super::store::{StoreError, ThreadHeader, ThreadOrigin, ThreadSaver, ThreadStore};
use super::thread::{
    AgentEvent, AgentThread, ChildProgress, ChildRef, Decision, DelegationStatus, RunEnd, ToolCall,
};
use super::tools::{Approval, ToolContext, ToolHelpers};
use crate::llm::{ContentBlock, Role, StopReason};

/// Model calls per child run (`send` or `resume`).
pub(super) const DELEGATE_MAX_STEPS: usize = 20;
/// Delegated threads may nest this deep: a child may delegate once more.
pub(super) const DELEGATE_MAX_DEPTH: usize = 2;
/// `delegate` calls per user turn of one thread, and so the most children that run at the
/// same time. Fixed, not a layered setting: a repo's `.connor.jsonc` could otherwise
/// raise how many children write in the worktree at once.
pub(super) const DELEGATE_MAX_PER_TURN: usize = 3;
/// The child's final message is cut to this many characters in the caller's result.
const RESULT_CHARS: usize = 8_000;

/// How a `delegate` call ended.
pub(super) enum DelegateEnd {
    Done {
        content: String,
        is_error: bool,
    },
    /// The child waits for the user; the caller pauses with this request.
    Paused {
        approval: Approval,
        child: ChildRef,
    },
}

/// A decision of the caller for the child that paused its `delegate` call: `approval` is
/// the request the user answered. `decision: None` only picks the child up again (a
/// child that paused alongside the one the caller asked first): its current request,
/// or its result when the user answered in the child itself.
#[derive(Clone, Copy)]
pub(super) struct ResumeChild<'a> {
    pub(super) child: &'a ChildRef,
    pub(super) approval: &'a Approval,
    pub(super) decision: Option<Decision>,
}

impl DelegateEnd {
    fn error(content: impl Into<String>) -> Self {
        Self::Done {
            content: content.into(),
            is_error: true,
        }
    }
}

/// A child thread about to start.
struct Plan {
    header: ThreadHeader,
    thread: AgentThread,
    task: String,
}

/// Follows a child run and tells the caller's stream what the child does now. Only the
/// compact [`ChildProgress`] goes up, and only when it changed; the child's events stay
/// with the child.
struct ChildWatch<'a> {
    call_id: &'a str,
    child_thread: String,
    component: String,
    progress: ChildProgress,
    /// The child's tool calls of the current step that have no result yet, in call order
    /// (id, name).
    open: Vec<(String, String)>,
    on_event: &'a mut (dyn FnMut(AgentEvent) + Send),
}

impl<'a> ChildWatch<'a> {
    fn new(
        call: &'a ToolCall,
        child: &AgentThread,
        on_event: &'a mut (dyn FnMut(AgentEvent) + Send),
    ) -> Self {
        let mut progress = ChildProgress::default();
        progress.set_todos(&child.todos);
        Self {
            call_id: &call.id,
            child_thread: child.id.clone(),
            component: child.scope.clone(),
            progress,
            open: Vec::new(),
            on_event,
        }
    }

    /// Takes one event of the child run.
    fn see(&mut self, event: &AgentEvent) {
        let before = self.progress.clone();
        match event {
            AgentEvent::Phase(view) => {
                // Each move into `CallingModel` is one model call.
                if view.phase == RunPhase::CallingModel {
                    self.progress.steps += 1;
                }
                if view.phase != RunPhase::RunningTools {
                    self.open.clear();
                }
                self.progress.phase = view.phase;
            }
            AgentEvent::ToolCall { id, name, .. } => self.open.push((id.clone(), name.clone())),
            AgentEvent::ToolResult { id, .. } => self.open.retain(|(open, _)| open != id),
            AgentEvent::Todo { items } => self.progress.set_todos(items),
            _ => return,
        }
        self.progress.tool = self.open.first().map(|(_, name)| name.clone());
        if self.progress != before {
            (self.on_event)(AgentEvent::DelegateProgress {
                tool_call_id: self.call_id.to_string(),
                child_thread: self.child_thread.clone(),
                component: self.component.clone(),
                progress: self.progress.clone(),
            });
        }
    }
}

/// The `delegate` future, boxed: the child run calls back into the tool loop.
type DelegateRun<'f> = Pin<Box<dyn Future<Output = DelegateEnd> + Send + 'f>>;

impl AgentRunner<'_> {
    /// Starts a child for `call`, or (with `resume`) passes the user's decision to the
    /// child that paused this call.
    pub(super) fn delegate<'f>(
        &'f self,
        parent: &'f AgentThread,
        call: &'f ToolCall,
        resume: Option<ResumeChild<'f>>,
        on_event: &'f mut (dyn FnMut(AgentEvent) + Send),
    ) -> DelegateRun<'f> {
        Box::pin(async move {
            let store = ThreadStore::for_thread_root(self.workspace_root);
            match resume {
                Some(resume) => {
                    Box::pin(self.resume_child(&store, parent, call, resume, on_event)).await
                }
                None => self.start_child(&store, parent, call, on_event).await,
            }
        })
    }

    async fn start_child(
        &self,
        store: &ThreadStore,
        parent: &AgentThread,
        call: &ToolCall,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> DelegateEnd {
        let Plan {
            header,
            mut thread,
            task,
        } = match self.plan(store, parent, call) {
            Ok(plan) => plan,
            Err(reason) => return DelegateEnd::error(reason),
        };
        if let Err(err) = store.create(&header, &thread) {
            return DelegateEnd::error(format!("cannot start the delegated thread: {err}"));
        }
        let _lock = match store.lock(&header.id) {
            Ok(lock) => lock,
            Err(err) => {
                return DelegateEnd::error(format!("cannot start the delegated thread: {err}"));
            }
        };
        Self::report(call, &thread, DelegationStatus::Started, on_event);
        thread.cancel.clone_from(&parent.cancel);
        let saver = Self::child_saver(self.workspace_root, 0);
        let child = self.child_runner(&saver);
        let result = {
            let mut watch = ChildWatch::new(call, &thread, on_event);
            child
                .send(&mut thread, &task, &mut |event: AgentEvent| {
                    watch.see(&event);
                })
                .await
        };
        Self::finish(store, call, thread, saver.saved(), result, on_event)
    }

    async fn resume_child(
        &self,
        store: &ThreadStore,
        parent: &AgentThread,
        call: &ToolCall,
        resume: ResumeChild<'_>,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> DelegateEnd {
        let ResumeChild {
            child,
            approval,
            decision,
        } = resume;
        let _lock = match store.lock(&child.id) {
            Ok(lock) => Some(lock),
            Err(StoreError::NotFound { .. }) => None,
            // Another writer has the child now: the caller keeps waiting for it.
            Err(err @ StoreError::Locked { .. }) => {
                on_event(AgentEvent::Notice {
                    text: format!("decision not applied: {err}; answer again when it is free"),
                });
                return DelegateEnd::Paused {
                    approval: approval.clone(),
                    child: child.clone(),
                };
            }
            Err(err) => return DelegateEnd::error(err.to_string()),
        };
        let Ok((_, mut thread, saved)) = store.load(&child.id) else {
            return DelegateEnd::error(format!("delegation interrupted; open thread {}", child.id));
        };
        let Some(pending) = &thread.pending else {
            // The user answered in the child thread itself (or its process stopped): report
            // how its run ended.
            let outcome = thread.run.outcome().unwrap_or(RunOutcome::Interrupted);
            let ended = (outcome.label().to_string(), outcome == RunOutcome::Done);
            return Self::ended(call, &thread, ended, on_event);
        };
        let Some(decision) = decision else {
            return DelegateEnd::Paused {
                approval: pending.approval().clone(),
                child: ChildRef {
                    id: child.id.clone(),
                    call_id: Some(pending.head().id.clone()),
                },
            };
        };
        if !child.still_asks(pending, approval) {
            // The child moved on to another request: the decision was not for that one.
            let paused = DelegateEnd::Paused {
                approval: pending.approval().clone(),
                child: ChildRef {
                    id: child.id.clone(),
                    call_id: Some(pending.head().id.clone()),
                },
            };
            on_event(AgentEvent::Notice {
                text: format!(
                    "decision not applied: thread {} now asks something else",
                    child.id
                ),
            });
            Self::report(call, &thread, DelegationStatus::Paused, on_event);
            return paused;
        }
        thread.cancel.clone_from(&parent.cancel);
        // The user answers a child's question on the parent.
        thread.pending_answer.clone_from(&parent.pending_answer);
        let saver = Self::child_saver(self.workspace_root, saved);
        let child = self.child_runner(&saver);
        let result = {
            let mut watch = ChildWatch::new(call, &thread, on_event);
            child
                .resume(&mut thread, decision, &mut |event: AgentEvent| {
                    watch.see(&event);
                })
                .await
        };
        Self::finish(store, call, thread, saver.saved(), result, on_event)
    }

    /// Ends the child `id` that waits for a decision the user will not give (the caller was
    /// cancelled), and the children it waits for in turn. A child another writer holds, or
    /// that no longer waits, is left as it is.
    pub(super) fn cancel_child(&self, id: &str) {
        let store = ThreadStore::for_thread_root(self.workspace_root);
        let mut open = vec![id.to_string()];
        while let Some(id) = open.pop() {
            let Ok(_lock) = store.lock(&id) else {
                continue;
            };
            let Ok((_, mut thread, saved)) = store.load(&id) else {
                continue;
            };
            if thread.pending.is_none() {
                continue;
            }
            thread.run.start(true);
            if let Err(err) = thread.run.apply(RunEvent::Cancel) {
                tracing::warn!("cannot cancel thread {id}: {err}");
                continue;
            }
            open.extend(thread.drop_pending(&format!("not run: {CANCELLED}")));
            if let Err(err) = store.save(&mut thread, saved) {
                tracing::warn!("cannot save cancelled thread {id}: {err}");
            }
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                HookHelpers::end_session(&runtime, &thread.id, "finished");
            }
        }
    }

    /// Validates the call and builds the child header and thread (not saved yet).
    fn plan(
        &self,
        store: &ThreadStore,
        parent: &AgentThread,
        call: &ToolCall,
    ) -> Result<Plan, String> {
        let arg = |key: &str| {
            call.input
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
                .ok_or_else(|| format!("missing string argument `{key}`"))
        };
        let (raw, task) = (arg("component")?, arg("task")?);
        let (header, thread) = DelegateRules::child(
            store,
            &DelegateInput {
                thread_root: self.workspace_root,
                parent_id: &parent.id,
                parent_scope: &parent.scope,
                call_id: &call.id,
                component: &raw,
                task: &task,
            },
        )?;
        Self::check_turn_budget(parent, &call.id)?;
        Ok(Plan {
            header,
            thread,
            task,
        })
    }

    /// The caller's depth (`0` = not delegated) must leave room for one more level.
    pub(super) fn check_depth(store: &ThreadStore, header: &ThreadHeader) -> Result<(), String> {
        let mut depth = 0;
        let mut current = header.clone();
        while let ThreadOrigin::Delegated { parent, .. } = &current.origin
            && depth < DELEGATE_MAX_DEPTH
        {
            depth += 1;
            match store.header(parent) {
                Ok(next) => current = next,
                Err(_) => break,
            }
        }
        if depth >= DELEGATE_MAX_DEPTH {
            return Err(format!(
                "delegation depth limit ({DELEGATE_MAX_DEPTH}) reached: this thread is already a delegated thread at depth {depth}; do the work directly, or call `request_change`"
            ));
        }
        Ok(())
    }

    /// Calls of the tools `names` since the latest user prompt, before the call `call_id`.
    pub(super) fn earlier_calls(thread: &AgentThread, names: &[&str], call_id: &str) -> usize {
        let start = thread
            .messages
            .iter()
            .rposition(|m| {
                m.role == Role::User && matches!(m.content.first(), Some(ContentBlock::Text { .. }))
            })
            .unwrap_or(0);
        thread.messages[start..]
            .iter()
            .flat_map(|m| &m.content)
            .filter_map(|b| match b {
                ContentBlock::ToolUse { id, name: tool, .. } if names.contains(&tool.as_str()) => {
                    Some(id.as_str())
                }
                _ => None,
            })
            .take_while(|id| *id != call_id)
            .count()
    }

    /// At most [`DELEGATE_MAX_PER_TURN`] `delegate` calls since the latest user prompt.
    fn check_turn_budget(parent: &AgentThread, call_id: &str) -> Result<(), String> {
        if Self::earlier_calls(parent, &["delegate"], call_id) >= DELEGATE_MAX_PER_TURN {
            return Err(format!(
                "delegation limit reached: at most {DELEGATE_MAX_PER_TURN} `delegate` calls per turn; do the rest directly or in the next turn"
            ));
        }
        Ok(())
    }

    /// Same client, model, and root; the child's own step limit and saver.
    fn child_runner<'r>(&'r self, saver: &'r ThreadSaver) -> AgentRunner<'r> {
        AgentRunner {
            limits: RunLimits {
                max_steps: DELEGATE_MAX_STEPS,
                ..self.limits
            },
            saver: Some(saver),
            ..*self
        }
    }

    fn child_saver(workspace_root: &std::path::Path, saved: usize) -> ThreadSaver {
        ThreadSaver::new(ThreadStore::for_thread_root(workspace_root), saved)
    }

    /// Saves the child and turns its run into the caller's tool result.
    fn finish(
        store: &ThreadStore,
        call: &ToolCall,
        mut thread: AgentThread,
        saved: usize,
        result: Result<RunEnd, AgentError>,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> DelegateEnd {
        let save_error = store.save(&mut thread, saved).err();
        let (outcome, ok) = match result {
            Ok(RunEnd::Paused(approval)) if save_error.is_none() => {
                Self::report(call, &thread, DelegationStatus::Paused, on_event);
                let call_id = thread.pending.as_ref().map(|p| p.head().id.clone());
                return DelegateEnd::Paused {
                    approval,
                    child: ChildRef {
                        id: thread.id,
                        call_id,
                    },
                };
            }
            Ok(RunEnd::Paused(_)) => (
                "paused, but its state could not be saved".to_string(),
                false,
            ),
            Ok(RunEnd::Done(StopReason::EndTurn)) => ("done".to_string(), true),
            Ok(RunEnd::Done(stop)) => (format!("stopped ({stop:?})"), false),
            Ok(RunEnd::StepLimit) => (
                format!("stopped at the step limit ({DELEGATE_MAX_STEPS} model calls)"),
                false,
            ),
            Ok(RunEnd::Blocked(reason)) => (format!("blocked: {reason}"), false),
            Ok(RunEnd::Cancelled) => ("cancelled by the user".to_string(), false),
            Err(err) => (format!("failed: {err}"), false),
        };
        let outcome = match save_error {
            Some(err) => format!("{outcome} (thread not saved: {err})"),
            None => outcome,
        };
        Self::ended(call, &thread, (outcome, ok), on_event)
    }

    /// The caller's tool result for a child whose run ended with `outcome`; `ok`: it is not
    /// an error.
    fn ended(
        call: &ToolCall,
        thread: &AgentThread,
        (outcome, ok): (String, bool),
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> DelegateEnd {
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            HookHelpers::end_session(&runtime, &thread.id, "finished");
        }
        let status = if ok {
            DelegationStatus::Done
        } else {
            DelegationStatus::Failed
        };
        Self::report(call, thread, status, on_event);
        DelegateEnd::Done {
            content: Self::summary(thread, &outcome),
            is_error: !ok,
        }
    }

    /// The child's last assistant text plus one summary line.
    pub(super) fn summary(thread: &AgentThread, outcome: &str) -> String {
        let last = thread
            .messages
            .iter()
            .rev()
            .filter(|m| m.role == Role::Assistant)
            .find_map(|m| {
                let text: Vec<&str> = m
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        ContentBlock::Text { text } if !text.trim().is_empty() => Some(text.trim()),
                        _ => None,
                    })
                    .collect();
                (!text.is_empty()).then(|| text.join("\n"))
            })
            .unwrap_or_else(|| "(no final message)".to_string());
        let mut text: String = last.chars().take(RESULT_CHARS).collect();
        if last.chars().count() > RESULT_CHARS {
            text.push_str(" […]");
        }
        let steps = thread
            .messages
            .iter()
            .filter(|m| m.role == Role::Assistant)
            .count();
        let files = ChecksHelpers::touched(thread);
        let files = if files.is_empty() {
            "none".to_string()
        } else {
            files.join(", ")
        };
        format!(
            "{text}\n\n[delegated] thread `{}` on `{}`: {outcome}; {steps} model calls; files written: {files}",
            thread.id, thread.scope
        )
    }

    fn report(
        call: &ToolCall,
        thread: &AgentThread,
        status: DelegationStatus,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) {
        on_event(AgentEvent::Delegated {
            tool_call_id: call.id.clone(),
            child_thread: thread.id.clone(),
            component: thread.scope.clone(),
            status,
        });
    }
}

/// One `delegate` call of a thread on a CLI instance (#670), for [`DelegateRules::child`].
pub struct DelegateInput<'a> {
    /// The caller's worktree, or the main tree.
    pub thread_root: &'a std::path::Path,
    pub parent_id: &'a str,
    /// The caller's scope.
    pub parent_scope: &'a str,
    /// The call id, saved as the child's `delegated_by_call`.
    pub call_id: &'a str,
    /// The component as the agent named it.
    pub component: &'a str,
    pub task: &'a str,
}

/// The rules `delegate` has on every thread: Connor's own loop and the `delegate` tool a
/// CLI thread gets over MCP (#670) share them.
pub struct DelegateRules;

impl DelegateRules {
    /// `delegate` calls per turn, and so the most children at once.
    pub const MAX_PER_TURN: usize = DELEGATE_MAX_PER_TURN;

    /// Checks the target (a component inside the caller's scope, not the scope itself) and
    /// the depth limit, and builds the child (not saved): a saved thread with `parent` =
    /// the caller and `delegated_by_call` = the call, on the caller's provider, model and
    /// worktree, scoped to the component.
    pub fn child(
        store: &ThreadStore,
        input: &DelegateInput<'_>,
    ) -> Result<(ThreadHeader, AgentThread), String> {
        let DelegateInput {
            thread_root,
            parent_id,
            parent_scope,
            call_id,
            component,
            task,
        } = *input;
        let component = ToolHelpers::delegate_target(
            &ToolContext {
                workspace_root: thread_root,
                scope: parent_scope,
                thread_id: parent_id,
            },
            component,
        )?;
        let parent_header = store.header(parent_id).map_err(|err| match err {
            StoreError::NotFound { .. } => {
                "delegate needs a saved thread; this thread is not in the thread store".to_string()
            }
            other => other.to_string(),
        })?;
        AgentRunner::check_depth(store, &parent_header)?;
        let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
        // The parent's model, effort and worktree, and nothing else: its title and archived
        // flag are about the parent.
        let header = ThreadHeader {
            id: id.clone(),
            goal: task.to_string(),
            title: None,
            provider: parent_header.provider,
            model: parent_header.model,
            effort: parent_header.effort,
            created_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            origin: ThreadOrigin::Delegated {
                parent: parent_id.to_string(),
                call: call_id.to_string(),
            },
            worktree: parent_header.worktree,
            archived: false,
            orchestrate: false,
            wake_on_child_done: false,
            prompted_by_call: None,
        };
        let thread = AgentThread::new(id, component, task.to_string());
        Ok((header, thread))
    }

    /// True when one component folder is the other or inside it: such delegations run
    /// one after the other.
    pub fn overlap(a: &str, b: &str) -> bool {
        let inside = |inner: &str, outer: &str| {
            inner == outer
                || inner
                    .strip_prefix(outer)
                    .is_some_and(|tail| tail.starts_with('/'))
        };
        inside(a, b) || inside(b, a)
    }

    /// What the caller gets: the child's last message and one summary line.
    pub fn result(thread: &AgentThread, outcome: &str) -> String {
        AgentRunner::summary(thread, outcome)
    }
}
