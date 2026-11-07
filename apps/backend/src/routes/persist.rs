//! Keeps the web server's scoped threads and usage logs across restarts in
//! `.connor-state/web.json` (git-ignored). Provider connections hold tokens and are never
//! written. A background task saves a snapshot when it changed (at most every 2 s); the
//! write is atomic (temp file + rename).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::SharedState;
use crate::bisect::ScopedThread;
use crate::providers::UsageLogEntry;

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
        match serde_json::from_str(&text) {
            Ok(snapshot) => Some(snapshot),
            Err(err) => {
                tracing::warn!("ignoring unreadable web state: {err}");
                None
            }
        }
    }

    fn save(workspace_root: &Path, json: &str) -> std::io::Result<()> {
        let path = Self::path(workspace_root);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, &path)
    }

    /// Serialized current state.
    pub async fn snapshot(state: &SharedState) -> String {
        let snapshot = WebSnapshot {
            threads: state.threads.read().await.clone(),
            usage_logs: state.usage_logs.read().await.clone(),
        };
        serde_json::to_string(&snapshot).unwrap_or_default()
    }

    /// Saves whenever the state changed. Runs until the process exits.
    pub fn spawn(state: Arc<SharedState>) {
        tokio::spawn(async move {
            let mut last = Self::snapshot(&state).await;
            let mut tick = tokio::time::interval(Self::INTERVAL);
            loop {
                tick.tick().await;
                let current = Self::snapshot(&state).await;
                if current != last {
                    let root = state.workspace_root.clone();
                    let json = current.clone();
                    match tokio::task::spawn_blocking(move || Self::save(&root, &json)).await {
                        Ok(Ok(())) => last = current,
                        Ok(Err(err)) => tracing::warn!("cannot save web state: {err}"),
                        Err(err) => tracing::warn!("web state task failed: {err}"),
                    }
                }
            }
        });
    }
}
