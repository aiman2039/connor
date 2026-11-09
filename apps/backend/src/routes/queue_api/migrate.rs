//! Imports the scoped threads of older versions (`threads` in `.connor-state/web.json`)
//! as agent threads with review queues (#353). Runs at startup; a thread already imported
//! is left alone, so a run that stops halfway starts again safely. A thread with nothing
//! in it (no user message, no real queue item) is dropped. The file before the import is
//! kept as `.connor-state/web.legacy.json`; the import then rewrites `web.json` with only
//! the usage logs.

use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use crate::agent::{AgentThread, StoreError, ThreadHeader, ThreadStore};
use crate::llm::Provider;
use crate::queue::{Answer, ItemState, QueueStore, ReviewItem, ReviewQueue};
use crate::scope::{AtomicFile, ScopeHelpers};

/// Longest transcript imported as a context note, in characters.
const MAX_TRANSCRIPT_CHARS: usize = 20_000;

/// The items older versions seeded into every thread; dropped while untouched.
const SEEDED_ITEMS: [&str; 3] = [
    "1. Scope boundary for ",
    "2. Existing package reuse check",
    "3. Verification & acceptance step",
];

#[derive(Default, Deserialize)]
struct LegacyFile {
    #[serde(default)]
    threads: Vec<LegacyThread>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyThread {
    id: String,
    #[serde(default)]
    title: String,
    scope_folder: String,
    #[serde(default)]
    goal: String,
    #[serde(default)]
    messages: Vec<LegacyMessage>,
    #[serde(default)]
    review_queue: Vec<LegacyItem>,
    #[serde(default)]
    active_item_index: usize,
}

#[derive(Deserialize)]
struct LegacyMessage {
    role: String,
    text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyItem {
    id: String,
    title: String,
    #[serde(default)]
    prompt: String,
    #[serde(default)]
    options: Vec<String>,
    #[serde(default)]
    draft_answer: String,
    #[serde(default)]
    comments: Vec<String>,
    status: String,
    #[serde(default)]
    expanded_detail: Option<String>,
    #[serde(default)]
    target_files: Vec<String>,
}

impl LegacyItem {
    fn seeded(&self) -> bool {
        SEEDED_ITEMS.iter().any(|t| self.title.starts_with(t))
            && self.status == "unanswered"
            && self.draft_answer.trim().is_empty()
            && self.comments.is_empty()
    }

    /// An empty answer is `Open`, whatever the old status said.
    fn state(&self) -> ItemState {
        match (Answer::new(&self.draft_answer), self.status.as_str()) {
            (Some(answer), "locked") => ItemState::Locked { answer },
            (Some(answer), "edited") => ItemState::Drafted {
                answer,
                revised: true,
            },
            (Some(answer), _) => ItemState::Drafted {
                answer,
                revised: false,
            },
            (None, _) => ItemState::Open,
        }
    }

    fn into_item(self) -> ReviewItem {
        let state = self.state();
        let Self {
            id,
            title,
            prompt,
            options,
            comments,
            expanded_detail,
            target_files,
            ..
        } = self;
        ReviewItem {
            id,
            title,
            prompt,
            options,
            state,
            comments,
            expanded_detail,
            target_files,
        }
    }
}

/// The model a thread created without one starts on.
pub struct ImportedThreadModel {
    pub provider: Provider,
    pub model: String,
}

impl ImportedThreadModel {
    /// The first curated model, for a server with no model configured; a chat on such a
    /// thread reports the missing key, as any thread does when its key is gone.
    #[must_use]
    pub fn first_curated() -> Self {
        let provider = Provider::Anthropic;
        Self {
            provider,
            model: provider
                .curated_models()
                .first()
                .map(|m| (*m).to_string())
                .unwrap_or_default(),
        }
    }
}

pub struct LegacyThreadImport;

impl LegacyThreadImport {
    /// Imports the legacy threads of `workspace_root` once, then rewrites `web.json`
    /// without them. A failure is logged and retried at the next start.
    pub fn run(workspace_root: &Path, model: &ImportedThreadModel) {
        let path = super::super::PersistHelpers::path(workspace_root);
        let Ok(text) = std::fs::read_to_string(&path) else {
            return;
        };
        let Ok(mut file) = serde_json::from_str::<Value>(&text) else {
            return;
        };
        if file.get("threads").is_none() {
            return;
        }
        let legacy: LegacyFile = match serde_json::from_value(file.clone()) {
            Ok(legacy) => legacy,
            Err(err) => {
                tracing::warn!("cannot read the saved scoped threads: {err}");
                return;
            }
        };
        let mut failed = false;
        for thread in legacy.threads {
            let id = thread.id.clone();
            if let Err(err) = Self::import_thread(workspace_root, model, thread) {
                tracing::warn!("cannot import saved scoped thread {id}: {err}");
                failed = true;
            }
        }
        if failed {
            return;
        }
        let backup = path.with_file_name("web.legacy.json");
        if !backup.exists()
            && let Err(err) = AtomicFile::write(&backup, text.as_bytes())
        {
            tracing::warn!("cannot keep the legacy web state: {err}");
            return;
        }
        if let Some(object) = file.as_object_mut() {
            object.remove("threads");
        }
        let trimmed = serde_json::to_string(&file).unwrap_or(text);
        if let Err(err) = AtomicFile::write(&path, trimmed.as_bytes()) {
            tracing::warn!("cannot rewrite the web state: {err}");
        }
    }

    fn import_thread(
        root: &Path,
        model: &ImportedThreadModel,
        thread: LegacyThread,
    ) -> Result<(), String> {
        let LegacyThread {
            id,
            title,
            scope_folder,
            goal,
            messages,
            review_queue,
            active_item_index,
        } = thread;
        let items: Vec<ReviewItem> = review_queue
            .into_iter()
            .filter(|item| !item.seeded())
            .map(LegacyItem::into_item)
            .collect();
        let transcript = Self::transcript(&messages);
        if items.is_empty() && transcript.is_none() {
            return Ok(());
        }
        if !items.is_empty() {
            QueueStore::new(root)
                .insert_new(&id, &ReviewQueue::restored(items, active_item_index))
                .map_err(|err| err.to_string())?;
        }
        let scope = ScopeHelpers::normalize_rel_folder(&scope_folder);
        let header = Self::header(&id, title, goal.clone(), model);
        let mut agent_thread = AgentThread::new(id, scope, goal);
        if let Some(transcript) = transcript {
            agent_thread.add_context(&format!(
                "Earlier chat of this scope (imported from an older version of Connor):\n{transcript}"
            ));
        }
        match ThreadStore::new(root).create(&header, &agent_thread) {
            Ok(()) | Err(StoreError::Exists { .. }) => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    }

    /// The header of an imported thread: no worktree, on `model`.
    fn header(id: &str, title: String, goal: String, model: &ImportedThreadModel) -> ThreadHeader {
        ThreadHeader {
            title: ThreadHeader::clean_title(&title),
            id: id.to_string(),
            goal,
            provider: model.provider.as_str().to_string(),
            model: model.model.clone(),
            effort: None,
            created_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            parent: None,
            worktree: None,
            delegated_by_call: None,
            archived: false,
        }
    }

    /// The user's messages and the assistant's replies, one per line, cut at the limit.
    /// `None` when the user never wrote anything; a seeded reply is not a conversation.
    fn transcript(messages: &[LegacyMessage]) -> Option<String> {
        if !messages.iter().any(|m| m.role == "user") {
            return None;
        }
        let text: String = messages
            .iter()
            .filter(|m| m.role == "user" || m.role == "assistant")
            .map(|m| format!("{}: {}", m.role, m.text))
            .collect::<Vec<_>>()
            .join("\n");
        Some(text.chars().take(MAX_TRANSCRIPT_CHARS).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::ThreadStore as Store;

    fn root() -> std::path::PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "connor-import-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".connor-state")).unwrap();
        dir.canonicalize().unwrap()
    }

    fn model() -> ImportedThreadModel {
        ImportedThreadModel {
            provider: Provider::Anthropic,
            model: "m".to_string(),
        }
    }

    fn write_web(root: &Path, json: &str) {
        std::fs::write(root.join(".connor-state/web.json"), json).unwrap();
    }

    fn web(root: &Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(root.join(".connor-state/web.json")).unwrap())
            .unwrap()
    }

    #[test]
    fn a_saved_thread_becomes_an_agent_thread_with_its_queue() {
        let root = root();
        write_web(
            &root,
            r#"{"threads":[{"id":"7f816eb8-8372-41de-8fe3-b0ca9536a40a","title":"Scope: a","scopeFolder":"a","goal":"g",
                "messages":[{"id":"1","role":"assistant","text":"seed","scopeFolder":"a"},
                            {"id":"2","role":"user","text":"do it","scopeFolder":"a"},
                            {"id":"3","role":"system_note","text":"note","scopeFolder":"a"},
                            {"id":"4","role":"assistant","text":"Added 1 item","scopeFolder":"a"}],
                "reviewQueue":[
                  {"id":"i1","title":"1. Keep","prompt":"p","options":["yes"],"draftAnswer":"yes","comments":["c"],"status":"locked","expandedDetail":null,"targetFiles":[]},
                  {"id":"i2","title":"2. Drop","prompt":"p","options":[],"draftAnswer":"","comments":[],"status":"locked","expandedDetail":null,"targetFiles":[]},
                  {"id":"i3","title":"3. Draft","prompt":"p","options":[],"draftAnswer":"maybe","comments":[],"status":"edited","expandedDetail":null,"targetFiles":[]},
                  {"id":"i4","title":"2. Existing package reuse check","prompt":"p","options":[],"draftAnswer":"","comments":[],"status":"unanswered","expandedDetail":null,"targetFiles":[]}
                ],"activeItemIndex":9,"pendingWriteApproval":null}],
              "usageLogs":[{"keep":true}]}"#,
        );
        LegacyThreadImport::run(&root, &model());

        let (header, thread, _) = Store::new(&root)
            .load("7f816eb8-8372-41de-8fe3-b0ca9536a40a")
            .unwrap();
        assert_eq!(thread.scope, "a");
        assert_eq!(header.title.as_deref(), Some("Scope: a"));
        assert_eq!(header.worktree, None, "no worktree for an import");
        let note = thread.pending_context().unwrap();
        assert!(note.contains("user: do it"), "{note}");
        assert!(note.contains("assistant: Added 1 item"), "{note}");
        assert!(!note.contains("system_note"), "{note}");

        let queue = QueueStore::new(&root)
            .load("7f816eb8-8372-41de-8fe3-b0ca9536a40a")
            .unwrap();
        let states: Vec<&str> = queue.items().iter().map(|i| i.state.label()).collect();
        assert_eq!(
            states,
            ["locked", "unanswered", "edited"],
            "a locked item without an answer is open"
        );
        assert_eq!(queue.items()[0].comments, ["c"]);
        assert_eq!(queue.active(), 2, "the old index stays inside the queue");

        // web.json keeps the usage logs; the original is kept as a backup.
        let rewritten = web(&root);
        assert!(rewritten.get("threads").is_none());
        assert_eq!(rewritten["usageLogs"][0]["keep"], true);
        assert!(root.join(".connor-state/web.legacy.json").exists());

        // Running again changes nothing.
        LegacyThreadImport::run(&root, &model());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_thread_with_nothing_in_it_is_dropped_and_the_file_is_trimmed() {
        let root = root();
        write_web(
            &root,
            r#"{"threads":[{"id":"t1","title":"Main Chat (Repo Root)","scopeFolder":".","goal":"",
                "messages":[{"id":"1","role":"assistant","text":"Scoped thread ready","scopeFolder":"."}],
                "reviewQueue":[],"activeItemIndex":0,"pendingWriteApproval":null}],"usageLogs":[]}"#,
        );
        LegacyThreadImport::run(&root, &model());
        assert!(matches!(
            Store::new(&root).load("t1"),
            Err(StoreError::NotFound { .. })
        ));
        assert!(web(&root).get("threads").is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_partial_import_runs_again_without_duplicates() {
        let root = root();
        write_web(
            &root,
            r#"{"threads":[{"id":"t1","title":"T","scopeFolder":"a","goal":"g",
                "messages":[{"id":"1","role":"user","text":"hi","scopeFolder":"a"}],
                "reviewQueue":[],"activeItemIndex":0}]}"#,
        );
        LegacyThreadImport::run(&root, &model());
        // A crash before the rewrite: the file still lists the thread.
        write_web(
            &root,
            r#"{"threads":[{"id":"t1","title":"T","scopeFolder":"a","goal":"g",
                "messages":[{"id":"1","role":"user","text":"hi","scopeFolder":"a"}],
                "reviewQueue":[],"activeItemIndex":0}]}"#,
        );
        LegacyThreadImport::run(&root, &model());
        assert!(web(&root).get("threads").is_none(), "the rerun finishes");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_unreadable_thread_stops_the_import_and_keeps_the_file() {
        let root = root();
        let text = r#"{"threads":[{"id":"t1","title":"T"}],"usageLogs":[]}"#;
        write_web(&root, text);
        LegacyThreadImport::run(&root, &model());
        assert_eq!(
            std::fs::read_to_string(root.join(".connor-state/web.json")).unwrap(),
            text,
            "nothing is rewritten"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_file_without_threads_is_left_alone() {
        let root = root();
        write_web(&root, r#"{"usageLogs":[{"keep":1}]}"#);
        LegacyThreadImport::run(&root, &model());
        assert!(!root.join(".connor-state/web.legacy.json").exists());
        assert_eq!(web(&root)["usageLogs"][0]["keep"], 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_unreadable_state_file_changes_nothing() {
        let root = root();
        write_web(&root, "not json");
        LegacyThreadImport::run(&root, &model());
        assert_eq!(
            std::fs::read_to_string(root.join(".connor-state/web.json")).unwrap(),
            "not json"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
