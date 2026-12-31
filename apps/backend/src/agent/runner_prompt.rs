//! The system prompt: the rules chain, the prompt wraps, the context receipt and the preview.

use super::*;
use crate::agent::threads::turn::TurnHelpers;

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
        let rules: u64 = items
            .iter()
            .filter(|i| i.rule && !i.off)
            .map(|i| i.tokens)
            .sum();
        let budget = Self::rules_budget_tokens();
        if rules > budget {
            Self::emit(
                thread,
                on_event,
                AgentEvent::Notice {
                    text: format!(
                        "rules use about {rules} tokens, over the budget of {budget}; they are re-sent every turn — shorten AGENTS.md / {META_FILE} rules (or raise rules.budgetTokens)"
                    ),
                },
            );
        }
        let total_tokens = Self::sent_tokens(&items);
        on_event(AgentEvent::Context {
            items,
            total_tokens,
        });
    }

    /// Tokens the rule files may use before the warning: `rules.budgetTokens`
    /// (`CONNOR_RULES_BUDGET_TOKENS`), else the built-in default.
    fn rules_budget_tokens() -> u64 {
        crate::config::LayeredSettings::var("CONNOR_RULES_BUDGET_TOKENS")
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(DEFAULT_RULES_BUDGET_TOKENS)
    }

    /// Tokens of the parts sent (not turned off).
    pub(crate) fn sent_tokens(items: &[ContextItem]) -> u64 {
        items.iter().filter(|i| !i.off).map(|i| i.tokens).sum()
    }

    pub(crate) fn estimate_tokens(text: &str) -> u64 {
        (text.chars().count() as u64).div_ceil(4)
    }

    /// User prompts (user messages that start with text, and the user's texts after tool
    /// results: a message sent during the run, or after a cancel) with the configured prefix and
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
                if matches!(m.content.first(), Some(ContentBlock::ToolResult { .. })) {
                    for block in &mut m.content {
                        if let ContentBlock::Text { text } = block
                            && !TurnHelpers::is_note(text)
                        {
                            *text = wrap.wrap_user(text);
                        }
                    }
                    return m;
                }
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
    ) -> (String, Vec<ContextItem>, Vec<(String, usize)>) {
        let (items, texts) = Self::system_parts(self.workspace_root, thread, wrap);
        let sections = items
            .iter()
            .zip(&texts)
            .filter(|(item, _)| !item.off)
            .map(|(item, text)| (item.source.clone(), text.len()))
            .collect();
        (Self::join_system(&items, texts), items, sections)
    }

    pub(crate) fn build_system(
        workspace_root: &Path,
        thread: &mut AgentThread,
        wrap: &PromptWrap,
    ) -> (String, Vec<ContextItem>) {
        let (items, texts) = Self::system_parts(workspace_root, thread, wrap);
        (Self::join_system(&items, texts), items)
    }

    fn join_system(items: &[ContextItem], texts: Vec<String>) -> String {
        texts
            .into_iter()
            .zip(items)
            .filter(|(_, item)| !item.off)
            .map(|(text, _)| text)
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// Every part of the system prompt with its text, the ones turned off too.
    pub(super) fn system_parts(
        workspace_root: &Path,
        thread: &mut AgentThread,
        wrap: &PromptWrap,
    ) -> (Vec<ContextItem>, Vec<String>) {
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

        let mut parts: Vec<Part> = Vec::new();
        if !wrap.system_prefix.is_empty() {
            parts.push(Part::rule("system prefix", wrap.system_prefix.clone()));
        }
        parts.push(Part::plain(
            "instructions",
            format!(
                "You are Connor's coding agent, working in one scoped folder of this repository. Use the tools to read, edit, and verify. Keep changes small and finish with a short summary.\n\nACTIVE SCOPE: `{}`. You may read anywhere in the repo. Writes outside the scope and edits to `{META_FILE}` files pause for user approval. For a change in another component, prefer `request_change` over editing across the boundary. For a task with several steps, keep a todo list with the `todo` tool and update it as you go. Follow the verification steps in the AGENTS.md rules below.",
                thread.scope
            ),
        ));
        if thread.plan {
            let mut text = PLAN_MODE_PROMPT.to_string();
            if thread.plan_locked {
                text = format!("{text} {PLAN_LOCKED_PROMPT}");
            }
            parts.push(Part::plain("plan mode", text));
        }
        for (path, content, _) in &chain {
            parts.push(Part::rule(path, format!("## {path}\n{}", content.trim())));
        }
        if let Some(memory) = crate::agent::MemoryHelpers::read(workspace_root) {
            parts.push(Part::plain(
                crate::agent::MEMORY_FILE,
                format!("## {}\n{}", crate::agent::MEMORY_FILE, memory.trim()),
            ));
        }
        if let Some(statements) =
            crate::spec::StatementPrompt::collect(workspace_root, &thread.scope)
        {
            parts.push(Part::rule("component statements", statements));
        }
        if let Some(note) = Self::refresh_pack(workspace_root, thread) {
            thread.push_user_blocks(vec![ContentBlock::Text { text: note }]);
        }
        if let Some(pack) = &thread.scope_pack {
            for (source, text) in pack.parts() {
                parts.push(Part {
                    pack: true,
                    ..Part::plain(&source, text)
                });
            }
        }
        for lasting in thread.prompt_parts.lasting(workspace_root, &wrap.files) {
            if let Ok(text) = lasting.text {
                parts.push(Part {
                    pin: true,
                    ..Part::plain(&lasting.source, text)
                });
            }
        }
        if !thread.goal.trim().is_empty() {
            parts.push(Part::plain("goal", format!("GOAL: {}", thread.goal.trim())));
        }
        if let Some(summary) = thread.summary.as_deref().filter(|s| !s.trim().is_empty()) {
            parts.push(Part::plain(
                "summary",
                format!(
                    "EARLIER CONVERSATION (summary of compacted turns):\n{}",
                    summary.trim()
                ),
            ));
        }
        if !wrap.system_suffix.is_empty() {
            parts.push(Part::rule("system suffix", wrap.system_suffix.clone()));
        }
        let items: Vec<ContextItem> = parts
            .iter()
            .map(|part| {
                let mut item = ContextItem {
                    source: part.source.clone(),
                    tokens: Self::estimate_tokens(&part.text),
                    rule: part.rule,
                    pack: part.pack,
                    pin: part.pin,
                    off: false,
                };
                item.off = PromptParts::toggleable(&item)
                    && thread.prompt_parts.off.contains(&item.source);
                item
            })
            .collect();
        (items, parts.into_iter().map(|part| part.text).collect())
    }

    /// The prefix and suffix around each user message, as parts the user can turn off.
    pub(super) fn message_parts(
        thread: &AgentThread,
        wrap: &PromptWrap,
    ) -> Vec<(ContextItem, String)> {
        [
            (MESSAGE_PREFIX, &wrap.user_prefix),
            (MESSAGE_SUFFIX, &wrap.user_suffix),
        ]
        .into_iter()
        .filter(|(_, text)| !text.is_empty())
        .map(|(source, text)| {
            let item = ContextItem {
                source: source.to_string(),
                tokens: Self::estimate_tokens(text),
                rule: true,
                pack: false,
                pin: false,
                off: thread.prompt_parts.off.contains(source),
            };
            (item, text.clone())
        })
        .collect()
    }

    /// Builds the thread's scope pack when it has none for its scope, or when the pack's
    /// inputs (the scope's spec files, the code index on disk) changed. Returns the note
    /// for the user turn about to be sent when the pack differs from the one last sent, as
    /// a rules change does (#728).
    pub(crate) fn refresh_pack(workspace_root: &Path, thread: &mut AgentThread) -> Option<String> {
        let fresh = match &thread.scope_pack {
            Some(pack) if pack.scope == thread.scope => {
                pack.inputs != ScopePack::inputs(workspace_root, &thread.scope)
            }
            _ => true,
        };
        if !fresh {
            return None;
        }
        thread.scope_pack = ScopePack::current(workspace_root, &thread.scope);
        let digest = thread.scope_pack.as_ref().map(ScopePack::digest);
        let note = (thread.pack_digest.is_some() && thread.pack_digest != digest).then(|| {
            "[Connor] The scope context pack changed (the scope's .connor.jsonc or .connor.md, its edges, or the code index); the system prompt now has the current pack.".to_string()
        });
        thread.pack_digest = digest;
        note
    }
}

/// One part of the system prompt, and what kind of part it is.
struct Part {
    source: String,
    text: String,
    /// Counts against the rules budget.
    rule: bool,
    /// A scope pack section.
    pack: bool,
    /// A file the user pinned.
    pin: bool,
}

impl AgentRunner<'_> {
    /// Adds the local rules of the component that holds the file a tool call names, when
    /// it is below the thread's scope and this thread has not had them yet (#960). Reuses
    /// the scope pack's path and secret checks; the component is kept on the thread so a
    /// later call does not send the rules again.
    pub(super) fn note_local_rules(
        workspace_root: &Path,
        thread: &mut AgentThread,
        call: &ToolCall,
        content: &mut String,
        is_error: bool,
    ) {
        const PATH_TOOLS: &[&str] = &[
            "read_file",
            "write_file",
            "edit_file",
            "list_dir",
            "load_rules",
        ];
        if is_error || !PATH_TOOLS.contains(&call.name.as_str()) {
            return;
        }
        let raw = call
            .input
            .get("path")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(".");
        let Some(rel) = ToolHelpers::repo_rel(workspace_root, raw) else {
            return;
        };
        let Some((component, text)) = ScopePack::local_rules(workspace_root, &thread.scope, &rel)
        else {
            return;
        };
        if !thread.loaded_components.insert(component) {
            return;
        }
        content.push_str("\n\n[context] ");
        content.push_str(&text);
    }
}

impl Part {
    fn plain(source: &str, text: String) -> Self {
        Self {
            source: source.to_string(),
            text,
            rule: false,
            pack: false,
            pin: false,
        }
    }

    fn rule(source: &str, text: String) -> Self {
        Self {
            rule: true,
            ..Self::plain(source, text)
        }
    }
}
