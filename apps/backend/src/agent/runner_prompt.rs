//! The system prompt: the rules chain, the prompt wraps, the context receipt and the preview.

use super::*;

impl AgentRunner<'_> {
    /// Rebuilt before every model call: byte-identical while the rules are unchanged.
    /// When the AGENTS.md chain changed, a one-line note goes into the user turn about to
    /// be sent (never into a sent turn).
    /// Emits the context receipt and warns when the rules exceed their budget.
    pub(super) fn report_context(
        thread: &mut AgentThread,
        items: Vec<ContextItem>,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) {
        let rules: u64 = items.iter().filter(|i| i.rule).map(|i| i.tokens).sum();
        if rules > RULES_BUDGET_TOKENS {
            Self::emit(
                thread,
                on_event,
                AgentEvent::Notice {
                    text: format!(
                        "rules use about {rules} tokens, over the budget of {RULES_BUDGET_TOKENS}; they are re-sent every turn — shorten AGENTS.md / {META_FILE} rules"
                    ),
                },
            );
        }
        let total_tokens = items.iter().map(|i| i.tokens).sum();
        on_event(AgentEvent::Context {
            items,
            total_tokens,
        });
    }

    pub(crate) fn estimate_tokens(text: &str) -> u64 {
        (text.chars().count() as u64).div_ceil(4)
    }

    /// User prompts (user messages that start with text) with the configured prefix and
    /// suffix. Applied to every request in the same way, so the history and the prompt
    /// cache stay stable; the stored history keeps the plain text.
    pub(super) fn wrap_user_prompts(
        messages: &[crate::llm::Message],
        wrap: &PromptWrap,
    ) -> Vec<crate::llm::Message> {
        if wrap.user_prefix.is_empty() && wrap.user_suffix.is_empty() {
            return messages.to_vec();
        }
        messages
            .iter()
            .map(|m| {
                let mut m = m.clone();
                // Attached images come first; the wrap goes on the first block after them.
                let first_text = m
                    .content
                    .iter_mut()
                    .find(|b| !matches!(b, ContentBlock::Image(_)))
                    .and_then(|b| match b {
                        ContentBlock::Text { text } => Some(text),
                        _ => None,
                    });
                if m.role == crate::llm::Role::User
                    && let Some(text) = first_text
                {
                    *text = wrap.wrap_user(text);
                }
                m
            })
            .collect()
    }

    pub(super) fn system_prompt(
        &self,
        thread: &mut AgentThread,
        wrap: &PromptWrap,
    ) -> (String, Vec<ContextItem>) {
        Self::build_system(self.workspace_root, self.config, thread, wrap)
    }

    pub(super) fn build_system(
        workspace_root: &Path,
        config: &HarnessConfig,
        thread: &mut AgentThread,
        wrap: &PromptWrap,
    ) -> (String, Vec<ContextItem>) {
        let chain = ScopeHelpers::collect_agents_chain(workspace_root, &thread.scope);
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

        // (source, text, counts against the rules budget, a scope pack section)
        let mut parts: Vec<(String, String, bool, bool)> = Vec::new();
        if !wrap.system_prefix.is_empty() {
            parts.push((
                "system prefix".to_string(),
                wrap.system_prefix.clone(),
                true,
                false,
            ));
        }
        parts.push((
            "instructions".to_string(),
            format!(
                "You are Connor's coding agent, working in one scoped folder of this repository. Use the tools to read, edit, and verify. Keep changes small and finish with a short summary.\n\nACTIVE SCOPE: `{}`. You may read anywhere in the repo. Writes outside the scope and edits to `{META_FILE}` files pause for user approval. For a change in another component, prefer `request_change` over editing across the boundary. For a task with several steps, keep a todo list with the `todo` tool and update it as you go. Follow the verification steps in the AGENTS.md rules below.",
                thread.scope
            ),
            false,
            false,
        ));
        if thread.plan {
            parts.push((
                "plan mode".to_string(),
                PLAN_MODE_PROMPT.to_string(),
                false,
                false,
            ));
        }
        for rule in ConfigHelpers::rules() {
            if config.rules.contains(&rule.id) {
                parts.push((
                    format!("rule toggle: {}", rule.id),
                    format!("RULE: {}", rule.prompt),
                    true,
                    false,
                ));
            }
        }
        for (path, content, _) in &chain {
            parts.push((
                path.clone(),
                format!("## {path}\n{}", content.trim()),
                true,
                false,
            ));
        }
        if let Some(statements) =
            crate::spec::StatementPrompt::collect(workspace_root, &thread.scope)
        {
            parts.push(("component statements".to_string(), statements, true, false));
        }
        if thread
            .scope_pack
            .as_ref()
            .is_none_or(|pack| pack.scope != thread.scope)
        {
            thread.scope_pack = ScopePack::current(workspace_root, &thread.scope);
        }
        if let Some(pack) = &thread.scope_pack {
            for (source, text) in pack.parts() {
                parts.push((source, text, false, true));
            }
        }
        if !thread.goal.trim().is_empty() {
            parts.push((
                "goal".to_string(),
                format!("GOAL: {}", thread.goal.trim()),
                false,
                false,
            ));
        }
        if let Some(summary) = thread.summary.as_deref().filter(|s| !s.trim().is_empty()) {
            parts.push((
                "summary".to_string(),
                format!(
                    "EARLIER CONVERSATION (summary of compacted turns):\n{}",
                    summary.trim()
                ),
                false,
                false,
            ));
        }
        if !wrap.system_suffix.is_empty() {
            parts.push((
                "system suffix".to_string(),
                wrap.system_suffix.clone(),
                true,
                false,
            ));
        }
        let items = parts
            .iter()
            .map(|(source, text, rule, pack)| ContextItem {
                source: source.clone(),
                tokens: Self::estimate_tokens(text),
                rule: *rule,
                pack: *pack,
            })
            .collect();
        let prompt = parts
            .into_iter()
            .map(|(_, text, _, _)| text)
            .collect::<Vec<_>>()
            .join("\n\n");
        (prompt, items)
    }
}
