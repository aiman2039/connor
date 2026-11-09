//! The legacy review-thread API: threads, chat turns, write approval, and the bisect queue.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use serde::Deserialize;
use uuid::Uuid;

use super::usage::{RecordUsageInput, UsageHelpers};
use super::{ProposedItems, QueueHelpers, RouteHelpers, SharedState};
use crate::bisect::{
    BisectHelpers, CreateThreadInput, PendingWriteApproval, ScopedThread, StageItemUpdateInput,
    ThreadMessage,
};
use crate::config::{CompilePromptInput, ConfigHelpers, HarnessConfig};
use crate::error::BackendError;
use crate::scope::{ScopeHelpers, WriteCheckInput, WriteGateDecision};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateThreadBody {
    pub title: String,
    pub scope_folder: String,
    #[serde(default)]
    pub goal: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatTurnBody {
    pub message: String,
    #[serde(default)]
    pub target_write_path: Option<String>,
    #[serde(default)]
    pub config: HarnessConfig,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteApprovalBody {
    /// `"allow_once"`, `"widen_scope"`, or `"deny"`.
    pub decision: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageBisectBody {
    pub item_id: String,
    pub draft_answer: Option<String>,
    pub comment: Option<String>,
    pub locked: Option<bool>,
    pub active_item_index: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpandBisectBody {
    pub item_id: String,
    pub question: Option<String>,
    #[serde(default)]
    pub config: HarnessConfig,
}

impl RouteHelpers {
    pub(super) async fn list_threads(
        State(state): State<Arc<SharedState>>,
    ) -> Json<Vec<ScopedThread>> {
        let threads = state.threads.read().await;
        Json(threads.clone())
    }

    pub(super) async fn create_thread(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<CreateThreadBody>,
    ) -> Json<ScopedThread> {
        let normalized_scope = ScopeHelpers::normalize_rel_folder(&body.scope_folder);
        let mut threads = state.threads.write().await;
        if let Some(existing) = threads
            .iter()
            .find(|t| t.scope_folder == normalized_scope)
            .cloned()
        {
            return Json(existing);
        }
        let created = BisectHelpers::new_thread(CreateThreadInput {
            title: body.title,
            scope_folder: normalized_scope,
            goal: body.goal,
        });
        threads.push(created.clone());
        Json(created)
    }

    pub(super) async fn chat_turn(
        State(state): State<Arc<SharedState>>,
        AxumPath(thread_id): AxumPath<String>,
        Json(body): Json<ChatTurnBody>,
    ) -> Result<Json<ScopedThread>, BackendError> {
        let mut threads = state.threads.write().await;
        let thread = threads
            .iter_mut()
            .find(|t| t.id == thread_id)
            .ok_or_else(|| BackendError::NotFound {
                item: format!("thread {thread_id}"),
            })?;

        // 1. Check write gate if the turn requests writing a path
        if let Some(candidate_path) = &body.target_write_path {
            let decision = ScopeHelpers::check_write_gate(&WriteCheckInput {
                workspace_root: &state.workspace_root,
                active_scope_folder: &thread.scope_folder,
                candidate_path,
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
                    reason: reason.clone(),
                });
                thread.messages.push(ThreadMessage {
                    id: Uuid::new_v4().to_string(),
                    role: "system_note".to_string(),
                    text: format!(
                        "Turn paused: write to '{target_path}' is outside active scope '{active_scope}'. Waiting for your approval."
                    ),
                    scope_folder: thread.scope_folder.clone(),
                });
                return Ok(Json(thread.clone()));
            }
        }

        // 2. Rebuild system prompt with fresh AGENTS.md chain and record change notes if hashes changed
        let raw_chain =
            ScopeHelpers::collect_agents_chain(&state.workspace_root, &thread.scope_folder);
        for (rel_path, _content, sha) in &raw_chain {
            if let Some(prev_sha) = thread.last_agents_hashes.get(rel_path)
                && prev_sha != sha
            {
                thread.messages.push(ThreadMessage {
                    id: Uuid::new_v4().to_string(),
                    role: "system_note".to_string(),
                    text: format!("Rules for '{rel_path}' changed; rebuilt in system prompt."),
                    scope_folder: thread.scope_folder.clone(),
                });
            }
            thread
                .last_agents_hashes
                .insert(rel_path.clone(), sha.clone());
        }

        let pairs: Vec<(String, String)> = raw_chain
            .iter()
            .map(|(p, c, _)| (p.clone(), c.clone()))
            .collect();
        let compiled_system = ConfigHelpers::compile_system_prompt(&CompilePromptInput {
            config: &body.config,
            goal: &thread.goal,
            scope_folder: &thread.scope_folder,
            agents_chain: &pairs,
        });

        thread.messages.push(ThreadMessage {
            id: Uuid::new_v4().to_string(),
            role: "user".to_string(),
            text: body.message.clone(),
            scope_folder: thread.scope_folder.clone(),
        });

        // 3. Generate structured One-by-One review items with the model (deterministic fallback)
        let scope_folder = thread.scope_folder.clone();
        let thread_goal = thread.goal.clone();
        let next_idx = thread.review_queue.len() + 1;
        drop(threads);

        let mut proposed = ProposedItems::default();
        let mut answered = None;
        if ConfigHelpers::uses_model(&body.config.source) {
            let user_prompt = QueueHelpers::items_prompt(&scope_folder, &body.message);
            let schema = QueueHelpers::items_schema();
            match Self::ask_model_as(
                &state,
                body.config.model.as_ref(),
                &compiled_system,
                &user_prompt,
                &schema,
            )
            .await
            {
                Err(reason) => {
                    proposed.reply =
                        format!("Model unavailable ({reason}); default review items shown.");
                }
                Ok(call) => {
                    proposed = QueueHelpers::parse_items(&call.value, next_idx);
                    answered = Some(call);
                }
            }
        }
        if proposed.items.is_empty() {
            proposed.items.push(QueueHelpers::fallback_item(
                &scope_folder,
                &body.message,
                next_idx,
            ));
        }
        let ProposedItems {
            reply: assistant_summary,
            items: generated_items,
        } = proposed;

        let mut threads = state.threads.write().await;
        let thread = threads
            .iter_mut()
            .find(|t| t.id == thread_id)
            .ok_or_else(|| BackendError::NotFound {
                item: format!("thread {thread_id}"),
            })?;

        let first_new_index = thread.review_queue.len();
        let added_count = generated_items.len();
        thread.review_queue.extend(generated_items);
        thread.active_item_index = first_new_index;

        let reply_text = if assistant_summary.trim().is_empty() {
            format!(
                "Added {added_count} item(s) to the One-by-One review queue (scope '{scope_folder}', {} AGENTS.md file(s) active in system prompt).",
                raw_chain.len()
            )
        } else {
            format!(
                "{assistant_summary} ({added_count} item(s) added to One-by-One queue for '{scope_folder}')."
            )
        };

        thread.messages.push(ThreadMessage {
            id: Uuid::new_v4().to_string(),
            role: "assistant".to_string(),
            text: reply_text,
            scope_folder: thread.scope_folder.clone(),
        });

        let updated_thread = thread.clone();
        drop(threads);

        let _ = thread_goal;
        let model_name = answered
            .as_ref()
            .map_or_else(|| Self::default_label(&state), |call| call.label.clone());
        let usage = UsageHelpers::record(&RecordUsageInput {
            model: &model_name,
            source: &body.config.source,
            scope_folder: &updated_thread.scope_folder,
            compiled_system_prompt: &compiled_system,
            agents_chain: &raw_chain,
            actual: answered.as_ref().map(|call| call.usage),
        });
        state.usage_logs.write().await.push(usage);

        Ok(Json(updated_thread))
    }

    pub(super) async fn approve_write(
        State(state): State<Arc<SharedState>>,
        AxumPath(thread_id): AxumPath<String>,
        Json(body): Json<WriteApprovalBody>,
    ) -> Result<Json<ScopedThread>, BackendError> {
        let mut threads = state.threads.write().await;
        let thread = threads
            .iter_mut()
            .find(|t| t.id == thread_id)
            .ok_or_else(|| BackendError::NotFound {
                item: format!("thread {thread_id}"),
            })?;

        let Some(pending) = thread.pending_write_approval.take() else {
            return Ok(Json(thread.clone()));
        };

        let note = match body.decision.as_str() {
            "allow_once" => {
                thread
                    .approved_once_paths
                    .insert(pending.target_path.clone());
                format!(
                    "Approved write once for '{}'. Scope stays '{}'.",
                    pending.target_path, thread.scope_folder
                )
            }
            "widen_scope" => {
                let new_scope = pending
                    .target_path
                    .rsplit_once('/')
                    .map_or_else(|| ".".to_string(), |(dir, _)| dir.to_string());
                thread.scope_folder = ScopeHelpers::normalize_rel_folder(&new_scope);
                format!(
                    "Widened thread scope to '{}' to cover '{}'.",
                    thread.scope_folder, pending.target_path
                )
            }
            _ => format!("Denied out-of-scope write to '{}'.", pending.target_path),
        };

        thread.messages.push(ThreadMessage {
            id: Uuid::new_v4().to_string(),
            role: "system_note".to_string(),
            text: note,
            scope_folder: thread.scope_folder.clone(),
        });

        Ok(Json(thread.clone()))
    }

    pub(super) async fn stage_bisect(
        State(state): State<Arc<SharedState>>,
        AxumPath(thread_id): AxumPath<String>,
        Json(body): Json<StageBisectBody>,
    ) -> Result<Json<ScopedThread>, BackendError> {
        let mut threads = state.threads.write().await;
        let thread = threads
            .iter_mut()
            .find(|t| t.id == thread_id)
            .ok_or_else(|| BackendError::NotFound {
                item: format!("thread {thread_id}"),
            })?;

        let _ = BisectHelpers::stage_item_update(
            thread,
            StageItemUpdateInput {
                item_id: body.item_id,
                draft_answer: body.draft_answer,
                comment: body.comment,
                locked: body.locked,
            },
        );
        if let Some(idx) = body.active_item_index
            && idx < thread.review_queue.len()
        {
            thread.active_item_index = idx;
        }
        Ok(Json(thread.clone()))
    }

    pub(super) async fn expand_bisect(
        State(state): State<Arc<SharedState>>,
        AxumPath(thread_id): AxumPath<String>,
        Json(body): Json<ExpandBisectBody>,
    ) -> Result<Json<ScopedThread>, BackendError> {
        let (target_item, scope_folder, goal) = {
            let threads = state.threads.read().await;
            let thread = threads.iter().find(|t| t.id == thread_id).ok_or_else(|| {
                BackendError::NotFound {
                    item: format!("thread {thread_id}"),
                }
            })?;
            let item = thread
                .review_queue
                .iter()
                .find(|i| i.id == body.item_id)
                .cloned();
            (item, thread.scope_folder.clone(), thread.goal.clone())
        };

        let mut live_subitems = Vec::new();
        if ConfigHelpers::uses_model(&body.config.source)
            && let Some(item) = &target_item
        {
            let raw_chain =
                ScopeHelpers::collect_agents_chain(&state.workspace_root, &scope_folder);
            let pairs: Vec<(String, String)> = raw_chain
                .iter()
                .map(|(p, c, _)| (p.clone(), c.clone()))
                .collect();
            let system_prompt = ConfigHelpers::compile_system_prompt(&CompilePromptInput {
                config: &body.config,
                goal: &goal,
                scope_folder: &scope_folder,
                agents_chain: &pairs,
            });
            let schema = QueueHelpers::subitems_schema();
            let user_prompt = QueueHelpers::subitems_prompt(item, body.question.as_deref());
            if let Ok(val) = Self::ask_model(&state, &system_prompt, &user_prompt, &schema).await {
                live_subitems = QueueHelpers::parse_subitems(&val, item);
            }
        }

        let mut threads = state.threads.write().await;
        let thread = threads
            .iter_mut()
            .find(|t| t.id == thread_id)
            .ok_or_else(|| BackendError::NotFound {
                item: format!("thread {thread_id}"),
            })?;

        if live_subitems.is_empty() {
            let _ = BisectHelpers::bisect_item_in_place(
                thread,
                &body.item_id,
                body.question.as_deref(),
            );
        } else {
            let _ = BisectHelpers::replace_item_with_subitems(thread, &body.item_id, live_subitems);
        }
        Ok(Json(thread.clone()))
    }

    pub(super) async fn submit_bisect(
        State(state): State<Arc<SharedState>>,
        AxumPath(thread_id): AxumPath<String>,
    ) -> Result<Json<ScopedThread>, BackendError> {
        let mut threads = state.threads.write().await;
        let thread = threads
            .iter_mut()
            .find(|t| t.id == thread_id)
            .ok_or_else(|| BackendError::NotFound {
                item: format!("thread {thread_id}"),
            })?;

        QueueHelpers::submit(&state.workspace_root, thread)?;
        Ok(Json(thread.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::super::PersistHelpers;
    use super::super::tests::{call, feedback, repo, scripted};
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn chat_turn_adds_model_review_items() {
        let reply = r#"{"assistantReply":"Plan ready","items":[
            {"title":"Add test","prompt":"Write a test","options":["Approve"],"targetFiles":["a.rs"]},
            {"title":"Fix bug","prompt":"Fix it","options":[],"targetFiles":[]}]}"#;
        let state = SharedState::new(repo(), scripted(&[reply]));
        let thread_id = state.threads.read().await[0].id.clone();
        let thread = RouteHelpers::chat_turn(
            State(state),
            AxumPath(thread_id),
            Json(ChatTurnBody {
                message: "do it".to_string(),
                target_write_path: None,
                config: HarnessConfig::default(),
            }),
        )
        .await
        .unwrap()
        .0;
        // The queue starts empty; the model's items are numbered from 1.
        let added = &thread.review_queue[..];
        let titles: Vec<&str> = added.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(titles, ["1. Add test", "2. Fix bug"]);
        assert_eq!(added[1].options, ["Approve", "Revise", "Skip"]);
    }

    #[tokio::test]
    async fn web_state_survives_a_restart() {
        let root = repo();
        let state = SharedState::new(root.clone(), Err("no model".to_string()));
        let created = RouteHelpers::create_thread(
            State(Arc::clone(&state)),
            Json(CreateThreadBody {
                title: "Saved".to_string(),
                scope_folder: "a".to_string(),
                goal: "g".to_string(),
            }),
        )
        .await
        .0;
        let json = PersistHelpers::snapshot(&state).await.unwrap();
        std::fs::create_dir_all(root.join(".connor-state")).unwrap();
        std::fs::write(PersistHelpers::path(&root), json).unwrap();
        let restarted = SharedState::new(root, Err("no model".to_string()));
        let threads = restarted.threads.read().await;
        assert!(
            threads
                .iter()
                .any(|t| t.id == created.id && t.title == "Saved")
        );
        assert_eq!(
            threads.len(),
            2,
            "main thread + saved thread, no duplicate main thread"
        );
    }

    #[tokio::test]
    async fn unknown_threads_are_not_found() {
        let state = SharedState::new(repo(), Err("no model".to_string()));
        let (status, body) = call(state, "POST", "/api/threads/nope/bisect/submit", None).await;
        assert_eq!(status, axum::http::StatusCode::NOT_FOUND, "{body}");
    }

    #[tokio::test]
    async fn submitted_review_answers_are_logged() {
        let state = SharedState::new(repo(), Err("no model".to_string()));
        let (thread_id, item_id, title) = {
            let mut threads = state.threads.write().await;
            threads[0].review_queue.push(crate::bisect::ReviewItem {
                id: "item-1".to_string(),
                title: "1. Scope".to_string(),
                prompt: "Keep the scope?".to_string(),
                options: vec!["Approve".to_string()],
                draft_answer: String::new(),
                comments: Vec::new(),
                status: crate::bisect::ReviewItemStatus::Unanswered,
                expanded_detail: None,
                target_files: Vec::new(),
            });
            let item = &threads[0].review_queue[0];
            (threads[0].id.clone(), item.id.clone(), item.title.clone())
        };
        let stage =
            json!({ "itemId": item_id, "draftAnswer": "Approve", "comment": "looks right" });
        let (status, out) = call(
            Arc::clone(&state),
            "POST",
            &format!("/api/threads/{thread_id}/bisect/stage"),
            Some(stage),
        )
        .await;
        assert_eq!(status, 200, "{out}");
        assert_eq!(
            feedback(&state).await["total"],
            0,
            "staging is not a decision"
        );
        let (status, out) = call(
            Arc::clone(&state),
            "POST",
            &format!("/api/threads/{thread_id}/bisect/submit"),
            None,
        )
        .await;
        assert_eq!(status, 200, "{out}");
        let log = feedback(&state).await;
        assert_eq!(log["total"], 1, "only answered items: {log}");
        let record = &log["records"][0];
        assert_eq!(
            (record["source"].clone(), record["decision"].clone()),
            (json!("review_item"), json!("approve"))
        );
        assert_eq!(record["thread_id"], json!(thread_id));
        assert_eq!(record["subject"]["item_id"], json!(item_id));
        assert_eq!(record["subject"]["title"], json!(title));
        assert_eq!(record["subject"]["answer"], json!("Approve"));
        assert_eq!(record["subject"]["comments"], json!(["looks right"]));
    }
}
