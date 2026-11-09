//! Context relief for long turns (no model call): shorten old tool results of the
//! current turn, and find a finished tool step where compaction can cut inside the turn.
//!
//! A "step" is an assistant message with tool calls plus the user message with their
//! results. Only user-side `ToolResult` contents change, so tool_use/tool_result pairs and
//! the providers' raw assistant turns stay valid.

use crate::llm::{ContentBlock, Message, Role};

/// The most recent tool steps of the turn stay verbatim (not pruned, not compacted).
pub(in crate::agent) const KEEP_STEPS: usize = 4;
/// Tool results up to this many characters are never pruned.
const PRUNE_MIN_CHARS: usize = 1_500;
/// Lines kept at each end of a pruned result.
const EDGE_LINES: usize = 20;
/// Characters kept at most at each end of a pruned result.
const EDGE_CHARS: usize = 600;
/// A result is pruned only when at least this many characters go.
const MIN_CUT_CHARS: usize = 200;
/// Text of the marker a pruned result carries; a result with it is never pruned again.
const PRUNE_MARK: &str = "pruned by Connor to save context";
/// Start of the user message that replaces the earlier steps after an intra-turn cut.
pub(in crate::agent) const MID_TURN_NOTE: &str =
    "[Connor] Earlier steps of this turn were summarized; continue the task.";
/// Between [`MID_TURN_NOTE`] and the user's prompt, which the note repeats verbatim.
const MID_TURN_PROMPT: &str = "\n\nThe user's request for this turn:\n";

/// What [`PruneHelpers::prune`] changed.
#[derive(Debug, Default, PartialEq, Eq)]
pub(in crate::agent) struct PruneReport {
    /// Tool results shortened.
    pub results: usize,
    /// Characters of those results before and after.
    pub chars_before: usize,
    pub chars_after: usize,
    /// Indices of the messages that changed, ascending.
    pub messages: Vec<usize>,
}

pub(in crate::agent) struct PruneHelpers;

impl PruneHelpers {
    /// Shortens long tool results of the current turn (after the latest user prompt),
    /// oldest first, never in the last `keep_steps` steps, until at least `need_chars`
    /// characters are gone. Running it again on its output changes nothing.
    pub fn prune(messages: &mut [Message], keep_steps: usize, need_chars: usize) -> PruneReport {
        let mut report = PruneReport::default();
        let steps = Self::result_messages(messages);
        let old = steps.len().saturating_sub(keep_steps);
        for &index in &steps[..old] {
            let message = &mut messages[index];
            if message.raw.is_some() {
                continue;
            }
            let mut changed = false;
            for block in &mut message.content {
                if report.chars_before - report.chars_after >= need_chars {
                    break;
                }
                let ContentBlock::ToolResult { content, .. } = block else {
                    continue;
                };
                let Some(short) = Self::shorten(content) else {
                    continue;
                };
                report.results += 1;
                report.chars_before += content.chars().count();
                report.chars_after += short.chars().count();
                *content = short;
                changed = true;
            }
            if changed {
                report.messages.push(index);
            }
        }
        report
    }

    /// Where compaction can cut inside the current turn: the index of a tool-results
    /// message followed by an assistant message, with `keep_steps` newer steps after it.
    /// The caller replaces that message with [`Self::mid_turn_note`] and drops the
    /// messages before it. `None` when the turn has too few steps.
    pub fn mid_turn_cut(messages: &[Message], keep_steps: usize) -> Option<usize> {
        let steps = Self::result_messages(messages);
        let at = *steps.get(steps.len().checked_sub(keep_steps + 1)?)?;
        messages
            .get(at + 1)
            .is_some_and(|next| next.role == Role::Assistant)
            .then_some(at)
    }

    /// Index of the latest user prompt (a user message that starts with text).
    pub fn latest_prompt(messages: &[Message]) -> Option<usize> {
        messages.iter().rposition(|m| {
            m.role == Role::User && matches!(m.content.first(), Some(ContentBlock::Text { .. }))
        })
    }

    /// The user's request of the current turn, verbatim: the latest prompt's text, or
    /// the request an earlier [`Self::mid_turn_note`] repeats.
    pub fn turn_prompt(messages: &[Message]) -> String {
        let Some(message) = Self::latest_prompt(messages).map(|i| &messages[i]) else {
            return String::new();
        };
        let text = message
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        match text.strip_prefix(&format!("{MID_TURN_NOTE}{MID_TURN_PROMPT}")) {
            Some(prompt) => prompt.to_string(),
            None => text,
        }
    }

    /// The content of the user message that starts the history after an intra-turn cut.
    pub fn mid_turn_note(prompt: &str) -> Vec<ContentBlock> {
        vec![ContentBlock::Text {
            text: format!("{MID_TURN_NOTE}{MID_TURN_PROMPT}{prompt}"),
        }]
    }

    /// Tool-results messages (user messages that start with a result) of the current turn.
    fn result_messages(messages: &[Message]) -> Vec<usize> {
        let start = Self::latest_prompt(messages).map_or(0, |i| i + 1);
        (start..messages.len())
            .filter(|&i| {
                messages[i].role == Role::User
                    && matches!(
                        messages[i].content.first(),
                        Some(ContentBlock::ToolResult { .. })
                    )
            })
            .collect()
    }

    /// Head and tail of a long result with a marker for the cut middle; `None` when the
    /// result is short, already pruned, or would not get much shorter.
    fn shorten(content: &str) -> Option<String> {
        let chars: Vec<char> = content.chars().collect();
        let total = chars.len();
        if total <= PRUNE_MIN_CHARS || content.contains(PRUNE_MARK) {
            return None;
        }
        let newlines: Vec<usize> = (0..total).filter(|&i| chars[i] == '\n').collect();
        let head_end = newlines
            .get(EDGE_LINES - 1)
            .copied()
            .unwrap_or(total)
            .min(EDGE_CHARS);
        let tail_start = newlines
            .len()
            .checked_sub(EDGE_LINES)
            .map_or(0, |i| newlines[i] + 1)
            .max(total - EDGE_CHARS);
        if tail_start < head_end + MIN_CUT_CHARS {
            return None;
        }
        let middle = &chars[head_end..tail_start];
        // The middle starts at the newline that ends the head line.
        let lines = middle
            .iter()
            .filter(|c| **c == '\n')
            .count()
            .saturating_sub(1);
        let head: String = chars[..head_end].iter().collect();
        let tail: String = chars[tail_start..].iter().collect();
        Some(format!(
            "{head}\n[… {lines} lines / {} chars {PRUNE_MARK} …]\n{tail}",
            middle.len()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user_text(t: &str) -> Message {
        Message {
            role: Role::User,
            content: vec![ContentBlock::Text {
                text: t.to_string(),
            }],
            raw: None,
        }
    }

    fn step(id: &str, result: &str) -> [Message; 2] {
        [
            Message {
                role: Role::Assistant,
                content: vec![ContentBlock::ToolUse {
                    id: id.to_string(),
                    name: "read_file".to_string(),
                    input: serde_json::json!({}),
                }],
                raw: None,
            },
            Message {
                role: Role::User,
                content: vec![ContentBlock::ToolResult {
                    tool_use_id: id.to_string(),
                    content: result.to_string(),
                    is_error: false,
                }],
                raw: None,
            },
        ]
    }

    fn long(lines: usize) -> String {
        (0..lines)
            .map(|i| format!("line {i} of the output"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// A long turn: prompt, then `steps` steps with long results.
    fn turn(steps: usize) -> Vec<Message> {
        let mut messages = vec![user_text("do the task")];
        for i in 0..steps {
            messages.extend(step(&format!("c{i}"), &long(200)));
        }
        messages
    }

    fn result(message: &Message) -> &str {
        match &message.content[0] {
            ContentBlock::ToolResult { content, .. } => content,
            _ => "",
        }
    }

    #[test]
    fn prunes_oldest_first_and_keeps_the_last_steps() {
        let mut messages = turn(6);
        let before = messages.clone();
        let report = PruneHelpers::prune(&mut messages, KEEP_STEPS, usize::MAX);
        // 6 steps, 4 kept: the results at messages 2 and 4 are pruned.
        assert_eq!(report.results, 2);
        assert_eq!(report.messages, vec![2, 4]);
        assert!(report.chars_after < report.chars_before);
        assert!(result(&messages[2]).contains(PRUNE_MARK));
        assert!(result(&messages[2]).starts_with("line 0 of"));
        assert!(result(&messages[2]).ends_with(&format!(
                "…]\n{}",
                (180..200)
                    .map(|i| format!("line {i} of the output"))
                    .collect::<Vec<_>>()
                    .join("\n")
            )));
        assert!(result(&messages[2]).contains("line 19 of the output\n[… 160 lines / "));
        for i in [6, 8, 10, 12] {
            assert_eq!(messages[i], before[i]);
        }
        // Pairing and roles are unchanged.
        for (a, b) in messages.iter().zip(&before) {
            assert_eq!(a.role, b.role);
            assert_eq!(a.content.len(), b.content.len());
        }
    }

    #[test]
    fn prune_stops_at_the_target_and_is_idempotent() {
        let mut messages = turn(8);
        let report = PruneHelpers::prune(&mut messages, KEEP_STEPS, 1);
        assert_eq!(report.results, 1);
        assert_eq!(report.messages, vec![2]);
        assert!(!result(&messages[4]).contains(PRUNE_MARK));
        let mut again = messages.clone();
        PruneHelpers::prune(&mut again, KEEP_STEPS, usize::MAX);
        let mut twice = again.clone();
        let report = PruneHelpers::prune(&mut twice, KEEP_STEPS, usize::MAX);
        assert_eq!(report, PruneReport::default());
        assert_eq!(twice, again);
    }

    #[test]
    fn prune_leaves_short_results_and_earlier_turns() {
        let mut messages = Vec::new();
        messages.push(user_text("first"));
        messages.extend(step("old", &long(200)));
        messages.push(user_text("second"));
        for i in 0..6 {
            messages.extend(step(&format!("c{i}"), "short"));
        }
        let before = messages.clone();
        let report = PruneHelpers::prune(&mut messages, KEEP_STEPS, usize::MAX);
        assert_eq!(report.results, 0);
        assert_eq!(messages, before);
    }

    #[test]
    fn single_long_line_keeps_char_capped_edges() {
        let content = "x".repeat(10_000);
        let short = PruneHelpers::shorten(&content).unwrap();
        assert!(short.len() < 1_400, "{}", short.len());
        assert!(short.contains("[… 0 lines / 8800 chars"));
        assert_eq!(PruneHelpers::shorten(&short), None);
    }

    #[test]
    fn mid_turn_cut_leaves_the_last_steps() {
        let messages = turn(6);
        // Results at 2, 4, …, 12; keep 4 steps → cut at the result message 4.
        assert_eq!(PruneHelpers::mid_turn_cut(&messages, KEEP_STEPS), Some(4));
        assert_eq!(messages[5].role, Role::Assistant);
        assert_eq!(PruneHelpers::mid_turn_cut(&turn(4), KEEP_STEPS), None);
        assert_eq!(PruneHelpers::mid_turn_cut(&turn(5), KEEP_STEPS), Some(2));
    }

    #[test]
    fn turn_prompt_survives_a_mid_turn_note() {
        let messages = turn(2);
        assert_eq!(PruneHelpers::turn_prompt(&messages), "do the task");
        let mut after = vec![Message {
            role: Role::User,
            content: PruneHelpers::mid_turn_note("do the task"),
            raw: None,
        }];
        after.extend(step("c9", "r"));
        assert_eq!(PruneHelpers::turn_prompt(&after), "do the task");
    }
}
