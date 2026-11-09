//! The One-by-One review queue (`/bisect`, #263 P2), shared by the web routes
//! (`/threads/{id}/chat`, `…/bisect/expand`, `…/bisect/submit`) and `connor tui`.
//!
//! The queue lives in the web server's scoped threads (`.connor-state/web.json`). The
//! terminal UI reads and writes that file directly ([`QueueHelpers::open_scope`],
//! [`QueueHelpers::save_thread`]); a running `connor serve` keeps its own copy, so use
//! one surface at a time.

use std::path::Path;

use serde_json::{Value, json};
use uuid::Uuid;

use super::RouteHelpers;
use super::persist::{PersistHelpers, WebSnapshot};
use crate::bisect::{
    BisectHelpers, CreateThreadInput, PendingWriteApproval, ReviewItem, ReviewItemStatus,
    ScopedThread, ThreadMessage,
};
use crate::config::{CompilePromptInput, ConfigHelpers, HarnessConfig};
use crate::error::BackendError;
use crate::llm::{JsonAskInput, ModelClient, StructuredHelpers};
use crate::scope::{
    ComponentStatus, ConnorMetaLock, META_FILE, ScopeHelpers, WriteCheckInput, WriteGateDecision,
};

const QUEUE_MAX_TOKENS: u32 = 8_000;

/// Input for [`QueueHelpers::ask_items`].
pub struct AskItemsInput<'a> {
    pub client: &'a ModelClient,
    pub model: &'a str,
    pub workspace_root: &'a Path,
    pub thread: &'a ScopedThread,
    /// What the items are about (a user request, or the agent thread's goal).
    pub request: &'a str,
}

/// Input for [`QueueHelpers::ask_subitems`].
pub struct AskSubitemsInput<'a> {
    pub client: &'a ModelClient,
    pub model: &'a str,
    pub workspace_root: &'a Path,
    pub thread: &'a ScopedThread,
    pub item: &'a ReviewItem,
    pub question: Option<&'a str>,
}

/// Items the model proposed, and its one-line reply.
#[derive(Clone, Debug, Default)]
pub struct ProposedItems {
    pub reply: String,
    pub items: Vec<ReviewItem>,
}

pub struct QueueHelpers;

impl QueueHelpers {
    /// The system prompt of a queue ask: harness rules, goal, scope and its AGENTS.md chain.
    fn system_prompt(root: &Path, thread: &ScopedThread, config: &HarnessConfig) -> String {
        let chain = ScopeHelpers::collect_agents_chain(root, &thread.scope_folder);
        let pairs: Vec<(String, String)> = chain.into_iter().map(|(p, c, _)| (p, c)).collect();
        ConfigHelpers::compile_system_prompt(&CompilePromptInput {
            config,
            goal: &thread.goal,
            scope_folder: &thread.scope_folder,
            agents_chain: &pairs,
        })
    }

    pub(super) fn items_schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "assistantReply": { "type": "string" },
                "items": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "title": { "type": "string" },
                            "prompt": { "type": "string" },
                            "options": { "type": "array", "items": { "type": "string" } },
                            "targetFiles": { "type": "array", "items": { "type": "string" } }
                        },
                        "required": ["title", "prompt", "options", "targetFiles"]
                    }
                }
            },
            "required": ["assistantReply", "items"]
        })
    }

    pub(super) fn items_prompt(scope: &str, request: &str) -> String {
        format!(
            "User request in scope '{scope}': {}\nBreak your proposal into 2-4 discrete One-by-One review items so the human can review them one at a time before execution.",
            request.trim()
        )
    }

    /// Review items from the model's reply, numbered from `next_index`.
    pub(super) fn parse_items(value: &Value, next_index: usize) -> ProposedItems {
        let reply = value
            .get("assistantReply")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let items = Self::array(value, "items")
            .iter()
            .enumerate()
            .map(|(offset, item)| ReviewItem {
                id: Uuid::new_v4().to_string(),
                title: format!(
                    "{}. {}",
                    next_index + offset,
                    Self::text(item, "title").unwrap_or("Review item")
                ),
                prompt: Self::text(item, "prompt").unwrap_or_default().to_string(),
                options: Self::options(item, &["Approve", "Revise", "Skip"]),
                draft_answer: String::new(),
                comments: Vec::new(),
                status: ReviewItemStatus::Unanswered,
                expanded_detail: None,
                target_files: Self::strings(item, "targetFiles"),
            })
            .collect();
        ProposedItems { reply, items }
    }

    /// The item shown when the model gave none.
    pub(super) fn fallback_item(scope: &str, request: &str, next_index: usize) -> ReviewItem {
        let default_file = if scope == "." {
            META_FILE.to_string()
        } else {
            format!("{scope}/{META_FILE}")
        };
        ReviewItem {
            id: Uuid::new_v4().to_string(),
            title: format!("{next_index}. Scoped step for '{scope}'"),
            prompt: format!(
                "Proposed action in '{scope}' for \"{}\": confirm before execution.",
                request.trim()
            ),
            options: vec![
                format!("Approve and lock in {META_FILE}"),
                "Keep in-memory only".to_string(),
                "Split into smaller steps".to_string(),
            ],
            draft_answer: String::new(),
            comments: Vec::new(),
            status: ReviewItemStatus::Unanswered,
            expanded_detail: None,
            target_files: vec![default_file],
        }
    }

    pub(super) fn subitems_schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "subitems": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "title": { "type": "string" },
                            "prompt": { "type": "string" },
                            "options": { "type": "array", "items": { "type": "string" } }
                        },
                        "required": ["title", "prompt", "options"]
                    }
                }
            },
            "required": ["subitems"]
        })
    }

    pub(super) fn subitems_prompt(item: &ReviewItem, question: Option<&str>) -> String {
        format!(
            "Stateless side-call: split this single review item into 2 smaller sub-items without changing any other items.\nItem: {} — {}\nUser question: {}",
            item.title,
            item.prompt,
            question.unwrap_or("Break into smaller steps")
        )
    }

    /// Sub-items of `item` from the model's reply; they keep its target files.
    pub(super) fn parse_subitems(value: &Value, item: &ReviewItem) -> Vec<ReviewItem> {
        Self::array(value, "subitems")
            .iter()
            .map(|sub| ReviewItem {
                id: Uuid::new_v4().to_string(),
                title: Self::text(sub, "title").unwrap_or("Sub-step").to_string(),
                prompt: Self::text(sub, "prompt").unwrap_or_default().to_string(),
                options: Self::options(sub, &["Approve", "Skip"]),
                draft_answer: String::new(),
                comments: Vec::new(),
                status: ReviewItemStatus::Unanswered,
                expanded_detail: Some(
                    "Bisected via stateless side-call (not submitted to main thread)".to_string(),
                ),
                target_files: item.target_files.clone(),
            })
            .collect()
    }

    /// Asks `client` for review items about `request`; the fallback item when the model
    /// fails or proposes none (the reply then says why).
    pub async fn ask_items(input: AskItemsInput<'_>) -> ProposedItems {
        let AskItemsInput {
            client,
            model,
            workspace_root,
            thread,
            request,
        } = input;
        let next_index = thread.review_queue.len() + 1;
        let system = Self::system_prompt(workspace_root, thread, &HarnessConfig::default());
        let asked = StructuredHelpers::ask_json(&JsonAskInput {
            client,
            model,
            system: &system,
            user: &Self::items_prompt(&thread.scope_folder, request),
            schema: &Self::items_schema(),
            max_tokens: QUEUE_MAX_TOKENS,
        })
        .await;
        let mut proposed = match asked {
            Ok(value) => Self::parse_items(&value, next_index),
            Err(err) => ProposedItems {
                reply: format!("Model unavailable ({err}); default review item shown."),
                items: Vec::new(),
            },
        };
        if proposed.items.is_empty() {
            proposed.items = vec![Self::fallback_item(
                &thread.scope_folder,
                request,
                next_index,
            )];
        }
        proposed
    }

    /// Asks `client` to split `item`; empty when the model fails (the caller then splits
    /// it in place with [`BisectHelpers::bisect_item_in_place`]).
    pub async fn ask_subitems(input: AskSubitemsInput<'_>) -> Vec<ReviewItem> {
        let AskSubitemsInput {
            client,
            model,
            workspace_root,
            thread,
            item,
            question,
        } = input;
        let system = Self::system_prompt(workspace_root, thread, &HarnessConfig::default());
        StructuredHelpers::ask_json(&JsonAskInput {
            client,
            model,
            system: &system,
            user: &Self::subitems_prompt(item, question),
            schema: &Self::subitems_schema(),
            max_tokens: QUEUE_MAX_TOKENS,
        })
        .await
        .map(|value| Self::parse_subitems(&value, item))
        .unwrap_or_default()
    }

    /// Adds proposed items to the queue with the assistant's reply; selects the first new one.
    pub fn add_items(thread: &mut ScopedThread, proposed: ProposedItems) -> usize {
        let ProposedItems { reply, items } = proposed;
        let first_new = thread.review_queue.len();
        let added = items.len();
        thread.review_queue.extend(items);
        thread.active_item_index = first_new;
        let scope = thread.scope_folder.clone();
        let text = if reply.trim().is_empty() {
            format!("Added {added} item(s) to the One-by-One review queue (scope '{scope}').")
        } else {
            format!("{reply} ({added} item(s) added to One-by-One queue for '{scope}').")
        };
        thread.messages.push(ThreadMessage {
            id: Uuid::new_v4().to_string(),
            role: "assistant".to_string(),
            text,
            scope_folder: scope,
        });
        added
    }

    /// Submit Batch: pauses (returns `false`, `pending_write_approval` set) when an
    /// answered item targets a file outside the scope; otherwise logs the answers,
    /// commits the batch and saves the locked specs in the scope's `.connor.jsonc`. A failed
    /// save leaves the thread as it was, so the user can submit again.
    pub fn submit(root: &Path, thread: &mut ScopedThread) -> Result<bool, BackendError> {
        if Self::gate_targets(root, thread) {
            return Ok(false);
        }
        let chain = ScopeHelpers::collect_agents_chain(root, &thread.scope_folder);
        let mut submitted = thread.clone();
        let (_batch, locked_specs) = BisectHelpers::submit_staged_batch(&mut submitted, &chain);
        Self::save_locked_specs(root, &thread.scope_folder, locked_specs)?;
        RouteHelpers::record_legacy_review_answers(root, thread);
        *thread = submitted;
        Ok(true)
    }

    fn save_locked_specs(
        root: &Path,
        scope_folder: &str,
        locked_specs: Vec<String>,
    ) -> Result<(), BackendError> {
        if locked_specs.is_empty() {
            return Ok(());
        }
        let lock = ConnorMetaLock::acquire(root, scope_folder)?;
        let mut existing = lock.read()?.unwrap_or_default();
        for spec_line in locked_specs {
            if !existing.spec.contains(&spec_line) {
                existing.spec.push(spec_line);
            }
        }
        existing.status = Some(ComponentStatus::Approved);
        lock.save(&existing)
    }

    /// The scoped thread for `scope` from `.connor-state/web.json`; a new one (saved) when
    /// there is none. For `connor tui`.
    pub fn open_scope(root: &Path, scope: &str, goal: &str) -> Result<ScopedThread, BackendError> {
        let scope = ScopeHelpers::normalize_rel_folder(scope);
        let mut snapshot = PersistHelpers::load(root).unwrap_or_default();
        if let Some(found) = snapshot.threads.iter().find(|t| t.scope_folder == scope) {
            return Ok(found.clone());
        }
        let created = BisectHelpers::new_thread(CreateThreadInput {
            title: format!("Scope: {}", BisectHelpers::display_scope(&scope)),
            scope_folder: scope,
            goal: goal.to_string(),
        });
        snapshot.threads.push(created.clone());
        Self::write(root, &snapshot)?;
        Ok(created)
    }

    /// Saves `thread` into `.connor-state/web.json` (replaces the one with its id).
    pub fn save_thread(root: &Path, thread: &ScopedThread) -> Result<(), BackendError> {
        let mut snapshot = PersistHelpers::load(root).unwrap_or_default();
        match snapshot.threads.iter_mut().find(|t| t.id == thread.id) {
            Some(slot) => *slot = thread.clone(),
            None => snapshot.threads.push(thread.clone()),
        }
        Self::write(root, &snapshot)
    }

    fn write(root: &Path, snapshot: &WebSnapshot) -> Result<(), BackendError> {
        let json = serde_json::to_string(snapshot).map_err(|err| BackendError::Provider {
            reason: format!("cannot encode the web state: {err}"),
        })?;
        PersistHelpers::save(root, &json).map_err(|source| BackendError::Io {
            path: PersistHelpers::path(root).display().to_string(),
            source,
        })
    }

    /// Sets a pending approval for the first answered target outside the scope.
    fn gate_targets(root: &Path, thread: &mut ScopedThread) -> bool {
        let candidates: Vec<String> = thread
            .review_queue
            .iter()
            .filter(|item| !item.draft_answer.is_empty())
            .flat_map(|item| item.target_files.clone())
            .collect();
        for file_path in candidates {
            let decision = ScopeHelpers::check_write_gate(&WriteCheckInput {
                workspace_root: root,
                active_scope_folder: &thread.scope_folder,
                candidate_path: &file_path,
                approved_once_paths: &thread.approved_once_paths,
            });
            if let WriteGateDecision::RequiresApproval {
                target_path,
                active_scope,
                reason,
            } = decision
            {
                thread.pending_write_approval = Some(PendingWriteApproval {
                    id: Uuid::new_v4().to_string(),
                    target_path: target_path.clone(),
                    active_scope: active_scope.clone(),
                    reason,
                });
                thread.messages.push(ThreadMessage {
                    id: Uuid::new_v4().to_string(),
                    role: "system_note".to_string(),
                    text: format!(
                        "Submit Batch paused: target file '{target_path}' is outside scope '{active_scope}'. Approve to proceed."
                    ),
                    scope_folder: thread.scope_folder.clone(),
                });
                return true;
            }
        }
        false
    }

    fn array<'v>(value: &'v Value, key: &str) -> &'v [Value] {
        value
            .get(key)
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    fn text<'v>(value: &'v Value, key: &str) -> Option<&'v str> {
        value.get(key).and_then(Value::as_str)
    }

    fn strings(value: &Value, key: &str) -> Vec<String> {
        Self::array(value, key)
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    }

    /// The item's options, or `default` when it has none.
    fn options(value: &Value, default: &[&str]) -> Vec<String> {
        let options = Self::strings(value, "options");
        if options.is_empty() {
            default.iter().map(|o| (*o).to_string()).collect()
        } else {
            options
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> std::path::PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "connor-queue-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a")).unwrap();
        dir
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_spec_save_fails_the_submit_and_keeps_the_thread() {
        use std::os::unix::fs::PermissionsExt;
        let root = root();
        std::fs::write(root.join("a/.connor.jsonc"), r#"{ "title": "A" }"#).unwrap();
        let mut thread = QueueHelpers::open_scope(&root, "a", "goal").unwrap();
        let mut item = QueueHelpers::fallback_item("a", "x", 1);
        item.draft_answer = "yes".to_string();
        item.target_files = Vec::new();
        thread.review_queue = vec![item];
        let before = thread.messages.len();

        let dir = root.join("a");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let failed = QueueHelpers::submit(&root, &mut thread);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();

        assert!(failed.is_err(), "the save error reaches the caller");
        assert_eq!(thread.messages.len(), before, "the batch is not committed");
        assert_eq!(thread.review_queue[0].draft_answer, "yes");
        assert!(QueueHelpers::submit(&root, &mut thread).unwrap());
        let meta = ScopeHelpers::read_connor_meta(&root, "a").unwrap().unwrap();
        assert_eq!(meta.spec.len(), 1, "{:?}", meta.spec);
        assert_eq!(meta.status, Some(ComponentStatus::Approved));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn parsed_items_are_numbered_and_get_default_options() {
        let value = json!({
            "assistantReply": "ok",
            "items": [
                { "title": "One", "prompt": "p", "options": [], "targetFiles": ["a/x"] },
                { "prompt": "q", "options": ["y"], "targetFiles": [] }
            ]
        });
        let proposed = QueueHelpers::parse_items(&value, 3);
        assert_eq!(proposed.reply, "ok");
        let titles: Vec<&str> = proposed.items.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(titles, ["3. One", "4. Review item"]);
        assert_eq!(proposed.items[0].options, ["Approve", "Revise", "Skip"]);
        assert_eq!(proposed.items[0].target_files, ["a/x"]);
        let fallback = QueueHelpers::fallback_item("a", " do it ", 1);
        assert_eq!(fallback.target_files, ["a/.connor.jsonc"]);
        assert!(fallback.prompt.contains("\"do it\""));
    }

    #[test]
    fn scope_queues_round_trip_through_the_web_state_file() {
        let root = root();
        let first = QueueHelpers::open_scope(&root, "a/", "goal").unwrap();
        assert_eq!(first.scope_folder, "a");
        assert_eq!(first.title, "Scope: a");
        let mut again = QueueHelpers::open_scope(&root, "a", "other").unwrap();
        assert_eq!(again.id, first.id, "one queue per scope");
        let added = QueueHelpers::add_items(
            &mut again,
            ProposedItems {
                reply: String::new(),
                items: vec![QueueHelpers::fallback_item("a", "x", 1)],
            },
        );
        assert_eq!(added, 1);
        QueueHelpers::save_thread(&root, &again).unwrap();
        let loaded = PersistHelpers::load(&root).unwrap();
        assert_eq!(loaded.threads.len(), 1);
        assert_eq!(loaded.threads[0].review_queue.len(), 1);
        let last = loaded.threads[0].messages.last().unwrap();
        assert!(last.text.contains("Added 1 item(s)"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
