use std::path::Path;

use super::thread::{AgentEvent, AgentThread, Decision, PendingTools, RunEnd, ToolCall};
use super::tools::{Approval, Gate, ToolContext, ToolHelpers, ToolOutcome};
use crate::config::{ConfigHelpers, HarnessConfig};
use crate::llm::{ContentBlock, LlmError, ModelClient, ModelRequest, StopReason};
use crate::scope::ScopeHelpers;

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error(transparent)]
    Llm(#[from] LlmError),
    #[error("the thread is waiting for a permission decision")]
    AwaitingApproval,
    #[error("the thread has no pending permission request")]
    NothingPending,
}

/// Runs model turns and tools for one thread.
pub struct AgentRunner<'a> {
    pub client: &'a ModelClient,
    /// Canonical repo root.
    pub workspace_root: &'a Path,
    pub config: &'a HarnessConfig,
    pub model: &'a str,
    pub max_tokens: u32,
    /// Model calls per `send`/`resume` before the run stops with [`RunEnd::StepLimit`].
    pub max_steps: usize,
}

/// Where a tool step ended.
enum StepEnd {
    Finished(Vec<ContentBlock>),
    Paused(Approval),
}

impl AgentRunner<'_> {
    /// Adds the user's message and runs until the model is done, needs approval, or
    /// hits the step limit.
    pub async fn send(
        &self,
        thread: &mut AgentThread,
        text: &str,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<RunEnd, AgentError> {
        if thread.pending.is_some() {
            return Err(AgentError::AwaitingApproval);
        }
        thread.push_user_blocks(vec![ContentBlock::Text {
            text: text.to_string(),
        }]);
        self.drive(thread, on_event).await
    }

    /// Applies the user's decision to the paused call, finishes the step, and continues.
    pub async fn resume(
        &self,
        thread: &mut AgentThread,
        decision: Decision,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<RunEnd, AgentError> {
        let pending = thread.pending.take().ok_or(AgentError::NothingPending)?;
        let PendingTools {
            calls,
            mut results,
            approval,
        } = pending;
        let Some((first, rest)) = calls.split_first() else {
            return self.drive(thread, on_event).await;
        };
        match decision {
            Decision::Deny => {
                let content = "denied by the user".to_string();
                on_event(AgentEvent::ToolResult {
                    id: first.id.clone(),
                    content: content.clone(),
                    is_error: true,
                });
                results.push(ContentBlock::ToolResult {
                    tool_use_id: first.id.clone(),
                    content,
                    is_error: true,
                });
            }
            Decision::AllowOnce | Decision::AllowAlways => {
                if decision == Decision::AllowAlways {
                    Self::remember(thread, &approval, on_event);
                }
                results.push(self.run_call(thread, first, Gate::Approved, on_event).await);
            }
        }
        match self.run_calls(thread, rest, results, on_event).await {
            StepEnd::Paused(approval) => Ok(RunEnd::Paused(approval)),
            StepEnd::Finished(results) => {
                thread.push_user_blocks(results);
                self.drive(thread, on_event).await
            }
        }
    }

    async fn drive(
        &self,
        thread: &mut AgentThread,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<RunEnd, AgentError> {
        let tools = ToolHelpers::specs();
        for _ in 0..self.max_steps {
            let system = self.system_prompt(thread);
            let response = self
                .client
                .complete(&ModelRequest {
                    model: self.model,
                    system: &system,
                    messages: &thread.messages,
                    tools: &tools,
                    max_tokens: self.max_tokens,
                })
                .await?;
            for text in &response.notices {
                on_event(AgentEvent::Notice { text: text.clone() });
            }
            on_event(AgentEvent::Usage {
                usage: response.usage,
            });
            let calls = Self::emit_turn(&response.message.content, on_event);
            thread.messages.push(response.message);
            if response.stop != StopReason::ToolUse || calls.is_empty() {
                Self::close_unanswered(thread, &calls, &response.stop);
                on_event(AgentEvent::Done {
                    stop: response.stop.clone(),
                });
                return Ok(RunEnd::Done(response.stop));
            }
            match self.run_calls(thread, &calls, Vec::new(), on_event).await {
                StepEnd::Paused(approval) => return Ok(RunEnd::Paused(approval)),
                StepEnd::Finished(results) => thread.push_user_blocks(results),
            }
        }
        on_event(AgentEvent::StepLimit {
            steps: self.max_steps,
        });
        Ok(RunEnd::StepLimit)
    }

    /// Runs calls in order. Stops at the first one that needs approval and stores the
    /// rest of the step in `thread.pending`.
    async fn run_calls(
        &self,
        thread: &mut AgentThread,
        calls: &[ToolCall],
        mut results: Vec<ContentBlock>,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> StepEnd {
        for (index, call) in calls.iter().enumerate() {
            let gate = if Self::command_allowed(thread, call) {
                Gate::Approved
            } else {
                Gate::Check
            };
            let ctx = ToolContext {
                workspace_root: self.workspace_root,
                scope: &thread.scope,
            };
            match ToolHelpers::execute(&ctx, &call.name, &call.input, gate).await {
                ToolOutcome::Done { content, is_error } => {
                    on_event(AgentEvent::ToolResult {
                        id: call.id.clone(),
                        content: content.clone(),
                        is_error,
                    });
                    results.push(ContentBlock::ToolResult {
                        tool_use_id: call.id.clone(),
                        content,
                        is_error,
                    });
                }
                ToolOutcome::NeedsApproval(approval) => {
                    on_event(AgentEvent::PermissionRequest {
                        tool_call_id: call.id.clone(),
                        approval: approval.clone(),
                    });
                    thread.pending = Some(PendingTools {
                        calls: calls[index..].to_vec(),
                        results,
                        approval: approval.clone(),
                    });
                    return StepEnd::Paused(approval);
                }
            }
        }
        StepEnd::Finished(results)
    }

    async fn run_call(
        &self,
        thread: &AgentThread,
        call: &ToolCall,
        gate: Gate,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> ContentBlock {
        let ctx = ToolContext {
            workspace_root: self.workspace_root,
            scope: &thread.scope,
        };
        let (content, is_error) =
            match ToolHelpers::execute(&ctx, &call.name, &call.input, gate).await {
                ToolOutcome::Done { content, is_error } => (content, is_error),
                ToolOutcome::NeedsApproval(_) => ("approval did not apply".to_string(), true),
            };
        on_event(AgentEvent::ToolResult {
            id: call.id.clone(),
            content: content.clone(),
            is_error,
        });
        ContentBlock::ToolResult {
            tool_use_id: call.id.clone(),
            content,
            is_error,
        }
    }

    /// "Allow always": widen the scope for a write, remember the argv for a command.
    fn remember(
        thread: &mut AgentThread,
        approval: &Approval,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) {
        match approval {
            Approval::Write { path, .. } => {
                let target = path.rsplit_once('/').map_or(".", |(dir, _)| dir);
                let widened = Self::common_ancestor(&thread.scope, target);
                if widened != thread.scope {
                    thread.scope = widened;
                    on_event(AgentEvent::ScopeChanged {
                        scope: thread.scope.clone(),
                    });
                }
            }
            Approval::Command { argv } => {
                thread.allowed_commands.insert(argv.clone());
            }
        }
    }

    fn command_allowed(thread: &AgentThread, call: &ToolCall) -> bool {
        call.name == "run_command"
            && call
                .input
                .get("argv")
                .and_then(serde_json::Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(serde_json::Value::as_str)
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                })
                .is_some_and(|argv| thread.allowed_commands.contains(&argv))
    }

    /// Deepest folder that contains both `a` and `b` (repo-relative, `.` for the root).
    fn common_ancestor(a: &str, b: &str) -> String {
        let a = ScopeHelpers::normalize_rel_folder(a);
        let b = ScopeHelpers::normalize_rel_folder(b);
        let shared: Vec<&str> = a
            .split('/')
            .zip(b.split('/'))
            .take_while(|(x, y)| x == y && *x != ".")
            .map(|(x, _)| x)
            .collect();
        if shared.is_empty() {
            ".".to_string()
        } else {
            shared.join("/")
        }
    }

    /// Emits the assistant's text and tool calls; returns the calls.
    fn emit_turn(
        content: &[ContentBlock],
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Vec<ToolCall> {
        let mut calls = Vec::new();
        for block in content {
            match block {
                ContentBlock::Text { text } if !text.trim().is_empty() => {
                    on_event(AgentEvent::Message { text: text.clone() });
                }
                ContentBlock::ToolUse { id, name, input } => {
                    on_event(AgentEvent::ToolCall {
                        id: id.clone(),
                        name: name.clone(),
                        input: input.clone(),
                    });
                    calls.push(ToolCall {
                        id: id.clone(),
                        name: name.clone(),
                        input: input.clone(),
                    });
                }
                _ => {}
            }
        }
        calls
    }

    /// A turn that ended with tool calls it will not run (e.g. `max_tokens`) still needs a
    /// result per call, or the next request is invalid.
    fn close_unanswered(thread: &mut AgentThread, calls: &[ToolCall], stop: &StopReason) {
        if calls.is_empty() {
            return;
        }
        let reason = format!("not run: the turn ended ({stop:?})");
        thread.push_user_blocks(
            calls
                .iter()
                .map(|call| ContentBlock::ToolResult {
                    tool_use_id: call.id.clone(),
                    content: reason.clone(),
                    is_error: true,
                })
                .collect(),
        );
    }

    /// Rebuilt before every model call: byte-identical while the rules are unchanged.
    /// When the AGENTS.md chain changed, a one-line note goes into the user turn about to
    /// be sent (never into a sent turn).
    fn system_prompt(&self, thread: &mut AgentThread) -> String {
        let chain = ScopeHelpers::collect_agents_chain(self.workspace_root, &thread.scope);
        let digest: String = chain
            .iter()
            .map(|(_, _, d)| d.as_str())
            .collect::<Vec<_>>()
            .join(",");
        if thread
            .rules_digest
            .as_ref()
            .is_some_and(|old| *old != digest)
        {
            thread.push_user_blocks(vec![ContentBlock::Text {
                text: "[Connor] Rules changed (AGENTS.md); the system prompt now has the current rules.".to_string(),
            }]);
        }
        thread.rules_digest = Some(digest);

        let mut parts = vec![
            "You are Connor's coding agent, working in one scoped folder of this repository. Use the tools to read, edit, and verify. Keep changes small and finish with a short summary.".to_string(),
            format!(
                "ACTIVE SCOPE: `{}`. You may read anywhere in the repo. Writes outside the scope and edits to `.connor` files pause for user approval. Run `cargo run -q -p connor-cli -- check` before finishing.",
                thread.scope
            ),
        ];
        for rule in ConfigHelpers::rules() {
            if self.config.rules.contains(&rule.id) {
                parts.push(format!("RULE: {}", rule.prompt));
            }
        }
        for (path, content, _) in &chain {
            parts.push(format!("## {path}\n{}", content.trim()));
        }
        if !thread.goal.trim().is_empty() {
            parts.push(format!("GOAL: {}", thread.goal.trim()));
        }
        parts.join("\n\n")
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use serde_json::json;

    use super::*;
    use crate::llm::{Message, ModelResponse, Role, ScriptedClient, Usage};

    fn repo() -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "connor-runner-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        std::fs::write(dir.join("AGENTS.md"), "Root rule.\n").unwrap();
        std::fs::write(dir.join("a/f.txt"), "hello\n").unwrap();
        dir.canonicalize().unwrap()
    }

    fn reply(blocks: Vec<ContentBlock>, stop: StopReason) -> ModelResponse {
        ModelResponse {
            message: Message {
                role: Role::Assistant,
                content: blocks,
                raw: None,
            },
            stop,
            usage: Usage::default(),
            notices: Vec::new(),
        }
    }

    fn text(t: &str) -> ModelResponse {
        reply(
            vec![ContentBlock::Text {
                text: t.to_string(),
            }],
            StopReason::EndTurn,
        )
    }

    fn call(id: &str, name: &str, input: serde_json::Value) -> ModelResponse {
        reply(
            vec![ContentBlock::ToolUse {
                id: id.to_string(),
                name: name.to_string(),
                input,
            }],
            StopReason::ToolUse,
        )
    }

    fn runner<'a>(
        client: &'a ModelClient,
        root: &'a Path,
        config: &'a HarnessConfig,
    ) -> AgentRunner<'a> {
        AgentRunner {
            client,
            workspace_root: root,
            config,
            model: "m",
            max_tokens: 1000,
            max_steps: 4,
        }
    }

    struct Fixture {
        root: PathBuf,
        client: ModelClient,
        config: HarnessConfig,
        thread: AgentThread,
        events: Vec<AgentEvent>,
    }

    impl Fixture {
        fn new(responses: Vec<ModelResponse>) -> Self {
            Self {
                root: repo(),
                client: ModelClient::Scripted(ScriptedClient::new(responses)),
                config: HarnessConfig::default(),
                thread: AgentThread::new("t1".to_string(), "a".to_string(), "Fix a".to_string()),
                events: Vec::new(),
            }
        }

        async fn send(&mut self, text: &str) -> RunEnd {
            let runner = runner(&self.client, &self.root, &self.config);
            let events = &mut self.events;
            runner
                .send(&mut self.thread, text, &mut |e| events.push(e))
                .await
                .unwrap()
        }

        async fn resume(&mut self, decision: Decision) -> RunEnd {
            let runner = runner(&self.client, &self.root, &self.config);
            let events = &mut self.events;
            runner
                .resume(&mut self.thread, decision, &mut |e| events.push(e))
                .await
                .unwrap()
        }

        fn requests(&self) -> Vec<crate::llm::RecordedRequest> {
            match &self.client {
                ModelClient::Scripted(s) => s.requests(),
                _ => unreachable!(),
            }
        }
    }

    fn tool_results(message: &Message) -> Vec<(String, bool)> {
        message
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::ToolResult {
                    content, is_error, ..
                } => Some((content.clone(), *is_error)),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn tools_run_and_prompt_is_rebuilt_identically() {
        let mut f = Fixture::new(vec![
            call("c1", "read_file", json!({ "path": "a/f.txt" })),
            text("done"),
        ]);
        assert_eq!(f.send("read it").await, RunEnd::Done(StopReason::EndTurn));
        let requests = f.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].system, requests[1].system);
        assert!(requests[0].system.contains("Root rule."));
        assert!(requests[0].system.contains("ACTIVE SCOPE: `a`"));
        assert!(requests[0].system.contains("GOAL: Fix a"));
        assert!(!requests[0].system.contains("structured JSON"));
        assert_eq!(requests[0].tool_names.len(), 5);
        assert_eq!(f.thread.messages.len(), 4);
        assert_eq!(
            tool_results(&f.thread.messages[2]),
            [("     1\thello\n".to_string(), false)]
        );
        // The second request saw the first one's history unchanged (append-only).
        assert_eq!(requests[1].messages[..1], requests[0].messages[..]);
    }

    #[tokio::test]
    async fn out_of_scope_write_pauses_then_allow_once_runs_it() {
        let mut f = Fixture::new(vec![
            call(
                "c1",
                "write_file",
                json!({ "path": "b/new.txt", "content": "x" }),
            ),
            text("written"),
        ]);
        let end = f.send("write b").await;
        assert!(matches!(end, RunEnd::Paused(Approval::Write { .. })));
        assert!(!f.root.join("b/new.txt").exists());
        assert!(f.thread.pending.is_some());
        let err = runner(&f.client, &f.root, &f.config)
            .send(&mut f.thread.clone(), "again", &mut |_| {})
            .await
            .unwrap_err();
        assert!(matches!(err, AgentError::AwaitingApproval));

        assert_eq!(
            f.resume(Decision::AllowOnce).await,
            RunEnd::Done(StopReason::EndTurn)
        );
        assert_eq!(
            std::fs::read_to_string(f.root.join("b/new.txt")).unwrap(),
            "x"
        );
        assert_eq!(f.thread.scope, "a");
        assert!(f.thread.pending.is_none());
    }

    #[tokio::test]
    async fn allow_always_widens_scope_to_common_ancestor() {
        let mut f = Fixture::new(vec![
            call(
                "c1",
                "write_file",
                json!({ "path": "b/new.txt", "content": "x" }),
            ),
            text("ok"),
        ]);
        f.send("write b").await;
        f.resume(Decision::AllowAlways).await;
        assert_eq!(f.thread.scope, ".");
        assert!(f.events.contains(&AgentEvent::ScopeChanged {
            scope: ".".to_string()
        }));
    }

    #[tokio::test]
    async fn deny_returns_an_error_result_and_continues() {
        let mut f = Fixture::new(vec![
            call("c1", "run_command", json!({ "argv": ["touch", "a/x"] })),
            text("understood"),
        ]);
        f.send("touch").await;
        assert_eq!(
            f.resume(Decision::Deny).await,
            RunEnd::Done(StopReason::EndTurn)
        );
        assert!(!f.root.join("a/x").exists());
        assert_eq!(
            tool_results(&f.thread.messages[2]),
            [("denied by the user".to_string(), true)]
        );
    }

    #[tokio::test]
    async fn allow_always_command_is_remembered() {
        let argv = json!({ "argv": ["touch", "a/x"] });
        let mut f = Fixture::new(vec![
            call("c1", "run_command", argv.clone()),
            call("c2", "run_command", argv),
            text("ok"),
        ]);
        f.send("touch twice").await;
        assert_eq!(
            f.resume(Decision::AllowAlways).await,
            RunEnd::Done(StopReason::EndTurn)
        );
        assert!(f.root.join("a/x").exists());
    }

    #[tokio::test]
    async fn step_limit_stops_the_run() {
        let responses = (0..5)
            .map(|i| call(&format!("c{i}"), "list_dir", json!({ "path": "a" })))
            .collect();
        let mut f = Fixture::new(responses);
        assert_eq!(f.send("loop").await, RunEnd::StepLimit);
        assert_eq!(f.requests().len(), 4);
    }

    #[tokio::test]
    async fn max_tokens_with_tool_use_closes_the_calls() {
        let mut truncated = call("c1", "list_dir", json!({ "path": "a" }));
        truncated.stop = StopReason::MaxTokens;
        let mut f = Fixture::new(vec![truncated, text("ok")]);
        assert_eq!(f.send("go").await, RunEnd::Done(StopReason::MaxTokens));
        let results = tool_results(f.thread.messages.last().unwrap());
        assert_eq!(results.len(), 1);
        assert!(results[0].1);
        // The next user message joins that unsent turn instead of starting a new one.
        f.send("continue").await;
        assert_eq!(f.thread.messages[2].content.len(), 2);
    }

    #[tokio::test]
    async fn rule_change_adds_a_note_to_the_next_user_turn() {
        let mut f = Fixture::new(vec![text("one"), text("two")]);
        f.send("first").await;
        std::fs::write(f.root.join("AGENTS.md"), "Changed rule.\n").unwrap();
        f.send("second").await;
        let requests = f.requests();
        assert!(requests[1].system.contains("Changed rule."));
        let last_user = requests[1].messages.last().unwrap();
        assert!(
            matches!(&last_user.content[1], ContentBlock::Text { text } if text.contains("Rules changed"))
        );
    }

    #[test]
    fn common_ancestor_cases() {
        assert_eq!(AgentRunner::common_ancestor("a/b/c", "a/b/d"), "a/b");
        assert_eq!(AgentRunner::common_ancestor("a", "b"), ".");
        assert_eq!(AgentRunner::common_ancestor("a", "a/x"), "a");
        assert_eq!(AgentRunner::common_ancestor(".", "a"), ".");
    }
}
