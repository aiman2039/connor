//! Saves each thread's queue in `queues/<thread id>.json` of the repo's session data folder
//! ([`UserState`]). A change holds
//! a file lock from the load to the save, so `connor tui` processes do not
//! overwrite each other. The lock is short: a queue is never locked across a model call.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::ReviewQueue;
use crate::scope::{AtomicFile, UserState};

const DIR: &str = "queues";

#[derive(Debug, thiserror::Error)]
pub enum QueueStoreError {
    #[error("review queue file error on '{path}': {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("review queue file '{path}' is corrupt: {reason}")]
    Corrupt { path: String, reason: String },
}

impl From<QueueStoreError> for String {
    fn from(err: QueueStoreError) -> Self {
        err.to_string()
    }
}

/// How many items a thread's queue has; shown in thread lists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueCount {
    pub thread_id: String,
    pub items: usize,
}

pub struct QueueStore {
    dir: PathBuf,
}

impl QueueStore {
    #[must_use]
    pub fn new(workspace_root: &Path) -> Self {
        Self {
            dir: UserState::dir(workspace_root).join(DIR),
        }
    }

    fn path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    /// The thread's queue; empty when it has none.
    pub fn load(&self, id: &str) -> Result<ReviewQueue, QueueStoreError> {
        let path = self.path(id);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(ReviewQueue::default());
            }
            Err(source) => return Err(Self::io(&path, source)),
        };
        serde_json::from_str(&text).map_err(|err| QueueStoreError::Corrupt {
            path: path.display().to_string(),
            reason: err.to_string(),
        })
    }

    /// True when the thread has a saved queue file.
    #[must_use]
    pub fn exists(&self, id: &str) -> bool {
        self.path(id).exists()
    }

    /// Loads the queue, applies `change` and saves the result, holding the file lock
    /// throughout. A failed `change` saves nothing.
    pub fn update<T, E: From<QueueStoreError>>(
        &self,
        id: &str,
        change: impl FnOnce(&mut ReviewQueue) -> Result<T, E>,
    ) -> Result<T, E> {
        let _lock = self.lock(id)?;
        let mut queue = self.load(id)?;
        let value = change(&mut queue)?;
        self.save(id, &queue)?;
        Ok(value)
    }

    /// Writes `queue` when the thread has no queue file yet; used by the legacy import.
    pub fn insert_new(&self, id: &str, queue: &ReviewQueue) -> Result<(), QueueStoreError> {
        let _lock = self.lock(id)?;
        if self.exists(id) {
            return Ok(());
        }
        self.save(id, queue)
    }

    fn save(&self, id: &str, queue: &ReviewQueue) -> Result<(), QueueStoreError> {
        let path = self.path(id);
        let text = serde_json::to_string(queue).map_err(|err| QueueStoreError::Corrupt {
            path: path.display().to_string(),
            reason: err.to_string(),
        })?;
        AtomicFile::write(&path, text.as_bytes()).map_err(|source| Self::io(&path, source))
    }

    /// Deletes the thread's queue file and its lock file. A file that is gone is fine.
    pub fn remove(&self, id: &str) -> Result<(), QueueStoreError> {
        for path in [self.path(id), self.dir.join(format!("{id}.lock"))] {
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(source) => return Err(Self::io(&path, source)),
            }
        }
        Ok(())
    }

    /// Item counts of the threads with a queue.
    pub fn counts(&self) -> Vec<QueueCount> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut counts: Vec<QueueCount> = entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let id = entry
                    .file_name()
                    .to_str()?
                    .strip_suffix(".json")?
                    .to_string();
                let items = self.load(&id).ok()?.items.len();
                Some(QueueCount {
                    thread_id: id,
                    items,
                })
            })
            .collect();
        counts.sort_by(|a, b| a.thread_id.cmp(&b.thread_id));
        counts
    }

    /// Takes the queue's file lock (`<id>.lock`); waits for a holder in another process.
    fn lock(&self, id: &str) -> Result<File, QueueStoreError> {
        std::fs::create_dir_all(&self.dir).map_err(|source| Self::io(&self.dir, source))?;
        let path = self.dir.join(format!("{id}.lock"));
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(|source| Self::io(&path, source))?;
        file.lock().map_err(|source| Self::io(&path, source))?;
        Ok(file)
    }

    fn io(path: &Path, source: std::io::Error) -> QueueStoreError {
        QueueStoreError::Io {
            path: path.display().to_string(),
            source,
        }
    }
}
