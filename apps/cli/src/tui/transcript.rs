//! The transcript view state and the reducers that fill it from saved messages and
//! live [`AgentEvent`]s.

use connor_backend::agent::{
    AgentEvent, AgentThread, AttachmentHelpers, CommandRun, Decision, DisplayHelpers, DisplayItem,
    PlanProposal,
};
use connor_backend::llm::{ContentBlock, ImageRef, ModelSpeed, Provider, Role, StopReason, Usage};

use super::view::laid::Laid;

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
    Plan(PlanEntry),
}

/// The agent's plan, as short steps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanEntry {
    pub plan: PlanProposal,
    /// With the files of each step and how to verify.
    pub details: bool,
}

/// How much of the agent's steps the conversation shows (`Ctrl+O`, the setting `steps`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StepView {
    /// The steps between two replies are one line; edits have their own.
    #[default]
    Short,
    /// One line each.
    Each,
    /// Each with its full output.
    Full,
}

impl StepView {
    /// The value of the setting; an unknown one counts as unset.
    pub fn parse(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some("each") => Self::Each,
            Some("full") => Self::Full,
            _ => Self::Short,
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Short => Self::Each,
            Self::Each => Self::Full,
            Self::Full => Self::Short,
        }
    }

    /// What `Ctrl+O` says in the footer.
    pub fn says(self) -> &'static str {
        match self {
            Self::Short => "Steps: in short",
            Self::Each => "Steps: one line each",
            Self::Full => "Steps: with their full output",
        }
    }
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
    /// Ctrl+O: how much of each step shows.
    pub steps: StepView,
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
    /// The layout of its texts from the last draw.
    pub laid: Laid,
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
                "compacted: ~{tokens_before} → ~{tokens_after} tokens ({removed_messages} older message(s); /context summary shows it)"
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
                StopReason::MaxTokens => self.notice("stopped: the model's output limit".to_string()),
                StopReason::ContextFull => self.notice("stopped: the model's context window is full".to_string()),
                StopReason::Refusal(why) => self.notice(format!("declined: {why}")),
            },
            AgentEvent::StepLimit { steps } => self.notice(format!(
                "stopped after {steps} model calls; send a message to continue"
            )),
            AgentEvent::Proposal { proposal } => match proposal {
                Some(plan) => self.push(Entry::Plan(PlanEntry {
                    plan: plan.clone(),
                    details: false,
                })),
                None => self.notice("plan cleared".to_string()),
            },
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

    /// `/clear`: empties the view after the context was cleared. The thread log keeps the
    /// old messages.
    pub fn clear_view(&mut self) {
        self.entries.clear();
        self.scroll = 0;
        self.notice("context cleared; the thread log keeps the old messages".into());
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
#[path = "transcript_test.rs"]
mod tests;
