//! The `todo` tool: the model keeps a checklist for a task with several steps.
//!
//! Each call sends the full list (replace semantics). The list is saved on the thread and
//! shown by the UIs ([`crate::agent::AgentEvent::Todo`]); it never changes repo files, so it also
//! runs in plan mode and needs no approval.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::llm::ToolSpec;

/// Most items one list may hold.
const MAX_ITEMS: usize = 50;
/// Longest item text, in characters.
const MAX_TEXT_CHARS: usize = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Done,
}

impl TodoStatus {
    /// A checkbox for text renderings (TUI, CLI, tool result).
    pub fn mark(self) -> &'static str {
        match self {
            Self::Pending => "[ ]",
            Self::InProgress => "[~]",
            Self::Done => "[x]",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TodoItem {
    pub text: String,
    pub status: TodoStatus,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TodoInput {
    items: Vec<TodoItem>,
}

pub struct TodoHelpers;

impl TodoHelpers {
    pub fn spec() -> ToolSpec {
        ToolSpec {
            name: "todo".to_string(),
            description: "Keep a todo list for a task with several steps. Send the full list each time (it replaces the old one); mark one item `in_progress` while you work on it and `done` when you finish it. Mark the last item `done` (or clear the list) before your turn ends: a run that ends lowers an item left `in_progress` back to `pending`. The user sees the list.".to_string(),
            input_schema: json!({ "type": "object", "properties": {
                "items": { "type": "array", "items": { "type": "object", "properties": {
                    "text": { "type": "string" },
                    "status": { "type": "string", "enum": ["pending", "in_progress", "done"] } },
                    "required": ["text", "status"], "additionalProperties": false } } },
                "required": ["items"], "additionalProperties": false }),
        }
    }

    /// A run that ended has no item `in_progress`: the model works on an item only
    /// while its run goes on. Returns `true` when an item changed.
    pub fn rest(items: &mut [TodoItem]) -> bool {
        let mut changed = false;
        for item in items.iter_mut() {
            if item.status == TodoStatus::InProgress {
                item.status = TodoStatus::Pending;
                changed = true;
            }
        }
        changed
    }

    /// The new list from a `todo` call: item texts trimmed, empty texts refused.
    pub fn parse(input: &Value) -> Result<Vec<TodoItem>, String> {
        let TodoInput { items } = serde_json::from_value(input.clone())
            .map_err(|err| format!("invalid `todo` input: {err}"))?;
        if items.len() > MAX_ITEMS {
            return Err(format!(
                "the list has {} items; keep it to {MAX_ITEMS} or fewer",
                items.len()
            ));
        }
        items
            .into_iter()
            .enumerate()
            .map(|(index, item)| {
                let text = item.text.trim();
                if text.is_empty() {
                    return Err(format!("item {} has no text", index + 1));
                }
                if text.chars().count() > MAX_TEXT_CHARS {
                    return Err(format!(
                        "item {} is longer than {MAX_TEXT_CHARS} characters",
                        index + 1
                    ));
                }
                Ok(TodoItem {
                    text: text.to_string(),
                    status: item.status,
                })
            })
            .collect()
    }

    /// The tool result: a count and the list as the user sees it.
    pub fn result(items: &[TodoItem]) -> String {
        if items.is_empty() {
            return "todo list cleared".to_string();
        }
        let done = items
            .iter()
            .filter(|i| i.status == TodoStatus::Done)
            .count();
        let mut out = format!("todo list saved ({done} of {} done)", items.len());
        for item in items {
            out.push_str(&format!("\n{} {}", item.status.mark(), item.text));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rest_lowers_only_the_item_in_progress() {
        let item = |text: &str, status| TodoItem {
            text: text.to_string(),
            status,
        };
        let mut items = vec![
            item("read", TodoStatus::Done),
            item("fix", TodoStatus::InProgress),
            item("test", TodoStatus::Pending),
        ];
        assert!(TodoHelpers::rest(&mut items));
        assert_eq!(
            items.iter().map(|i| i.status).collect::<Vec<_>>(),
            [TodoStatus::Done, TodoStatus::Pending, TodoStatus::Pending]
        );
        assert!(!TodoHelpers::rest(&mut items));
    }

    #[test]
    fn parse_trims_and_checks_items() {
        let items = TodoHelpers::parse(&json!({ "items": [
            { "text": " read the code ", "status": "done" },
            { "text": "fix it", "status": "in_progress" },
        ] }))
        .unwrap();
        assert_eq!(items[0].text, "read the code");
        assert_eq!(items[1].status, TodoStatus::InProgress);
        assert_eq!(
            TodoHelpers::result(&items),
            "todo list saved (1 of 2 done)\n[x] read the code\n[~] fix it"
        );
        assert_eq!(TodoHelpers::result(&[]), "todo list cleared");

        for (bad, want) in [
            (
                json!({ "items": [{ "text": " ", "status": "done" }] }),
                "item 1 has no text",
            ),
            (
                json!({ "items": [{ "text": "x", "status": "maybe" }] }),
                "invalid `todo` input",
            ),
            (json!({ "list": [] }), "invalid `todo` input"),
        ] {
            let err = TodoHelpers::parse(&bad).unwrap_err();
            assert!(err.contains(want), "{err}");
        }
        let many: Vec<Value> = (0..=MAX_ITEMS)
            .map(|i| json!({ "text": format!("step {i}"), "status": "pending" }))
            .collect();
        assert!(TodoHelpers::parse(&json!({ "items": many })).is_err());
    }
}
