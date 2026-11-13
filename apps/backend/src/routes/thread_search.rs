//! `GET /api/agent/threads/search?q=`: finds saved threads by what they say. Each term of
//! the query must appear (case-insensitive) in one transcript line, or in the thread's
//! title or goal; a hit carries short snippets and the line index the UI scrolls to.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use serde::{Deserialize, Serialize};

use super::agent::TranscriptEntry;
use super::{RouteHelpers, SharedState};
use crate::agent::ThreadStore;
use crate::error::BackendError;

/// Threads returned at most.
const THREAD_LIMIT: usize = 50;
/// Snippets per thread at most.
const MATCH_LIMIT: usize = 3;
/// Characters of context before the first term in a snippet.
const BEFORE: usize = 40;
/// Characters of a snippet at most.
const SNIPPET: usize = 140;

#[derive(Deserialize)]
pub struct ThreadSearchQuery {
    #[serde(default)]
    pub q: String,
}

/// One transcript line that holds every term.
#[derive(Debug, Serialize, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ThreadSearchMatch {
    /// Index in the thread's transcript as `GET …/threads/{id}` returns it.
    pub index: usize,
    /// The line's kind: `user`, `assistant`, `tool_result`, `notice` or `reasoning`.
    pub kind: String,
    /// The line around the first term, on one line.
    pub snippet: String,
}

/// One thread that matches.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ThreadSearchHit {
    pub id: String,
    pub title: Option<String>,
    pub goal: String,
    /// The first user message, on one line (names a thread with no title or goal).
    pub preview: Option<String>,
    pub scope: Option<String>,
    pub last_ms: u64,
    pub archived: bool,
    /// The title or goal holds every term.
    pub in_name: bool,
    /// The first matching lines, at most three.
    pub matches: Vec<ThreadSearchMatch>,
    /// Matching lines in all.
    pub total: usize,
}

/// `GET /api/agent/threads/search?q=`: threads whose transcript (or title or goal) holds
/// every term, newest activity first.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ThreadSearchReply {
    pub query: String,
    pub hits: Vec<ThreadSearchHit>,
    /// More threads matched than `hits` holds.
    pub truncated: bool,
}

pub struct ThreadSearchHelpers;

impl ThreadSearchHelpers {
    /// The query's terms, lowercase; empty when the query has none.
    pub fn terms(query: &str) -> Vec<String> {
        query.split_whitespace().map(str::to_lowercase).collect()
    }

    /// The text of a line that search reads; `None` for lines it skips (tool calls, events,
    /// images).
    fn text(entry: &TranscriptEntry) -> Option<(&'static str, &str)> {
        match entry {
            TranscriptEntry::User { text } => Some(("user", text)),
            TranscriptEntry::Assistant { text, .. } => Some(("assistant", text)),
            TranscriptEntry::ToolResult { content, .. } => Some(("tool_result", content)),
            TranscriptEntry::Notice { text } => Some(("notice", text)),
            TranscriptEntry::Reasoning { text } => Some(("reasoning", text)),
            TranscriptEntry::ToolCall { .. }
            | TranscriptEntry::Event { .. }
            | TranscriptEntry::Image { .. } => None,
        }
    }

    /// True when `text` holds every term (`terms` are lowercase).
    fn holds(text: &str, terms: &[String]) -> bool {
        let lower = text.to_lowercase();
        terms.iter().all(|t| lower.contains(t.as_str()))
    }

    /// `text` on one line around the first term: up to [`BEFORE`] characters before it,
    /// [`SNIPPET`] in all, with `…` where it was cut.
    pub fn snippet(text: &str, terms: &[String]) -> String {
        let flat: Vec<char> = text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .collect();
        let lower: Vec<char> = flat.iter().flat_map(|c| c.to_lowercase()).collect();
        // `to_lowercase` may change the length of a few characters; fall back to the start.
        let at = if lower.len() == flat.len() {
            terms
                .first()
                .and_then(|t| {
                    let needle: Vec<char> = t.chars().collect();
                    lower
                        .windows(needle.len().max(1))
                        .position(|w| w == needle.as_slice())
                })
                .unwrap_or(0)
        } else {
            0
        };
        let start = at.saturating_sub(BEFORE);
        let end = (start + SNIPPET).min(flat.len());
        let body: String = flat
            .get(start..end)
            .map(|s| s.iter().collect())
            .unwrap_or_default();
        format!(
            "{}{}{}",
            if start > 0 { "…" } else { "" },
            body,
            if end < flat.len() { "…" } else { "" }
        )
    }

    /// The lines of `transcript` that hold every term, with their count.
    pub fn matches(
        transcript: &[TranscriptEntry],
        terms: &[String],
    ) -> (Vec<ThreadSearchMatch>, usize) {
        let mut found = Vec::new();
        let mut total = 0;
        for (index, entry) in transcript.iter().enumerate() {
            let Some((kind, text)) = Self::text(entry) else {
                continue;
            };
            if !Self::holds(text, terms) {
                continue;
            }
            total += 1;
            if found.len() < MATCH_LIMIT {
                found.push(ThreadSearchMatch {
                    index,
                    kind: kind.to_string(),
                    snippet: Self::snippet(text, terms),
                });
            }
        }
        (found, total)
    }

    /// Searches every saved thread under `root`. Blocking: reads each thread log.
    pub fn search(root: &std::path::Path, query: &str) -> Result<ThreadSearchReply, BackendError> {
        let terms = Self::terms(query);
        let mut hits = Vec::new();
        let mut truncated = false;
        if terms.is_empty() {
            return Ok(ThreadSearchReply {
                query: query.to_string(),
                hits,
                truncated,
            });
        }
        let store = ThreadStore::new(root);
        for row in store.summaries()? {
            let Ok((_, thread, _)) = store.load(&row.header.id) else {
                continue;
            };
            let name = format!(
                "{} {}",
                row.header.title.as_deref().unwrap_or_default(),
                row.header.goal
            );
            let in_name = Self::holds(&name, &terms);
            let (matches, total) = Self::matches(&RouteHelpers::transcript(&thread), &terms);
            if !in_name && total == 0 {
                continue;
            }
            if hits.len() == THREAD_LIMIT {
                truncated = true;
                break;
            }
            hits.push(ThreadSearchHit {
                id: row.header.id.clone(),
                title: row.header.title.clone(),
                goal: row.header.goal.clone(),
                preview: row.preview.clone(),
                scope: row.scope.clone(),
                last_ms: row.last_ms,
                archived: row.header.archived,
                in_name,
                matches,
                total,
            });
        }
        Ok(ThreadSearchReply {
            query: query.to_string(),
            hits,
            truncated,
        })
    }
}

impl RouteHelpers {
    /// `GET /api/agent/threads/search?q=`: off the async runtime, as it reads every log.
    pub(super) async fn search_agent_threads(
        State(state): State<Arc<SharedState>>,
        Query(ThreadSearchQuery { q }): Query<ThreadSearchQuery>,
    ) -> Result<Json<ThreadSearchReply>, BackendError> {
        let root = state.workspace_root.clone();
        let reply = Self::off_loop(move || ThreadSearchHelpers::search(&root, &q)).await??;
        Ok(Json(reply))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::AgentThread;
    use crate::llm::{ContentBlock, Message, Role};

    fn user(text: &str) -> TranscriptEntry {
        TranscriptEntry::User {
            text: text.to_string(),
        }
    }

    fn said(text: &str) -> TranscriptEntry {
        TranscriptEntry::Assistant {
            text: text.to_string(),
            fork_at: None,
        }
    }

    #[test]
    fn search_matches_every_term_in_one_line_case_insensitive() {
        let transcript = vec![
            user("Fix the Parser crash"),
            TranscriptEntry::ToolCall {
                id: "1".into(),
                name: "parser".into(),
                input: serde_json::json!({}),
            },
            said("The parser now handles empty input."),
            said("crash is gone"),
        ];
        let terms = ThreadSearchHelpers::terms("PARSER  crash");
        let (found, total) = ThreadSearchHelpers::matches(&transcript, &terms);
        assert_eq!(total, 1);
        assert_eq!(
            found,
            vec![ThreadSearchMatch {
                index: 0,
                kind: "user".into(),
                snippet: "Fix the Parser crash".into()
            }]
        );
        let (found, total) =
            ThreadSearchHelpers::matches(&transcript, &ThreadSearchHelpers::terms("parser"));
        assert_eq!(
            (found.iter().map(|m| m.index).collect::<Vec<_>>(), total),
            (vec![0, 2], 2)
        );
    }

    #[test]
    fn search_keeps_three_snippets_and_counts_the_rest() {
        let transcript: Vec<_> = (0..5)
            .map(|i| said(&format!("line {i} about tokens")))
            .collect();
        let (found, total) =
            ThreadSearchHelpers::matches(&transcript, &ThreadSearchHelpers::terms("tokens"));
        assert_eq!((found.len(), total), (3, 5));
    }

    #[test]
    fn search_snippet_centers_on_the_first_term_on_one_line() {
        let text = format!("{}needle\nin the\thay{}", "a ".repeat(60), " b".repeat(80));
        let snippet = ThreadSearchHelpers::snippet(&text, &ThreadSearchHelpers::terms("needle"));
        assert!(
            snippet.starts_with('…') && snippet.ends_with('…'),
            "{snippet}"
        );
        assert!(snippet.contains("needle in the hay"), "{snippet}");
        assert!(snippet.chars().count() <= SNIPPET + 2);
        assert_eq!(
            ThreadSearchHelpers::snippet("short", &ThreadSearchHelpers::terms("short")),
            "short"
        );
    }

    fn saved(store: &ThreadStore, id: &str, goal: &str, lines: &[(Role, &str)]) {
        let header = crate::agent::ThreadHeader {
            title: None,
            id: id.to_string(),
            goal: goal.to_string(),
            provider: "anthropic".to_string(),
            model: "m".to_string(),
            effort: None,
            created_ms: 1,
            origin: crate::agent::ThreadOrigin::Root,
            worktree: None,
            archived: false,
            orchestrate: false,
            wake_on_child_done: false,
            prompted_by_call: None,
        };
        let mut thread = AgentThread::new(id.to_string(), ".".to_string(), goal.to_string());
        store.create(&header, &thread).unwrap();
        for (role, text) in lines {
            thread.messages.push(Message {
                role: *role,
                content: vec![ContentBlock::Text {
                    text: (*text).to_string(),
                }],
                raw: None,
            });
        }
        store.save(&mut thread, 0).unwrap();
    }

    #[test]
    fn search_finds_saved_threads_by_transcript_or_goal() {
        let root = crate::scope::TestRepo::new("thread-search");
        let store = ThreadStore::new(&root);
        saved(
            &store,
            "a",
            "Fix the parser",
            &[
                (Role::User, "why does it crash?"),
                (Role::Assistant, "The lexer drops the last token."),
            ],
        );
        saved(&store, "b", "Docs", &[(Role::User, "rewrite the README")]);
        let reply = ThreadSearchHelpers::search(&root, "LEXER token").unwrap();
        assert_eq!(reply.hits.len(), 1);
        let hit = &reply.hits[0];
        assert_eq!((hit.id.as_str(), hit.in_name, hit.total), ("a", false, 1));
        assert_eq!(hit.matches[0].kind, "assistant");
        assert_eq!(hit.matches[0].snippet, "The lexer drops the last token.");
        let by_goal = ThreadSearchHelpers::search(&root, "parser").unwrap();
        assert_eq!(
            by_goal
                .hits
                .iter()
                .map(|h| (h.id.as_str(), h.in_name, h.total))
                .collect::<Vec<_>>(),
            vec![("a", true, 0)]
        );
        assert!(
            ThreadSearchHelpers::search(&root, "   ")
                .unwrap()
                .hits
                .is_empty()
        );
        assert!(
            ThreadSearchHelpers::search(&root, "nowhere")
                .unwrap()
                .hits
                .is_empty()
        );
    }
}
