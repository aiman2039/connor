//! A thread as Markdown (`/export`, `GET /api/agent/threads/{id}/export.md`): the header
//! (goal, scope, model), the summary, then the messages. Tool calls are collapsed
//! `<details>` blocks with their (cut) results.

use crate::text::{Clip, Limit, TextHelpers};
use std::collections::HashMap;
use std::fmt::Write as _;

use crate::agent::store::ThreadHeader;
use crate::agent::thread::AgentThread;
use crate::llm::{ContentBlock, Role};

/// Characters of a tool result kept in the export.
const EXPORT_RESULT_CHARS: usize = 2000;
/// Characters of tool input shown in the `<summary>` line.
const INPUT_CHARS: usize = 120;

pub struct ThreadExport;

impl ThreadExport {
    pub fn markdown(thread: &AgentThread, header: &ThreadHeader) -> String {
        let mut out = String::new();
        Self::head(&mut out, thread, header);
        Self::summary(&mut out, thread);
        Self::messages(&mut out, thread);
        out
    }

    /// `connor-thread-<id>.md`.
    pub fn file_name(id: &str) -> String {
        format!("connor-thread-{id}.md")
    }

    fn head(out: &mut String, thread: &AgentThread, header: &ThreadHeader) {
        let goal = thread.goal.trim();
        if goal.is_empty() {
            let _ = writeln!(out, "# Thread {}\n", header.id);
        } else {
            let _ = writeln!(out, "# {}\n", goal.lines().next().unwrap_or(goal));
        }
        let _ = writeln!(out, "- Thread: `{}`", header.id);
        if goal.lines().count() > 1 {
            let _ = writeln!(out, "- Goal: {}", goal.replace('\n', " "));
        }
        let _ = writeln!(out, "- Scope: `{}`", thread.scope);
        let effort = header
            .effort
            .as_deref()
            .map(|e| format!(" (effort {e})"))
            .unwrap_or_default();
        let _ = writeln!(out, "- Model: {} {}{effort}", header.provider, header.model);
        if let Some(parent) = header.origin.parent() {
            let _ = writeln!(out, "- Parent: `{parent}`");
        }
        if let Some(worktree) = &header.worktree {
            let _ = writeln!(out, "- Branch: `{}`", worktree.branch);
        }
        out.push('\n');
    }

    fn summary(out: &mut String, thread: &AgentThread) {
        if let Some(summary) = thread.summary.as_deref().filter(|s| !s.trim().is_empty()) {
            let _ = writeln!(out, "## Summary of earlier turns\n\n{}\n", summary.trim());
        }
    }

    fn messages(out: &mut String, thread: &AgentThread) {
        let results: HashMap<&str, (&str, bool)> = thread
            .messages
            .iter()
            .flat_map(|m| m.content.iter())
            .filter_map(|b| match b {
                ContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                } => Some((tool_use_id.as_str(), (content.as_str(), *is_error))),
                _ => None,
            })
            .collect();
        out.push_str("## Messages\n");
        let mut last: Option<Role> = None;
        for message in &thread.messages {
            let shown: Vec<&ContentBlock> = message
                .content
                .iter()
                .filter(|b| !matches!(b, ContentBlock::ToolResult { .. }))
                .collect();
            if shown.is_empty() {
                continue;
            }
            if last != Some(message.role) {
                let who = match message.role {
                    Role::User => "User",
                    Role::Assistant => "Assistant",
                };
                let _ = writeln!(out, "\n### {who}");
                last = Some(message.role);
            }
            for block in shown {
                Self::block(out, block, &results);
            }
        }
    }

    fn block(out: &mut String, block: &ContentBlock, results: &HashMap<&str, (&str, bool)>) {
        match block {
            ContentBlock::Text { text } => match text.strip_prefix("[context] ") {
                Some(note) => {
                    let title = note.lines().next().unwrap_or_default();
                    let _ = writeln!(
                        out,
                        "\n<details><summary>Context: {}</summary>\n\n{}\n\n</details>",
                        Self::html(&Self::clip(title, INPUT_CHARS)),
                        Self::fence(note)
                    );
                }
                None => {
                    let _ = writeln!(out, "\n{}", text.trim());
                }
            },
            ContentBlock::ToolUse { id, name, input } => {
                let input = Self::clip(&input.to_string(), INPUT_CHARS);
                let (result, failed) = results
                    .get(id.as_str())
                    .map_or(("(no result)", false), |r| *r);
                let mark = if failed { " (error)" } else { "" };
                let _ = writeln!(
                    out,
                    "\n<details><summary>Tool {name}{mark}: <code>{}</code></summary>\n\n{}\n\n</details>",
                    Self::html(&input),
                    Self::fence(&Self::clip(result, EXPORT_RESULT_CHARS))
                );
            }
            ContentBlock::ToolResult { .. } => {}
            ContentBlock::Image(image) => {
                let _ = writeln!(out, "\n{}", image.label());
            }
        }
    }

    /// The first `max` chars, with a note when cut.
    fn clip(text: &str, max: usize) -> String {
        let total = text.chars().count();
        TextHelpers::clip(Clip {
            text,
            limit: Limit::Chars(max),
            mark: &format!("… [{total} chars, cut]"),
        })
    }

    /// A code fence longer than any backtick run in `text`.
    fn fence(text: &str) -> String {
        let mut longest = 0;
        let mut run = 0;
        for c in text.chars() {
            run = if c == '`' { run + 1 } else { 0 };
            longest = longest.max(run);
        }
        let ticks = "`".repeat(longest.max(2) + 1);
        format!("{ticks}\n{}\n{ticks}", text.trim_end())
    }

    fn html(text: &str) -> String {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::Message;
    use serde_json::json;

    fn msg(role: Role, content: Vec<ContentBlock>) -> Message {
        Message {
            role,
            content,
            raw: None,
        }
    }

    fn text(t: &str) -> ContentBlock {
        ContentBlock::Text { text: t.into() }
    }

    #[test]
    fn renders_header_summary_messages_and_tool_calls() {
        let header: ThreadHeader = serde_json::from_value(json!({
            "id": "abc123", "goal": "Fix the parser", "provider": "anthropic",
            "model": "claude-opus-5-5", "effort": "high", "created_ms": 1,
            "parent": "p1",
            "worktree": { "path": ".connor-state/worktrees/abc123", "branch": "connor/abc123", "base": "deadbeef" }
        }))
        .unwrap();
        let mut thread = AgentThread::new("abc123".into(), "src".into(), "Fix the parser".into());
        thread.summary = Some("Earlier: read the lexer.".into());
        thread.messages = vec![
            msg(
                Role::User,
                vec![text("[context] [file a.rs]\nfn a() {}"), text("Fix @a.rs")],
            ),
            msg(
                Role::Assistant,
                vec![
                    text("Reading it."),
                    ContentBlock::ToolUse {
                        id: "t1".into(),
                        name: "read_file".into(),
                        input: json!({ "path": "a.rs" }),
                    },
                ],
            ),
            msg(
                Role::User,
                vec![ContentBlock::ToolResult {
                    tool_use_id: "t1".into(),
                    content: format!("```\n{}", "y".repeat(EXPORT_RESULT_CHARS + 10)),
                    is_error: true,
                }],
            ),
            msg(Role::Assistant, vec![text("Done <ok>.")]),
        ];
        let got = ThreadExport::markdown(&thread, &header);
        let cut = format!(
            "{}… [{} chars, cut]",
            "y".repeat(EXPORT_RESULT_CHARS - 4),
            EXPORT_RESULT_CHARS + 14
        );
        let want = format!(
            "# Fix the parser

- Thread: `abc123`
- Scope: `src`
- Model: anthropic claude-opus-5-5 (effort high)
- Parent: `p1`
- Branch: `connor/abc123`

## Summary of earlier turns

Earlier: read the lexer.

## Messages

### User

<details><summary>Context: [file a.rs]</summary>

```
[file a.rs]
fn a() {{}}
```

</details>

Fix @a.rs

### Assistant

Reading it.

<details><summary>Tool read_file (error): <code>{{\"path\":\"a.rs\"}}</code></summary>

````
```
{cut}
````

</details>

Done <ok>.
"
        );
        assert_eq!(got, want);
        assert_eq!(ThreadExport::file_name("abc"), "connor-thread-abc.md");
    }
}
