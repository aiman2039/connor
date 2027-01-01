//! History handoff when a thread moves to another provider or CLI instance (#544): the
//! next model gets a size-limited selection of the history (the summary, the newest
//! turns and the pinned context), not the raw history. The thread log keeps the full
//! transcript, and a notice in the thread says what was carried over.

use std::path::Path;

use crate::agent::thread::{AgentEvent, AgentThread};
use crate::agent::{AgentRunner, CliStates, RunLimits, ScopePack, StoreError, ThreadHeader};
use crate::llm::{ApiAccount, Message, Role};
use crate::text::{Clip, Limit, TextHelpers};

/// A move of a thread to another provider or instance.
struct HandoffInput<'a> {
    /// The provider before the move (`anthropic`, `cli:<id>`, …).
    from_provider: &'a str,
    /// `provider/model` before and after, for the notice.
    from: &'a str,
    to: &'a str,
    /// The provider after the move; `cli:<id>` gets the selection as text in the first
    /// prompt of a new agent session.
    to_provider: &'a str,
    /// Most tokens the selection may hold (see [`HandoffHelpers::budget`]).
    budget_tokens: u64,
}

pub struct HandoffHelpers;

impl HandoffHelpers {
    /// The handoff budget: half the target's context budget (the tokens at which a run
    /// compacts), so the system prompt, the tools and the next turns have the other half.
    fn budget(compact_at_tokens: u64) -> u64 {
        compact_at_tokens / 2
    }

    /// The handoff of a thread whose header moves from `from` to `to` (only the header
    /// changes; save `thread` after it). A move into a CLI instance from another provider
    /// also starts a new session record in `workspace_root`, so the agent does not resume
    /// an old session. Returns the notice (`None` = no handoff).
    pub fn switch(
        workspace_root: &Path,
        from: &ThreadHeader,
        to: &ThreadHeader,
        thread: &mut AgentThread,
    ) -> Result<Option<String>, StoreError> {
        if Self::same_conversation(&from.provider, &to.provider) {
            return Ok(None);
        }
        if let Some(instance) = CliStates::instance_of(&to.provider) {
            CliStates::new(workspace_root)
                .create(&to.id, instance)
                .map_err(|source| StoreError::Io {
                    path: format!("threads/{}.cli.json", to.id),
                    source,
                })?;
        }
        let label = |h: &ThreadHeader| format!("{}/{}", h.provider, h.model);
        Ok(Self::apply(
            thread,
            &HandoffInput {
                from_provider: &from.provider,
                from: &label(from),
                to: &label(to),
                to_provider: &to.provider,
                budget_tokens: Self::budget(RunLimits::DEFAULT_COMPACT_AT_TOKENS),
            },
        ))
    }

    /// The same provider, or the same API provider through another account (`openrouter`
    /// and `openrouter:work`): Connor sends the full history and the raw items replay, so
    /// nothing is handed over.
    fn same_conversation(from: &str, to: &str) -> bool {
        let provider = |p: &str| ApiAccount::parse(p).map(|a| a.provider);
        from == to || provider(from).is_some_and(|p| Some(p) == provider(to))
    }

    /// Hands the history over when the provider changes and the thread has history.
    /// Returns the notice text, which is also logged as a thread notice; `None` = no
    /// handoff (same provider, or nothing to carry).
    fn apply(thread: &mut AgentThread, input: &HandoffInput<'_>) -> Option<String> {
        if Self::same_conversation(input.from_provider, input.to_provider)
            || (thread.messages.is_empty() && thread.summary.is_none())
        {
            return None;
        }
        let notice = if CliStates::instance_of(input.to_provider).is_some() {
            Self::seed_session(thread, input.from, input.to, input.budget_tokens)
        } else {
            Self::select(thread, input)
        };
        thread.note(&AgentEvent::Notice {
            text: notice.clone(),
        });
        Some(notice)
    }

    /// An API model: the history goes over as it is when it fits the budget. Else the
    /// newest whole turns that fit half of it stay, and the summary (clipped to a
    /// quarter) gets the newest part of the older turns' plain transcript and the todo
    /// list. The unsent user message (pending `[context]` notes) always stays.
    fn select(thread: &mut AgentThread, input: &HandoffInput<'_>) -> String {
        let budget = input.budget_tokens;
        let summary_tokens = thread
            .summary
            .as_deref()
            .map_or(0, AgentRunner::estimate_tokens);
        let total = summary_tokens + Self::tokens(&thread.messages);
        let head = format!("Moved from {} to {}.", input.from, input.to);
        if total <= budget {
            return format!(
                "{head} The history goes over in full: {} messages, about {total} tokens (handoff budget {budget})",
                thread.messages.len()
            );
        }
        let body_end = Self::body_end(&thread.messages);
        let mut cut = body_end;
        for start in thread.turn_starts(body_end).into_iter().rev() {
            if Self::tokens(&thread.messages[start..body_end]) > budget / 2 {
                break;
            }
            cut = start;
        }
        let mut parts = Vec::new();
        if let Some(summary) = thread.summary.as_deref() {
            parts.push(Self::clip_head(summary, budget / 4));
        }
        let kept = thread.messages.len() - cut;
        let used = parts
            .iter()
            .map(|p| AgentRunner::estimate_tokens(p))
            .sum::<u64>()
            + Self::tokens(&thread.messages[cut..]);
        let older = thread.leading(cut);
        if !older.is_empty() {
            let transcript = AgentRunner::transcript(None, &older);
            let room = budget.saturating_sub(used);
            if room > 0 {
                parts.push(format!(
                    "[Earlier turns, handed over from {}: the newest part of their plain transcript; the thread log keeps all of it]\n{}",
                    input.from,
                    Self::clip_tail(&transcript, room)
                ));
            }
        }
        parts.extend(Self::todo_list(thread));
        thread.summary = Some(parts.join("\n\n")).filter(|s| !s.is_empty());
        thread.drop_leading(cut);
        thread.forget_cut_rules();
        thread.context_tokens = 0;
        let carried = thread
            .summary
            .as_deref()
            .map_or(0, AgentRunner::estimate_tokens)
            + Self::tokens(&thread.messages);
        format!(
            "{head} The history ({total} tokens) is over the handoff budget ({budget} tokens). Carried over: the summary, the newest {kept} of {} messages as they are, the newest part of the older turns as text, the todo list and the pending context, about {carried} tokens. The full transcript stays in the thread log",
            kept + cut
        )
    }

    /// A fork on an agent CLI: its new session's first prompt carries a size-limited
    /// handoff of the copied history (the fork's messages stay as they are).
    pub fn seed_cli_fork(thread: &mut AgentThread) -> Option<String> {
        if thread.messages.is_empty() && thread.summary.is_none() {
            return None;
        }
        Some(Self::seed_session(
            thread,
            "the thread it was forked from",
            "this fork",
            Self::budget(RunLimits::DEFAULT_COMPACT_AT_TOKENS),
        ))
    }

    /// A CLI instance: its new session's first prompt starts with the goal, the summary
    /// (clipped to a quarter of the budget), the newest part of the transcript, the todo
    /// list and the pending context. The thread's messages do not change.
    fn seed_session(thread: &mut AgentThread, from: &str, to: &str, budget: u64) -> String {
        let mut parts = vec![format!(
            "[handoff] This conversation moved here from {from}. Below is a size-limited selection of it; Connor's thread log keeps the full transcript. Continue from it."
        )];
        if !thread.goal.trim().is_empty() {
            parts.push(format!("Goal: {}", thread.goal.trim()));
        }
        if let Some(summary) = thread.summary.as_deref() {
            parts.push(format!(
                "Earlier conversation (summary):\n{}",
                Self::clip_head(summary, budget / 4)
            ));
        }
        parts.extend(Self::todo_list(thread));
        if let Some(context) = thread.pending_context() {
            parts.push(format!("Pinned context:\n{context}"));
        }
        parts.extend(Self::system_context(thread, budget / 4));
        let body = &thread.messages[..Self::body_end(&thread.messages)];
        if !body.is_empty() {
            let used = parts
                .iter()
                .map(|p| AgentRunner::estimate_tokens(p))
                .sum::<u64>();
            let room = budget.saturating_sub(used);
            parts.push(format!(
                "Conversation so far (newest last; the oldest part may be cut):\n{}",
                Self::clip_tail(&AgentRunner::transcript(None, body), room)
            ));
        }
        parts.push("[end of handoff] The user's next message follows.".to_string());
        let seed = parts.join("\n\n");
        let tokens = AgentRunner::estimate_tokens(&seed);
        thread.handoff_seed = Some(seed);
        format!(
            "Moved from {from} to {to}. The CLI instance starts a new session; its first prompt carries a handoff of about {tokens} tokens (budget {budget}): the goal, the summary, the newest part of the {} messages as text, the todo list, the pending context, and the scope context pack as it is. The full transcript stays in the thread log",
            body.len()
        )
    }

    /// The scope context pack sections the user left on, as the system prompt of an API model
    /// holds them (#728): a CLI instance has its own system prompt, so they go over as text,
    /// not summarised. The texts and files for every message go with its first message anyway
    /// (`acp::client::lasting`). Clipped to `tokens`; `None` when empty.
    fn system_context(thread: &AgentThread, tokens: u64) -> Option<String> {
        let off = &thread.prompt_parts.off;
        let parts: Vec<String> = thread
            .scope_pack
            .iter()
            .flat_map(ScopePack::parts)
            .filter(|(source, _)| !off.contains(source))
            .map(|(_, text)| text)
            .collect();
        (!parts.is_empty()).then(|| {
            format!(
                "Context the thread keeps in its system prompt (scope context pack):\n{}",
                Self::clip_head(&parts.join("\n\n"), tokens)
            )
        })
    }

    /// The todo list as text; `None` when empty.
    fn todo_list(thread: &AgentThread) -> Option<String> {
        (!thread.todos.is_empty()).then(|| {
            let items: Vec<String> = thread
                .todos
                .iter()
                .map(|t| format!("{} {}", t.status.mark(), t.text))
                .collect();
            format!("Todo list:\n{}", items.join("\n"))
        })
    }

    /// Estimated tokens of messages as sent (their content as JSON).
    fn tokens(messages: &[Message]) -> u64 {
        messages
            .iter()
            .map(|m| {
                AgentRunner::estimate_tokens(&serde_json::to_string(&m.content).unwrap_or_default())
            })
            .sum()
    }

    /// The end of the sent history: the trailing user message (pending context, or a
    /// prompt no model answered) is not part of it.
    fn body_end(messages: &[Message]) -> usize {
        match messages.last() {
            Some(last) if last.role == Role::User => messages.len() - 1,
            _ => messages.len(),
        }
    }

    /// The head of `text` within `tokens`.
    fn clip_head(text: &str, tokens: u64) -> String {
        TextHelpers::clip(Clip {
            text,
            limit: Limit::Chars(usize::try_from(tokens * 4).unwrap_or(usize::MAX)),
            mark: "\n[… cut for the handoff …]",
        })
    }

    /// The tail of `text` within `tokens`.
    fn clip_tail(text: &str, tokens: u64) -> String {
        let max = usize::try_from(tokens * 4).unwrap_or(usize::MAX);
        let chars = text.chars().count();
        if chars <= max {
            return text.to_string();
        }
        let tail: String = text.chars().skip(chars - max).collect();
        format!("[… older part cut for the handoff …]\n{tail}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{TodoItem, TodoStatus};
    use crate::llm::ContentBlock;
    use serde_json::json;

    fn text(t: &str) -> ContentBlock {
        ContentBlock::Text { text: t.into() }
    }

    fn msg(role: Role, content: Vec<ContentBlock>) -> Message {
        Message {
            role,
            content,
            raw: None,
        }
    }

    /// `turns` finished turns: a prompt, a tool call with a `size`-char result, a reply;
    /// then pending context.
    fn thread(turns: usize, size: usize) -> AgentThread {
        let mut t = AgentThread::new("t".into(), "a".into(), "ship it".into());
        t.summary = Some("earlier work".into());
        for i in 0..turns {
            t.messages
                .push(msg(Role::User, vec![text(&format!("prompt {i}"))]));
            t.messages.push(msg(
                Role::Assistant,
                vec![ContentBlock::ToolUse {
                    id: format!("c{i}"),
                    name: "read_file".into(),
                    input: json!({ "path": "a.rs" }),
                }],
            ));
            t.messages.push(msg(
                Role::User,
                vec![ContentBlock::ToolResult {
                    tool_use_id: format!("c{i}"),
                    content: "x".repeat(size),
                    is_error: false,
                }],
            ));
            t.messages
                .push(msg(Role::Assistant, vec![text(&format!("reply {i}"))]));
        }
        t.todos = vec![TodoItem {
            text: "write tests".into(),
            status: TodoStatus::Pending,
        }];
        t.add_context("pinned note");
        t
    }

    fn input(to_provider: &str, budget_tokens: u64) -> HandoffInput<'_> {
        HandoffInput {
            from_provider: "anthropic",
            from: "anthropic/claude",
            to: "openai/gpt",
            to_provider,
            budget_tokens,
        }
    }

    #[test]
    fn the_same_provider_hands_nothing_over() {
        let mut t = thread(2, 10);
        let before = t.messages.clone();
        assert_eq!(HandoffHelpers::apply(&mut t, &input("anthropic", 10)), None);
        // Another account of the same API provider keeps the history as it is.
        assert_eq!(
            HandoffHelpers::apply(&mut t, &input("anthropic:work", 10)),
            None
        );
        assert_eq!(t.messages, before);
        assert!(t.notices.is_empty());
    }

    #[test]
    fn a_history_within_the_budget_goes_over_in_full() {
        let mut t = thread(2, 10);
        let before = t.messages.clone();
        let notice = HandoffHelpers::apply(&mut t, &input("openai", 100_000)).unwrap();
        assert!(notice.contains("in full"), "{notice}");
        assert_eq!(t.messages, before);
        assert_eq!(t.summary.as_deref(), Some("earlier work"));
        assert_eq!(t.notices.len(), 1);
    }

    #[test]
    fn a_long_history_keeps_the_newest_turns_and_summarizes_the_rest() {
        let mut t = thread(6, 3_500);
        let notice = HandoffHelpers::apply(&mut t, &input("openai", 4_000)).unwrap();
        assert!(notice.contains("over the handoff budget"), "{notice}");
        // Each turn is about 900 tokens: two fit half the budget.
        assert_eq!(t.compacted_messages, 16);
        assert_eq!(t.messages.len(), 9);
        assert!(
            matches!(&t.messages[0].content[0], ContentBlock::Text { text } if text == "prompt 4")
        );
        assert_eq!(t.pending_context().as_deref(), Some("pinned note"));
        let summary = t.summary.clone().unwrap();
        assert!(summary.starts_with("earlier work"), "{summary}");
        assert!(summary.contains("[Earlier turns, handed over from anthropic/claude"));
        assert!(summary.contains("reply 3"));
        assert!(summary.contains("[ ] write tests"));
        let carried = AgentRunner::estimate_tokens(&summary) + HandoffHelpers::tokens(&t.messages);
        assert!(carried <= 4_100, "{carried}");
        assert_eq!(t.notices.len(), 1);
    }

    #[test]
    fn a_cli_instance_gets_a_seed_and_the_messages_stay() {
        let mut t = thread(3, 10);
        let before = t.messages.clone();
        let notice = HandoffHelpers::apply(&mut t, &input("cli:claude", 100_000)).unwrap();
        assert!(notice.contains("new session"), "{notice}");
        assert_eq!(t.messages, before);
        let seed = t.handoff_seed.clone().unwrap();
        for part in [
            "[handoff]",
            "Goal: ship it",
            "earlier work",
            "[ ] write tests",
            "Pinned context:\npinned note",
            "User: prompt 2",
            "Assistant: reply 2",
        ] {
            assert!(seed.contains(part), "{part} missing in {seed}");
        }
    }

    #[test]
    fn a_cli_seed_carries_the_pack_sections_left_on() {
        let mut t = thread(1, 10);
        t.scope_pack = Some(ScopePack {
            scope: "a".into(),
            component: "a".into(),
            sections: vec![
                ("about".into(), "PACK_HEADER".into()),
                ("findings".into(), "PACK_FINDINGS".into()),
            ],
            inputs: String::new(),
        });
        t.prompt_parts.off.insert("pack: findings".into());
        t.prompt_parts.pins.push(crate::agent::PinnedFile {
            path: "a/n.txt".into(),
            text: "PIN_TEXT".into(),
        });
        HandoffHelpers::apply(&mut t, &input("cli:claude", 100_000)).unwrap();
        let seed = t.handoff_seed.clone().unwrap();
        // The pin goes with the first message to every agent CLI.
        assert!(
            seed.contains("PACK_HEADER") && !seed.contains("PIN_TEXT"),
            "{seed}"
        );
        assert!(
            !seed.contains("PACK_FINDINGS"),
            "a section turned off stays out"
        );
    }

    #[test]
    fn a_cli_seed_keeps_the_newest_part_within_the_budget() {
        let mut t = thread(8, 4_000);
        HandoffHelpers::apply(&mut t, &input("cli:claude", 2_000)).unwrap();
        let seed = t.handoff_seed.clone().unwrap();
        assert!(seed.contains("reply 7"));
        assert!(!seed.contains("prompt 0"));
        assert!(AgentRunner::estimate_tokens(&seed) <= 2_100);
    }
}
