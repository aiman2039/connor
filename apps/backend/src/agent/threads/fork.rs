//! Forking a thread: a new thread that starts from a finished turn of another.

use crate::agent::TodoHelpers;
use crate::agent::thread::AgentThread;
use crate::llm::{ContentBlock, Role};
use crate::scope::ScopeHelpers;

/// What to copy into the fork.
pub struct ForkInput<'a> {
    pub source: &'a AgentThread,
    pub new_id: String,
    /// Messages to keep, `source.messages[..keep]`. `None` = up to the last finished turn.
    pub keep: Option<usize>,
    /// Narrower (or other) scope; `None` keeps the source scope.
    pub scope: Option<String>,
    /// `None` keeps the source goal.
    pub goal: Option<String>,
}

pub struct ForkHelpers;

impl ForkHelpers {
    /// Positions a fork may cut at: after an assistant message that called no tools (a
    /// finished turn), so the copy never holds a tool call without its result.
    pub fn fork_points(thread: &AgentThread) -> Vec<usize> {
        thread
            .messages
            .iter()
            .enumerate()
            .filter(|(_, m)| {
                m.role == Role::Assistant
                    && !m
                        .content
                        .iter()
                        .any(|b| matches!(b, ContentBlock::ToolUse { .. }))
            })
            .map(|(i, _)| i + 1)
            .collect()
    }

    /// The new thread. Permissions the user granted ("allow always") are not copied:
    /// they were given for the source thread.
    pub fn fork(input: ForkInput<'_>) -> Result<AgentThread, String> {
        let ForkInput {
            source,
            new_id,
            keep,
            scope,
            goal,
        } = input;
        let points = Self::fork_points(source);
        let keep = match keep {
            Some(0) => 0,
            Some(n) if points.contains(&n) => n,
            Some(n) => {
                return Err(format!(
                    "cannot fork at message {n}: forks start after a finished agent reply"
                ));
            }
            None => points.last().copied().unwrap_or(0),
        };
        let scope = scope.map_or_else(
            || source.scope.clone(),
            |s| ScopeHelpers::normalize_rel_folder(&s),
        );
        let mut thread =
            AgentThread::new(new_id, scope, goal.unwrap_or_else(|| source.goal.clone()));
        thread.messages = source.messages[..keep].to_vec();
        thread.summary.clone_from(&source.summary);
        thread.plan = source.plan;
        thread.todos.clone_from(&source.todos);
        // The new thread has no run: an item the source left `in_progress` is `pending` here.
        TodoHelpers::rest(&mut thread.todos);
        thread.proposal.clone_from(&source.proposal);
        thread.carry_context_from(source);
        Ok(thread)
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

    fn source() -> AgentThread {
        let text = |t: &str| ContentBlock::Text { text: t.into() };
        let mut t = AgentThread::new("src".into(), "a".into(), "goal".into());
        t.summary = Some("earlier".into());
        t.allowed_commands.insert(vec!["ls".into()]);
        t.prompt_parts.off.insert("pack: findings".into());
        t.prompt_parts.pins.push(crate::agent::PinnedFile {
            path: "a/n.txt".into(),
            text: "N".into(),
        });
        t.scope_pack = Some(crate::agent::ScopePack {
            scope: "a".into(),
            component: "a".into(),
            sections: vec![("about".into(), "PACK".into())],
            inputs: "i".into(),
        });
        t.pack_digest = Some("d".into());
        t.messages = vec![
            msg(Role::User, vec![text("q1")]),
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
                    content: "x".into(),
                    is_error: false,
                }],
            ),
            msg(Role::Assistant, vec![text("a1")]),
            msg(Role::User, vec![text("q2")]),
            msg(Role::Assistant, vec![text("a2")]),
        ];
        t
    }

    #[test]
    fn forks_only_after_finished_turns() {
        let src = source();
        assert_eq!(ForkHelpers::fork_points(&src), [4, 6]);
        let fork = |keep, scope: Option<&str>| {
            ForkHelpers::fork(ForkInput {
                source: &src,
                new_id: "new".into(),
                keep,
                scope: scope.map(str::to_string),
                goal: None,
            })
        };
        let at4 = fork(Some(4), Some("a/b/")).unwrap();
        assert_eq!(at4.messages.len(), 4);
        assert_eq!((at4.scope.as_str(), at4.goal.as_str()), ("a/b", "goal"));
        assert_eq!(at4.summary.as_deref(), Some("earlier"));
        assert!(
            at4.allowed_commands.is_empty(),
            "permissions are not copied"
        );
        assert_eq!(fork(None, None).unwrap().messages.len(), 6);
        assert_eq!(
            at4.prompt_parts, src.prompt_parts,
            "switches and pins go along"
        );
        assert!(at4.scope_pack.is_none(), "a new scope builds its own pack");
        let same = fork(None, None).unwrap();
        assert_eq!(same.scope_pack, src.scope_pack);
        assert_eq!(same.pack_digest, src.pack_digest);
        assert_eq!(fork(Some(0), None).unwrap().messages.len(), 0);
        assert!(
            fork(Some(2), None)
                .unwrap_err()
                .contains("cannot fork at message 2")
        );
    }

    #[test]
    fn a_fork_rests_an_item_left_in_progress() {
        let mut src = source();
        src.todos = vec![
            crate::agent::TodoItem {
                text: "read".into(),
                status: crate::agent::TodoStatus::Done,
            },
            crate::agent::TodoItem {
                text: "fix".into(),
                status: crate::agent::TodoStatus::InProgress,
            },
        ];
        let fork = ForkHelpers::fork(ForkInput {
            source: &src,
            new_id: "new".into(),
            keep: None,
            scope: None,
            goal: None,
        })
        .unwrap();
        let statuses: Vec<_> = fork.todos.iter().map(|i| i.status).collect();
        assert_eq!(
            statuses,
            [
                crate::agent::TodoStatus::Done,
                crate::agent::TodoStatus::Pending
            ]
        );
    }
}
