//! Keeps the web server's scoped threads and usage logs across restarts in
//! `.connor-state/web.json` (git-ignored). Provider connections hold tokens and are never
//! written. A background task saves a snapshot when it changed (at most every 2 s) through
//! `AtomicFile`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::SharedState;
use crate::bisect::ScopedThread;
use crate::providers::UsageLogEntry;
use crate::scope::AtomicFile;

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSnapshot {
    pub threads: Vec<ScopedThread>,
    pub usage_logs: Vec<UsageLogEntry>,
}

pub struct PersistHelpers;

impl PersistHelpers {
    const INTERVAL: Duration = Duration::from_secs(2);

    pub fn path(workspace_root: &Path) -> PathBuf {
        workspace_root.join(".connor-state/web.json")
    }

    /// The saved snapshot, or `None` when there is none or it cannot be read.
    pub fn load(workspace_root: &Path) -> Option<WebSnapshot> {
        let text = std::fs::read_to_string(Self::path(workspace_root)).ok()?;
        match serde_json::from_str::<WebSnapshot>(&text) {
            Ok(mut snapshot) => {
                for thread in &mut snapshot.threads {
                    Self::drop_placeholder_items(thread);
                }
                Some(snapshot)
            }
            Err(err) => {
                tracing::warn!("ignoring unreadable web state: {err}");
                None
            }
        }
    }

    /// Removes the three placeholder items older versions seeded into every thread
    /// (removed in #242), but only while untouched: unanswered, no draft, no notes.
    fn drop_placeholder_items(thread: &mut ScopedThread) {
        const SEEDED: [&str; 3] = [
            "1. Scope boundary for ",
            "2. Existing package reuse check",
            "3. Verification & acceptance step",
        ];
        let before = thread.review_queue.len();
        thread.review_queue.retain(|item| {
            let seeded = SEEDED.iter().any(|t| item.title.starts_with(t));
            let untouched = item.status == crate::bisect::ReviewItemStatus::Unanswered
                && item.draft_answer.trim().is_empty()
                && item.comments.is_empty();
            !(seeded && untouched)
        });
        if thread.review_queue.len() != before {
            thread.active_item_index = 0;
        }
    }

    pub(super) fn save(workspace_root: &Path, json: &str) -> std::io::Result<()> {
        AtomicFile::write(&Self::path(workspace_root), json.as_bytes())
    }

    /// Serialized current state.
    pub async fn snapshot(state: &SharedState) -> serde_json::Result<String> {
        let snapshot = WebSnapshot {
            threads: state.threads.read().await.clone(),
            usage_logs: state.usage_logs.read().await.clone(),
        };
        serde_json::to_string(&snapshot)
    }

    /// The text to save now: a new state, never one that failed to serialize.
    fn next_save(last: Option<&str>, current: serde_json::Result<String>) -> Option<String> {
        match current {
            Ok(text) if last != Some(text.as_str()) => Some(text),
            Ok(_) => None,
            Err(err) => {
                tracing::warn!("cannot serialize web state: {err}");
                None
            }
        }
    }

    /// Saves whenever the state changed. Runs until the process exits.
    pub fn spawn(state: Arc<SharedState>) {
        tokio::spawn(async move {
            let mut last = Self::snapshot(&state).await.ok();
            let mut tick = tokio::time::interval(Self::INTERVAL);
            loop {
                tick.tick().await;
                let current = Self::snapshot(&state).await;
                let Some(current) = Self::next_save(last.as_deref(), current) else {
                    continue;
                };
                let root = state.workspace_root.clone();
                let json = current.clone();
                match tokio::task::spawn_blocking(move || Self::save(&root, &json)).await {
                    Ok(Ok(())) => last = Some(current),
                    Ok(Err(err)) => tracing::warn!("cannot save web state: {err}"),
                    Err(err) => tracing::warn!("web state task failed: {err}"),
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bisect::{BisectHelpers, CreateThreadInput, ReviewItem, ReviewItemStatus};

    fn item(title: &str, status: ReviewItemStatus) -> ReviewItem {
        ReviewItem {
            id: title.to_string(),
            title: title.to_string(),
            prompt: String::new(),
            options: Vec::new(),
            draft_answer: String::new(),
            comments: Vec::new(),
            status,
            expanded_detail: None,
            target_files: Vec::new(),
        }
    }

    #[test]
    fn a_state_that_fails_to_serialize_is_never_saved() {
        let failure = || serde_json::from_str::<u8>("not json").map(|_| String::new());
        assert_eq!(PersistHelpers::next_save(Some("good"), failure()), None);
        assert_eq!(PersistHelpers::next_save(None, failure()), None);
        let same = PersistHelpers::next_save(Some("a"), Ok("a".to_string()));
        assert_eq!(same, None, "no change");
        let changed = PersistHelpers::next_save(Some("a"), Ok("b".to_string()));
        assert_eq!(changed.as_deref(), Some("b"));
        let first = PersistHelpers::next_save(None, Ok("a".to_string()));
        assert_eq!(first.as_deref(), Some("a"));
    }

    #[test]
    fn save_replaces_the_web_state_file() {
        use std::io::Read;
        let root =
            std::env::temp_dir().join(format!("connor-persist-atomic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        PersistHelpers::save(&root, "old").unwrap();
        let path = PersistHelpers::path(&root);
        let mut old_reader = std::fs::File::open(&path).unwrap();
        PersistHelpers::save(&root, "new").unwrap();
        let mut seen = String::new();
        old_reader.read_to_string(&mut seen).unwrap();
        assert_eq!(seen, "old", "the old file is replaced, not truncated");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn load_drops_untouched_placeholder_items_only() {
        let root = std::env::temp_dir().join(format!("connor-persist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut thread = BisectHelpers::new_thread(CreateThreadInput {
            title: "T".to_string(),
            scope_folder: ".".to_string(),
            goal: String::new(),
        });
        thread.review_queue = vec![
            item(
                "1. Scope boundary for repo root",
                ReviewItemStatus::Unanswered,
            ),
            item(
                "2. Existing package reuse check",
                ReviewItemStatus::Answered,
            ),
            item(
                "3. Verification & acceptance step",
                ReviewItemStatus::Unanswered,
            ),
            item("1. Real item from the model", ReviewItemStatus::Unanswered),
        ];
        thread.active_item_index = 2;
        let snapshot = WebSnapshot {
            threads: vec![thread],
            usage_logs: Vec::new(),
        };
        PersistHelpers::save(&root, &serde_json::to_string(&snapshot).unwrap()).unwrap();
        let loaded = PersistHelpers::load(&root).unwrap();
        let titles: Vec<&str> = loaded.threads[0]
            .review_queue
            .iter()
            .map(|i| i.title.as_str())
            .collect();
        assert_eq!(
            titles,
            [
                "2. Existing package reuse check",
                "1. Real item from the model"
            ],
            "an answered placeholder and real items stay"
        );
        assert_eq!(loaded.threads[0].active_item_index, 0);
        let _ = std::fs::remove_dir_all(&root);
    }
}
