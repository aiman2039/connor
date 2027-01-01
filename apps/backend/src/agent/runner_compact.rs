//! Context relief: pruning old tool results and compacting the history into a summary.

use super::*;

/// Ends the second request for a summary, after the first one was cut off.
const SHORT_SUMMARY: &str = "\n\nAn earlier summary was cut off because it was too long. Write at most 600 words: first the goal, the open problems and the next steps, then the most important decisions and changed files.";

impl AgentRunner<'_> {
    /// Over the threshold: prune old tool results of the current turn first (no model
    /// call), then compact when the estimate is still over.
    pub(super) async fn relieve_context(
        &self,
        thread: &mut AgentThread,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<(), AgentError> {
        Self::prune(thread, self.limits.compact_at_tokens * 7 / 10, on_event);
        if thread.context_tokens > self.limits.compact_at_tokens
            && let Some(cut) = Self::compact_cut(thread)
        {
            self.compact_at(thread, None, &cut, on_event).await?;
        }
        Ok(())
    }

    /// Prepares the next request after a reply that was cut off; `false` when the run cannot
    /// go on, because the context window is full and there is nothing to compact.
    pub(super) async fn after_cut(
        &self,
        thread: &mut AgentThread,
        stop: &StopReason,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<bool, AgentError> {
        let full = *stop == StopReason::ContextFull;
        let cut = if full {
            Self::compact_cut(thread)
        } else {
            None
        };
        if full && cut.is_none() {
            return Ok(false);
        }
        let (text, note) = if full {
            (
                "the reply filled the model's context window; Connor compacts the thread, then it goes on",
                FULL_NOTE,
            )
        } else {
            (
                "the reply reached the model's output limit; it goes on",
                CUT_NOTE,
            )
        };
        // First the notice: a reopened thread shows it right after the reply.
        let text = text.to_string();
        Self::emit(thread, on_event, AgentEvent::Notice { text });
        if let Some(cut) = cut
            && !self.compact_at(thread, None, &cut, on_event).await?
        {
            // Cancelled: the loop sees it next and ends the run.
            return Ok(true);
        }
        thread.push_user_blocks(vec![ContentBlock::Text {
            text: note.to_string(),
        }]);
        Ok(true)
    }

    /// Shortens old tool results of the current turn until the estimated context is under
    /// `target_tokens`, and records the edits for the store.
    pub(super) fn prune(
        thread: &mut AgentThread,
        target_tokens: u64,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) {
        let need_chars = thread.context_tokens.saturating_sub(target_tokens) * 4;
        let start = thread.turn_start();
        let report = PruneHelpers::prune(&mut thread.messages, start, need_chars as usize);
        if report.results == 0 {
            return;
        }
        for &index in &report.messages {
            thread.rewritten_messages.insert(
                thread.compacted_messages + index,
                thread.messages[index].content.clone(),
            );
        }
        thread.forget_cut_rules();
        let removed = (report.chars_before - report.chars_after) as u64;
        thread.context_tokens = thread.context_tokens.saturating_sub(removed / 4);
        Self::emit(
            thread,
            on_event,
            AgentEvent::Pruned {
                results: report.results,
                chars_before: report.chars_before,
                chars_after: report.chars_after,
            },
        );
    }

    /// Compacts at `cut`; `false` when the run was cancelled before the summary came back.
    pub(super) async fn compact_at(
        &self,
        thread: &mut AgentThread,
        focus: Option<&str>,
        cut: &CompactCut,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<bool, AgentError> {
        let tokens_before = Self::history_tokens(thread);
        let focus = self.compact_focus(thread, focus, on_event).await;
        let Some(summary) = self.summarize(thread, focus.as_deref(), cut).await? else {
            return Ok(false);
        };
        let removed_messages = Self::apply_cut(thread, cut);
        thread.summary = Some(summary.clone());
        thread.context_tokens = 0;
        let tokens_after = Self::history_tokens(thread);
        Self::emit(
            thread,
            on_event,
            AgentEvent::Compacted {
                summary,
                removed_messages,
                tokens_before,
                tokens_after,
            },
        );
        Ok(true)
    }

    /// Asks the model for the summary of the messages `cut` removes; `None` when the run
    /// was cancelled first. A summary that is cut off is never used: the history it replaces
    /// would be lost.
    pub(super) async fn summarize(
        &self,
        thread: &mut AgentThread,
        focus: Option<&str>,
        cut: &CompactCut,
    ) -> Result<Option<String>, AgentError> {
        let (removed, mid_turn) = match cut {
            CompactCut::Prompt(at) => (thread.leading(*at), String::new()),
            CompactCut::MidTurn { at, prompt } => (
                thread.messages[..=*at].to_vec(),
                format!(
                    "\n\nThe cut is in the middle of the current turn: the conversation ends with earlier tool steps of a task that is still running. Keep what they found and changed. The user's latest prompt, verbatim:\n<prompt>\n{prompt}\n</prompt>"
                ),
            ),
        };
        let transcript = Self::transcript(thread.summary.as_deref(), &removed);
        let text = format!(
            "{}{mid_turn}\n\n<conversation>\n{transcript}\n</conversation>",
            Self::summary_prompt(focus)
        );
        for short in ["", SHORT_SUMMARY] {
            let Some(response) = self.ask_summary(thread, format!("{text}{short}")).await? else {
                return Ok(None);
            };
            match response.stop {
                StopReason::EndTurn | StopReason::ToolUse => {
                    let summary: String = response
                        .message
                        .content
                        .iter()
                        .filter_map(|b| match b {
                            ContentBlock::Text { text } => Some(text.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    return Ok(Some(summary.trim().to_string()));
                }
                // It lost its end: a shorter one is asked for, once.
                StopReason::MaxTokens | StopReason::ContextFull => {}
                StopReason::Refusal(reason) => {
                    return Err(Self::no_summary(&format!("the model refused it: {reason}")));
                }
            }
        }
        Err(Self::no_summary("the model's output was cut off two times"))
    }

    fn no_summary(reason: &str) -> AgentError {
        AgentError::Llm(LlmError::Decode {
            reason: format!(
                "no summary to compact the thread with: {reason}. The conversation is unchanged"
            ),
        })
    }

    /// One summary call with the prompt `text`; `None` when the run was cancelled first.
    async fn ask_summary(
        &self,
        thread: &mut AgentThread,
        text: String,
    ) -> Result<Option<crate::llm::ModelResponse>, AgentError> {
        let request = crate::llm::Message {
            role: crate::llm::Role::User,
            content: vec![ContentBlock::Text { text }],
            raw: None,
        };
        let cancel = thread.cancel.clone();
        let ask = ModelRequest {
            model: self.model,
            system: "You write concise engineering handoff summaries.",
            messages: std::slice::from_ref(&request),
            tools: &[],
            max_tokens: self.limits.max_tokens,
        };
        let call = Box::pin(self.client.complete(&ask));
        let Some(response) = RunCancel::race(cancel.as_ref(), call).await else {
            return Ok(None);
        };
        let response = response?;
        thread.usage.add(response.usage);
        Ok(Some(response))
    }

    /// Drops the messages `cut` removes; returns how many. A mid-turn cut replaces the
    /// tool results at the cut with a user note that repeats the prompt, so the history
    /// still starts with a user message and every tool result keeps its call.
    pub(super) fn apply_cut(thread: &mut AgentThread, cut: &CompactCut) -> usize {
        let at = match cut {
            CompactCut::Prompt(at) => *at,
            CompactCut::MidTurn { at, prompt } => {
                thread.keep_turn_steps(*at);
                let note = PruneHelpers::mid_turn_note(prompt);
                thread
                    .rewritten_messages
                    .insert(thread.compacted_messages + at, note.clone());
                thread.messages[*at].content = note;
                *at
            }
        };
        thread.drop_leading(at);
        thread.forget_cut_rules();
        at
    }

    /// The summary instructions, with the user's focus when given.
    pub(super) fn summary_prompt(focus: Option<&str>) -> String {
        match focus.map(str::trim).filter(|f| !f.is_empty()) {
            Some(focus) => format!(
                "{SUMMARY_PROMPT}\n\nFOCUS (from the user): {focus}\nKeep everything about this focus in detail; shorten the rest."
            ),
            None => SUMMARY_PROMPT.to_string(),
        }
    }

    /// Estimated tokens of the summary and the history (what compaction makes smaller).
    pub(super) fn history_tokens(thread: &AgentThread) -> u64 {
        Self::estimate_tokens(&Self::transcript(
            thread.summary.as_deref(),
            &thread.messages,
        ))
    }

    /// Where compaction cuts: at the latest user prompt when turns come before it, else
    /// at a finished tool step inside the current turn that leaves the last
    /// [`KEEP_STEPS`] steps. `None` = nothing to compact.
    pub(super) fn compact_cut(thread: &AgentThread) -> Option<CompactCut> {
        match thread.turn_start() {
            start if start > 0 => Some(CompactCut::Prompt(start)),
            start => {
                PruneHelpers::mid_turn_cut(&thread.messages, start).map(|at| CompactCut::MidTurn {
                    at,
                    prompt: thread.turn_request(at),
                })
            }
        }
    }

    /// Plain-text rendering of messages for the summarizer (no provider raw items).
    pub(crate) fn transcript(previous: Option<&str>, messages: &[crate::llm::Message]) -> String {
        let mut out = String::new();
        if let Some(previous) = previous {
            out.push_str(&format!("[Earlier summary]\n{previous}\n\n"));
        }
        for message in messages {
            let who = match message.role {
                crate::llm::Role::User => "User",
                crate::llm::Role::Assistant => "Assistant",
            };
            for block in &message.content {
                match block {
                    ContentBlock::Text { text } => out.push_str(&format!("{who}: {text}\n")),
                    ContentBlock::ToolUse { name, input, .. } => {
                        out.push_str(&format!("{who} called {name} {input}\n"));
                    }
                    ContentBlock::ToolResult {
                        content, is_error, ..
                    } => {
                        let clipped: String = content.chars().take(SUMMARY_RESULT_CHARS).collect();
                        let mark = if *is_error { "error" } else { "result" };
                        out.push_str(&format!("Tool {mark}: {clipped}\n"));
                    }
                    ContentBlock::Image(image) => {
                        out.push_str(&format!("{who}: {}\n", image.label()));
                    }
                }
            }
        }
        out
    }
}
