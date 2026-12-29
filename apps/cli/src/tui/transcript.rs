//! The transcript view state and the reducers that fill it from saved messages and
//! live [`AgentEvent`]s.

use connor_backend::agent::{
    AgentEvent, AgentThread, AttachmentHelpers, CommandRun, Decision, DisplayHelpers, DisplayItem,
};
use connor_backend::llm::{ContentBlock, ImageRef, ModelSpeed, Provider, Role, StopReason, Usage};

/// Where a tool call is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolStatus {
    Running,
    /// Paused for a permission decision.
    Waiting,
    Ok,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolEntry {
    pub id: String,
    pub name: String,
    /// The input as one line of JSON.
    pub input: String,
    pub status: ToolStatus,
    pub result: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    User(String),
    Assistant(String),
    Tool(ToolEntry),
    Notice(String),
}

/// The thread's tokens, as `/status` shows them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TokenUse {
    /// Every model call of the thread, summed.
    pub usage: Usage,
    /// Tokens the last model call used (input incl. cache + output).
    pub context: u64,
    /// The timed model calls, for the average tokens per second.
    pub speed: ModelSpeed,
}

impl TokenUse {
    /// What the thread log holds.
    pub fn of(thread: &AgentThread) -> Self {
        Self {
            usage: thread.usage,
            context: thread.context_tokens,
            speed: thread.speed,
        }
    }
}

#[derive(Debug, Default)]
pub struct Transcript {
    pub entries: Vec<Entry>,
    /// Ctrl+O: every step with its full output.
    pub show_output: bool,
    /// Lines scrolled up from the bottom.
    pub scroll: usize,
    pub tokens: TokenUse,
    /// The provider of the thread, which decides how its cached tokens are counted.
    pub provider: Option<Provider>,
    /// Set by a `ScopeChanged` event.
    pub scope: Option<String>,
    /// The reply of the model call in progress, as it streams. Shown under the entries;
    /// the full message replaces it.
    pub live: LiveReply,
}

/// The text and reasoning of a model call that streams, so far.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveReply {
    pub text: String,
    pub reasoning: String,
    /// What the child of a running `delegate` call does now, or what a lead's
    /// `wait_threads` call waits on, as one status line.
    pub child: Option<String>,
    /// The `wait_threads` call the status line is for: its result ends the line.
    pub waiting: Option<String>,
}

impl LiveReply {
    fn clear(&mut self) {
        self.text.clear();
        self.reasoning.clear();
        self.child = None;
        self.waiting = None;
    }
}

impl Transcript {
    /// The view of a saved thread, as the live run showed it: text, tool calls with their
    /// results, `!cmd` runs, attached files, logged notices, and the token use.
    pub fn from_thread(thread: &AgentThread) -> Self {
        let mut transcript = Self {
            tokens: TokenUse::of(thread),
            ..Self::default()
        };
        for item in DisplayHelpers::items(thread) {
            match item {
                DisplayItem::Block { role, block, .. } => transcript.apply_block(role, block),
                DisplayItem::Command(run) => transcript.command(&run),
                DisplayItem::Attached(summary) => transcript.notice(summary),
                DisplayItem::Context(text) => transcript.notice(Self::context_line(text)),
                DisplayItem::Event(event) => transcript.apply(event),
            }
        }
        transcript
    }

    /// A `!cmd`: the line the user typed and its `run_command` result.
    fn command(&mut self, run: &CommandRun<'_>) {
        self.push(Entry::User(format!("! {}", run.command)));
        self.push(Entry::Tool(ToolEntry {
            id: run.id.clone(),
            name: "run_command".to_string(),
            input: run.input().to_string(),
            status: if run.is_error {
                ToolStatus::Failed
            } else {
                ToolStatus::Ok
            },
            result: Some(run.output.to_string()),
        }));
    }

    /// `context: <first line>` for a `[context] …` note sent with a message.
    fn context_line(text: &str) -> String {
        let first = text.lines().next().unwrap_or_default();
        let more = if text.lines().nth(1).is_some() {
            " …"
        } else {
            ""
        };
        format!("context: {first}{more}")
    }

    fn apply_block(&mut self, role: Role, block: &ContentBlock) {
        match (role, block) {
            (Role::User, ContentBlock::Text { text }) => self.push(Entry::User(text.clone())),
            (_, ContentBlock::Text { text }) => self.push(Entry::Assistant(text.clone())),
            (_, ContentBlock::ToolUse { id, name, input }) => self.push(Entry::Tool(ToolEntry {
                id: id.clone(),
                name: name.clone(),
                input: input.to_string(),
                status: ToolStatus::Running,
                result: None,
            })),
            (
                _,
                ContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                },
            ) => self.finish_tool(tool_use_id, content, *is_error),
            (_, ContentBlock::Image(image)) => self.push(Entry::User(Self::image_line(image))),
        }
    }

    /// `[image: shot.png (12 KB)]`: what the transcript shows for an attached image.
    pub fn image_line(image: &ImageRef) -> String {
        let name = image.name.as_deref().unwrap_or(&image.sha256);
        format!(
            "[image: {name} ({})]",
            AttachmentHelpers::human_size(image.bytes)
        )
    }

    /// Applies one live event of a run.
    pub fn apply(&mut self, event: &AgentEvent) {
        match event {
            AgentEvent::MessageDelta { text } => {
                self.live.text.push_str(text);
                return;
            }
            AgentEvent::ReasoningDelta { text } => {
                self.live.reasoning.push_str(text);
                return;
            }
            AgentEvent::DelegateProgress {
                child_thread,
                component,
                progress,
                ..
            } => {
                self.live.child = Some(format!(
                    "delegated `{component}` (thread {child_thread}): {}",
                    progress.label()
                ));
                return;
            }
            // A lead's `wait_threads` (#657): one live status line until its result.
            AgentEvent::ThreadsWaiting {
                tool_call_id,
                threads,
            } => {
                self.live.child = Some(Self::waiting_line(*threads));
                self.live.waiting = Some(tool_call_id.clone());
                return;
            }
            AgentEvent::ToolResult { id, .. } if self.live.waiting.as_ref() == Some(id) => {
                self.live.child = None;
                self.live.waiting = None;
            }
            // Started, paused, done or failed: the notice line says it.
            AgentEvent::Delegated { .. } => self.live.child = None,
            // The full reply, a tool call, the end of the model call (a phase change) or a
            // stream that starts again: the pieces shown so far go.
            AgentEvent::Message { .. }
            | AgentEvent::ToolCall { .. }
            | AgentEvent::StreamReset
            | AgentEvent::Phase(_) => self.live.clear(),
            _ => {}
        }
        match event {
            AgentEvent::Message { text } => self.push(Entry::Assistant(text.clone())),
            AgentEvent::UserMessage { text } => self.push(Entry::User(text.clone())),
            AgentEvent::ToolCall { id, name, input } => self.push(Entry::Tool(ToolEntry {
                id: id.clone(),
                name: name.clone(),
                input: input.to_string(),
                status: ToolStatus::Running,
                result: None,
            })),
            AgentEvent::ToolResult {
                id,
                content,
                is_error,
            } => self.finish_tool(id, content, *is_error),
            AgentEvent::PermissionRequest { tool_call_id, .. } => {
                if let Some(tool) = self.tool_mut(tool_call_id) {
                    tool.status = ToolStatus::Waiting;
                }
            }
            AgentEvent::Delegated {
                child_thread,
                component,
                status,
                ..
            } => self.notice(format!(
                "delegated to `{component}` (thread {child_thread}) {}",
                status.label()
            )),
            AgentEvent::ScopeChanged { scope } => {
                self.scope = Some(scope.clone());
                self.notice(format!("scope widened to `{scope}`"));
            }
            AgentEvent::Compacted {
                removed_messages,
                tokens_before,
                tokens_after,
                ..
            } => self.notice(format!(
                "compacted: ~{tokens_before} → ~{tokens_after} tokens ({removed_messages} older message(s); /summary shows it)"
            )),
            AgentEvent::Pruned {
                results,
                chars_before,
                chars_after,
            } => self.notice(format!(
                "pruned {results} old tool result(s) ({chars_before} → {chars_after} chars)"
            )),
            AgentEvent::Hook {
                event,
                command,
                outcome,
                text,
            } => self.notice(format!(
                "{} hook `{command}` {outcome}{}",
                event.as_str(),
                text.as_deref()
                    .map_or_default(|t| format!(": {t}"))
            )),
            AgentEvent::Notice { text } => self.notice(text.clone()),
            AgentEvent::Check { run } => self.notice(if run.ok {
                format!("check `{}` ({}) passed", run.command, run.component)
            } else {
                format!(
                    "check `{}` ({}) failed; the model sees it next turn: {}",
                    run.command, run.component, run.output
                )
            }),
            AgentEvent::Usage { usage, millis } => {
                self.tokens.speed.add(usage.output_tokens, *millis);
                Self::add_usage(&mut self.tokens.usage, usage);
                // As the runner counts it (`/status` shows the same).
                self.tokens.context = usage.all_input(self.provider) + usage.output_tokens;
            }
            AgentEvent::Done { stop } => match stop {
                StopReason::EndTurn | StopReason::ToolUse => {}
                StopReason::MaxTokens => self.notice("stopped: output token limit".to_string()),
                StopReason::Refusal(why) => self.notice(format!("declined: {why}")),
            },
            AgentEvent::StepLimit { steps } => self.notice(format!(
                "stopped after {steps} model calls; send a message to continue"
            )),
            AgentEvent::Proposal { proposal } => self.notice(match proposal {
                Some(proposal) => proposal.lines().join("\n"),
                None => "plan cleared".to_string(),
            }),
            // Shown as the step line above the message (the controller keeps it); the
            // context receipt is in the context view (`/context`); the run phase is not shown.
            AgentEvent::Todo { .. }
            | AgentEvent::Context { .. }
            | AgentEvent::MessageDelta { .. }
            | AgentEvent::ReasoningDelta { .. }
            | AgentEvent::DelegateProgress { .. }
            | AgentEvent::ThreadsWaiting { .. }
            // The activity line says it.
            | AgentEvent::Background { .. }
            | AgentEvent::StreamReset
            | AgentEvent::Phase(_) => {}
        }
    }

    /// The status line of a lead's `wait_threads` call.
    fn waiting_line(threads: usize) -> String {
        let s = if threads == 1 { "" } else { "s" };
        format!("waiting on {threads} thread{s}")
    }

    pub fn push(&mut self, entry: Entry) {
        self.entries.push(entry);
        self.scroll = 0;
    }

    pub fn notice(&mut self, text: String) {
        self.push(Entry::Notice(text));
    }

    /// `/clear`: empties the view only. The thread and its history stay as they are;
    /// opening the thread again shows all of it.
    pub fn clear_view(&mut self) {
        self.entries.clear();
        self.scroll = 0;
        self.notice("view cleared; the history is kept (open the thread again to see it)".into());
    }

    /// The user answered the request: an allowed call runs now. A denied one ends with its
    /// result.
    pub fn decided(&mut self, decision: Decision) {
        if decision == Decision::Deny {
            return;
        }
        for entry in &mut self.entries {
            if let Entry::Tool(tool) = entry
                && tool.status == ToolStatus::Waiting
            {
                tool.status = ToolStatus::Running;
            }
        }
    }

    fn finish_tool(&mut self, id: &str, content: &str, is_error: bool) {
        match self.tool_mut(id) {
            Some(tool) => {
                tool.status = if is_error {
                    ToolStatus::Failed
                } else {
                    ToolStatus::Ok
                };
                tool.result = Some(content.to_string());
            }
            None => self.notice(format!("result of an unknown tool call: {content}")),
        }
    }

    fn tool_mut(&mut self, id: &str) -> Option<&mut ToolEntry> {
        self.entries.iter_mut().rev().find_map(|e| match e {
            Entry::Tool(tool) if tool.id == id => Some(tool),
            _ => None,
        })
    }

    fn add_usage(total: &mut Usage, usage: &Usage) {
        total.input_tokens += usage.input_tokens;
        total.output_tokens += usage.output_tokens;
        total.cache_read_tokens += usage.cache_read_tokens;
        total.cache_write_tokens += usage.cache_write_tokens;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use connor_backend::agent::Approval;
    use connor_backend::llm::Message;
    use serde_json::json;

    fn tool_at(t: &Transcript, i: usize) -> &ToolEntry {
        match t.entries.get(i) {
            Some(Entry::Tool(tool)) => tool,
            other => unreachable!("tool entry expected, got {other:?}"),
        }
    }

    fn tool_call(id: &str) -> AgentEvent {
        AgentEvent::ToolCall {
            id: id.into(),
            name: "write_file".into(),
            input: json!({ "path": "b/x.txt" }),
        }
    }

    #[test]
    fn a_lead_wait_is_one_live_status_line_until_its_result() {
        let mut t = Transcript::default();
        t.apply(&tool_call("w1"));
        t.apply(&tool_call("r1"));
        let entries = t.entries.len();
        t.apply(&AgentEvent::ThreadsWaiting {
            tool_call_id: "w1".into(),
            threads: 3,
        });
        assert_eq!(t.live.child.as_deref(), Some("waiting on 3 threads"));
        assert_eq!(t.entries.len(), entries);
        // Another call's result keeps the line; the wait's result ends it.
        let result = |id: &str| AgentEvent::ToolResult {
            id: id.into(),
            content: "ok".into(),
            is_error: false,
        };
        t.apply(&result("r1"));
        assert_eq!(t.live.child.as_deref(), Some("waiting on 3 threads"));
        t.apply(&result("w1"));
        assert_eq!(t.live.child, None);
        t.apply(&AgentEvent::ThreadsWaiting {
            tool_call_id: "w2".into(),
            threads: 1,
        });
        assert_eq!(t.live.child.as_deref(), Some("waiting on 1 thread"));
    }

    #[test]
    fn events_update_tool_status_and_tokens() {
        let mut t = Transcript::default();
        t.apply(&AgentEvent::Message { text: "hi".into() });
        t.apply(&tool_call("c1"));
        t.apply(&AgentEvent::PermissionRequest {
            tool_call_id: "c1".into(),
            approval: Approval::Command {
                argv: vec!["ls".into()],
            },
            child_thread: None,
        });
        let tool = tool_at(&t, 1);
        assert_eq!(tool.status, ToolStatus::Waiting);
        t.decided(Decision::Deny);
        assert_eq!(t.tool_mut("c1").unwrap().status, ToolStatus::Waiting);
        t.decided(Decision::AllowOnce);
        assert_eq!(t.tool_mut("c1").unwrap().status, ToolStatus::Running);
        t.apply(&AgentEvent::ToolResult {
            id: "c1".into(),
            content: "denied".into(),
            is_error: true,
        });
        t.apply(&AgentEvent::Usage {
            usage: Usage {
                input_tokens: 10,
                output_tokens: 2,
                ..Usage::default()
            },
            millis: 500,
        });
        t.apply(&AgentEvent::Usage {
            usage: Usage {
                input_tokens: 5,
                ..Usage::default()
            },
            millis: 500,
        });
        t.apply(&AgentEvent::Context {
            items: Vec::new(),
            total_tokens: 99,
        });
        t.apply(&AgentEvent::StepLimit { steps: 3 });

        // A streamed reply is shown as it grows and is replaced by the full message.
        let entries = t.entries.len();
        t.apply(&AgentEvent::ReasoningDelta {
            text: "think".into(),
        });
        t.apply(&AgentEvent::MessageDelta { text: "He".into() });
        t.apply(&AgentEvent::MessageDelta { text: "llo".into() });
        assert_eq!(t.live.text, "Hello");
        assert_eq!(t.live.reasoning, "think");
        assert_eq!(t.entries.len(), entries);
        t.apply(&AgentEvent::StreamReset);
        assert_eq!(t.live, LiveReply::default());
        t.apply(&AgentEvent::MessageDelta {
            text: "Hello".into(),
        });
        t.apply(&AgentEvent::Message {
            text: "Hello".into(),
        });
        assert_eq!(t.live, LiveReply::default());
        assert_eq!(t.entries.last(), Some(&Entry::Assistant("Hello".into())));

        // A delegated child's progress is one live status line, not an entry.
        let entries = t.entries.len();
        let progress = |steps: usize, tool: Option<&str>| AgentEvent::DelegateProgress {
            tool_call_id: "d1".into(),
            child_thread: "c9".into(),
            component: "a/c".into(),
            progress: connor_backend::agent::ChildProgress {
                steps,
                phase: connor_backend::agent::RunPhase::RunningTools,
                tool: tool.map(str::to_string),
                todos_done: 1,
                todos_total: 3,
            },
        };
        t.apply(&progress(1, None));
        t.apply(&progress(2, Some("read_file")));
        assert_eq!(
            t.live.child.as_deref(),
            Some("delegated `a/c` (thread c9): step 2 · read_file · todo 1/3")
        );
        assert_eq!(t.entries.len(), entries);
        t.apply(&AgentEvent::Delegated {
            tool_call_id: "d1".into(),
            child_thread: "c9".into(),
            component: "a/c".into(),
            status: connor_backend::agent::DelegationStatus::Done,
        });
        assert_eq!(t.live.child, None);
        assert_eq!(t.entries.len(), entries + 1);

        let tool = tool_at(&t, 1);
        assert_eq!(
            (tool.status, tool.result.as_deref()),
            (ToolStatus::Failed, Some("denied"))
        );
        assert_eq!(t.tokens.usage.input_tokens, 15);
        // The last call's tokens, as `/status` counts them; not the context receipt.
        assert_eq!(t.tokens.context, 5);
        // 2 output tokens in two calls of 0.5 s.
        assert_eq!(t.tokens.speed.per_second(), Some(2.0));
        assert!(matches!(&t.entries[2], Entry::Notice(n) if n.contains("after 3 model calls")));
    }

    #[test]
    fn cached_tokens_count_once_in_the_context() {
        for (provider, context) in [
            (Some(Provider::OpenRouter), 120),
            (Some(Provider::OpenAi), 120),
            (Some(Provider::Anthropic), 200),
        ] {
            let mut t = Transcript {
                provider,
                ..Transcript::default()
            };
            t.apply(&AgentEvent::Usage {
                usage: Usage {
                    input_tokens: 100,
                    output_tokens: 20,
                    cache_read_tokens: 80,
                    cache_write_tokens: 0,
                },
                millis: 500,
            });
            assert_eq!(t.tokens.context, context, "{provider:?}");
        }
    }

    #[test]
    fn saved_history_pairs_calls_with_results() {
        let msg = |role, content| Message {
            role,
            content,
            raw: None,
        };
        let messages = [
            msg(
                Role::User,
                vec![ContentBlock::Text {
                    text: "do it".into(),
                }],
            ),
            msg(
                Role::Assistant,
                vec![ContentBlock::ToolUse {
                    id: "1".into(),
                    name: "read_file".into(),
                    input: json!({}),
                }],
            ),
            msg(
                Role::User,
                vec![ContentBlock::ToolResult {
                    tool_use_id: "1".into(),
                    content: "body".into(),
                    is_error: false,
                }],
            ),
            msg(
                Role::Assistant,
                vec![ContentBlock::Text {
                    text: "done".into(),
                }],
            ),
        ];
        let mut thread = AgentThread::new("t".into(), ".".into(), String::new());
        thread.messages = messages.to_vec();
        let t = Transcript::from_thread(&thread);
        assert_eq!(t.entries.len(), 3);
        assert_eq!(t.entries[0], Entry::User("do it".into()));
        assert_eq!(t.entries[2], Entry::Assistant("done".into()));
        let tool = tool_at(&t, 1);
        assert_eq!(tool.status, ToolStatus::Ok);
    }
}
