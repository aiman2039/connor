use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReviewItemStatus {
    Unanswered,
    Answered,
    Edited,
    Locked,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewItem {
    pub id: String,
    pub title: String,
    pub prompt: String,
    pub options: Vec<String>,
    pub draft_answer: String,
    pub comments: Vec<String>,
    pub status: ReviewItemStatus,
    pub expanded_detail: Option<String>,
    #[serde(default)]
    pub target_files: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadMessage {
    pub id: String,
    pub role: String,
    pub text: String,
    pub scope_folder: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingWriteApproval {
    pub id: String,
    pub target_path: String,
    pub active_scope: String,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopedThread {
    pub id: String,
    pub title: String,
    pub scope_folder: String,
    pub goal: String,
    pub messages: Vec<ThreadMessage>,
    pub review_queue: Vec<ReviewItem>,
    pub active_item_index: usize,
    pub pending_write_approval: Option<PendingWriteApproval>,
    #[serde(skip)]
    pub approved_once_paths: BTreeSet<String>,
    #[serde(skip)]
    pub last_agents_hashes: BTreeMap<String, String>,
}

pub struct CreateThreadInput {
    pub title: String,
    pub scope_folder: String,
    pub goal: String,
}

pub struct StageItemUpdateInput {
    pub item_id: String,
    pub draft_answer: Option<String>,
    pub comment: Option<String>,
    pub locked: Option<bool>,
}

pub struct BisectHelpers;

impl BisectHelpers {
    #[must_use]
    pub fn new_thread(input: CreateThreadInput) -> ScopedThread {
        let initial_items = Self::default_queue_for_scope(&input);
        let CreateThreadInput {
            title,
            scope_folder,
            goal,
        } = input;
        let scope_label = Self::display_scope(&scope_folder);
        ScopedThread {
            id: Uuid::new_v4().to_string(),
            title,
            scope_folder: scope_folder.clone(),
            goal,
            messages: vec![ThreadMessage {
                id: Uuid::new_v4().to_string(),
                role: "assistant".to_string(),
                text: format!(
                    "Scoped thread ready for '{scope_label}'. Review items one by one in the queue on the right; answers stay in local memory until you click Submit Batch."
                ),
                scope_folder,
            }],
            review_queue: initial_items,
            active_item_index: 0,
            pending_write_approval: None,
            approved_once_paths: BTreeSet::new(),
            last_agents_hashes: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn display_scope(folder: &str) -> &str {
        if folder == "." { "repo root" } else { folder }
    }

    #[must_use]
    pub fn default_queue_for_scope(input: &CreateThreadInput) -> Vec<ReviewItem> {
        let CreateThreadInput {
            title: _,
            scope_folder,
            goal,
        } = input;
        let scope_label = Self::display_scope(scope_folder);
        let topic = if goal.trim().is_empty() {
            format!("component '{scope_label}'")
        } else {
            goal.trim().to_string()
        };
        let default_target = if scope_folder == "." {
            ".connor".to_string()
        } else {
            format!("{scope_folder}/.connor")
        };
        vec![
            ReviewItem {
                id: Uuid::new_v4().to_string(),
                title: format!("1. Scope boundary for {scope_label}"),
                prompt: format!(
                    "Confirm write boundary for {topic}: writes stay inside '{scope_label}' and reads are allowed repo-wide."
                ),
                options: vec![
                    "Keep strict folder write scope".to_string(),
                    "Allow writes to parent folder too".to_string(),
                    "Read-only exploration turn".to_string(),
                ],
                draft_answer: String::new(),
                comments: Vec::new(),
                status: ReviewItemStatus::Unanswered,
                expanded_detail: None,
                target_files: vec![default_target.clone()],
            },
            ReviewItem {
                id: Uuid::new_v4().to_string(),
                title: "2. Existing package reuse check".to_string(),
                prompt: format!(
                    "Which established crate/package should handle the core work for {topic} before writing custom code?"
                ),
                options: vec![
                    "Use workspace crates (openai-compat / anthropic-compat / credentials)"
                        .to_string(),
                    "Use standard ecosystem crates (axum / petgraph / tree-sitter / elkjs)"
                        .to_string(),
                    "No new dependencies needed".to_string(),
                ],
                draft_answer: String::new(),
                comments: Vec::new(),
                status: ReviewItemStatus::Unanswered,
                expanded_detail: None,
                target_files: vec![default_target.clone()],
            },
            ReviewItem {
                id: Uuid::new_v4().to_string(),
                title: "3. Verification & acceptance step".to_string(),
                prompt: format!(
                    "How should we verify {topic} once all implementation steps finish?"
                ),
                options: vec![
                    "Run cargo test + clippy + frontend build at the end".to_string(),
                    "Update .connor JSONC spec and inspect graph".to_string(),
                ],
                draft_answer: String::new(),
                comments: Vec::new(),
                status: ReviewItemStatus::Unanswered,
                expanded_detail: None,
                target_files: vec![default_target],
            },
        ]
    }

    /// Updates a single item's staged answer, comments, or lock status in memory without submitting the batch.
    pub fn stage_item_update(thread: &mut ScopedThread, input: StageItemUpdateInput) -> bool {
        let StageItemUpdateInput {
            item_id,
            draft_answer,
            comment,
            locked,
        } = input;
        let Some(item) = thread
            .review_queue
            .iter_mut()
            .find(|candidate| candidate.id == item_id)
        else {
            return false;
        };

        if let Some(answer) = draft_answer {
            let had_previous = !item.draft_answer.is_empty();
            item.draft_answer = answer.trim().to_string();
            if item.draft_answer.is_empty() {
                item.status = ReviewItemStatus::Unanswered;
            } else if had_previous {
                item.status = ReviewItemStatus::Edited;
            } else {
                item.status = ReviewItemStatus::Answered;
            }
        }

        if let Some(note) = comment {
            let trimmed = note.trim();
            if !trimmed.is_empty() {
                item.comments.push(trimmed.to_string());
                if item.status == ReviewItemStatus::Answered {
                    item.status = ReviewItemStatus::Edited;
                }
            }
        }

        if let Some(is_locked) = locked {
            if is_locked {
                item.status = ReviewItemStatus::Locked;
            } else if item.draft_answer.is_empty() {
                item.status = ReviewItemStatus::Unanswered;
            } else {
                item.status = ReviewItemStatus::Answered;
            }
        }

        true
    }

    /// Replaces item `item_id` with newly bisected sub-items from a live stateless side-call.
    pub fn replace_item_with_subitems(
        thread: &mut ScopedThread,
        item_id: &str,
        subitems: Vec<ReviewItem>,
    ) -> bool {
        if subitems.is_empty() {
            return false;
        }
        let Some(pos) = thread
            .review_queue
            .iter()
            .position(|candidate| candidate.id == item_id)
        else {
            return false;
        };
        thread.review_queue.splice(pos..=pos, subitems);
        thread.active_item_index = pos;
        true
    }

    /// Deterministic fallback when bisecting a single item in memory without submitting the batch.
    pub fn bisect_item_in_place(
        thread: &mut ScopedThread,
        item_id: &str,
        sub_question: Option<&str>,
    ) -> bool {
        let Some(pos) = thread
            .review_queue
            .iter()
            .position(|candidate| candidate.id == item_id)
        else {
            return false;
        };

        let current = thread.review_queue[pos].clone();
        let focus_note = sub_question
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .unwrap_or("Clarify edge cases and concrete interface before locking.");

        thread.review_queue[pos].expanded_detail = Some(format!(
            "Expanded (stateless side-call, not submitted to main thread): {focus_note}"
        ));
        thread.review_queue[pos].title = format!("{} (Part A: Core)", current.title);

        let part_b = ReviewItem {
            id: Uuid::new_v4().to_string(),
            title: format!("{} (Part B: Follow-up)", current.title),
            prompt: format!("Bisected from '{}': {focus_note}", current.title),
            options: vec![
                "Approve default".to_string(),
                "Keep minimal for MVP".to_string(),
                "Defer to next iteration".to_string(),
            ],
            draft_answer: String::new(),
            comments: Vec::new(),
            status: ReviewItemStatus::Unanswered,
            expanded_detail: None,
            target_files: current.target_files,
        };

        thread.review_queue.insert(pos + 1, part_b);
        thread.active_item_index = pos;
        true
    }

    /// Commits all staged answers in the review queue at once into the thread history.
    pub fn submit_staged_batch(
        thread: &mut ScopedThread,
        latest_agents_chain: &[(String, String, String)],
    ) -> (String, Vec<String>) {
        for (rel_path, _content, sha) in latest_agents_chain {
            if let Some(prev_sha) = thread.last_agents_hashes.get(rel_path)
                && prev_sha != sha
            {
                thread.messages.push(ThreadMessage {
                    id: Uuid::new_v4().to_string(),
                    role: "system_note".to_string(),
                    text: format!("Rules for '{rel_path}' changed; system prompt updated."),
                    scope_folder: thread.scope_folder.clone(),
                });
            }
            thread
                .last_agents_hashes
                .insert(rel_path.clone(), sha.clone());
        }

        let mut summary_lines = Vec::new();
        let mut locked_specs = Vec::new();
        for (idx, item) in thread.review_queue.iter().enumerate() {
            let ans = if item.draft_answer.is_empty() {
                "(unanswered)"
            } else {
                &item.draft_answer
            };
            let comments_suffix = if item.comments.is_empty() {
                String::new()
            } else {
                format!(" [comments: {}]", item.comments.join("; "))
            };
            let line = format!("{}. {}: {}{}", idx + 1, item.title, ans, comments_suffix);
            summary_lines.push(line.clone());
            if !item.draft_answer.is_empty() {
                locked_specs.push(format!("{}: {}", item.title, item.draft_answer));
            }
        }

        let compiled_batch = summary_lines.join("\n");
        thread.messages.push(ThreadMessage {
            id: Uuid::new_v4().to_string(),
            role: "user".to_string(),
            text: format!("Submitted staged review batch:\n{compiled_batch}"),
            scope_folder: thread.scope_folder.clone(),
        });

        for item in &mut thread.review_queue {
            if !item.draft_answer.is_empty() {
                item.status = ReviewItemStatus::Locked;
            }
        }

        thread.messages.push(ThreadMessage {
            id: Uuid::new_v4().to_string(),
            role: "assistant".to_string(),
            text: format!(
                "Batch committed ({} items locked in scope '{}') and saved to '{}/.connor'.",
                thread.review_queue.len(),
                thread.scope_folder,
                thread.scope_folder
            ),
            scope_folder: thread.scope_folder.clone(),
        });

        (compiled_batch, locked_specs)
    }
}
