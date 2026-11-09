//! Keeps the web server's usage logs across restarts in `.connor-state/web.json`
//! (git-ignored). A background task saves a snapshot when it changed (at most every 2 s)
//! through `AtomicFile`. Older files also listed scoped threads; `LegacyThreadImport` moves
//! those to agent threads at startup and removes them.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::SharedState;
use super::usage::UsageLogEntry;
use crate::scope::AtomicFile;

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSnapshot {
    #[serde(default)]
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
            Ok(snapshot) => Some(snapshot),
            Err(err) => {
                tracing::warn!("ignoring unreadable web state: {err}");
                None
            }
        }
    }

    pub(super) fn save(workspace_root: &Path, json: &str) -> std::io::Result<()> {
        AtomicFile::write(&Self::path(workspace_root), json.as_bytes())
    }

    /// Serialized current state.
    pub async fn snapshot(state: &SharedState) -> serde_json::Result<String> {
        let snapshot = WebSnapshot {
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
    fn a_file_listing_legacy_threads_still_loads_its_usage_logs() {
        let root = std::env::temp_dir().join(format!("connor-persist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        PersistHelpers::save(&root, r#"{"threads":[{"id":"t"}],"usageLogs":[]}"#).unwrap();
        assert!(PersistHelpers::load(&root).unwrap().usage_logs.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}
