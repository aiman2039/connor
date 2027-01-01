//! Reads that can take long (Git, the thread logs), off the UI thread. [`Controller::drain`]
//! takes the results; a result that something newer replaced is dropped.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};

use connor_backend::agent::{ThreadStore, ThreadSummary, ThreadWorktree, WorktreeHelpers};

use super::Controller;
use crate::tui::diff::{ChangedFile, Changes, DiffHelpers, DiffKind, DiffLine};
use crate::tui::system::{git_branch, is_linked_worktree};

/// One read at a time; a request during it starts one more after it.
struct Read<T> {
    running: Option<Receiver<T>>,
    again: bool,
}

impl<T> Default for Read<T> {
    fn default() -> Self {
        Self {
            running: None,
            again: false,
        }
    }
}

impl<T: Send + 'static> Read<T> {
    fn start(
        &mut self,
        handle: &tokio::runtime::Handle,
        read: impl FnOnce() -> T + Send + 'static,
    ) {
        if self.running.is_some() {
            self.again = true;
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        handle.spawn_blocking(move || tx.send(read()));
        self.running = Some(rx);
    }

    /// The result of a read that ended, and whether to read again.
    fn take(&mut self) -> Option<(Option<T>, bool)> {
        let result = match self.running.as_ref()?.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => None,
        };
        self.running = None;
        Some((result, std::mem::take(&mut self.again)))
    }
}

/// The reads in progress.
#[derive(Default)]
pub(super) struct Reading {
    /// With the id of the thread they belong to.
    changes: Read<(String, Changes)>,
    /// The folder, its branch, and whether it is a linked worktree.
    branch: Read<(PathBuf, Option<String>, bool)>,
    /// The folder of the branch in the status.
    branch_of: PathBuf,
    list: Read<Vec<ThreadSummary>>,
}

impl Reading {
    pub(super) fn busy(&self) -> bool {
        self.changes.running.is_some()
            || self.branch.running.is_some()
            || self.list.running.is_some()
    }
}

impl Controller {
    /// Applies the reads that ended. True when one did.
    pub(super) fn poll_reading(&mut self) -> bool {
        let mut ended = false;
        if let Some((result, again)) = self.reading.changes.take() {
            ended = true;
            let open = self.open.as_ref().map(|o| o.header.id.as_str());
            let other = match result {
                Some((id, next)) if open == Some(id.as_str()) => {
                    self.app.changes = self.app.changes.renewed(next);
                    false
                }
                _ => true,
            };
            if again || (other && open.is_some()) {
                self.reread_changes();
            }
        }
        if let Some((result, again)) = self.reading.branch.take() {
            ended = true;
            if let Some((dir, branch, worktree)) = result
                && dir == self.work_dir()
            {
                self.app.status.branch = branch;
                self.app.status.worktree = worktree;
            }
            if again {
                self.reread_branch();
            }
        }
        if let Some((result, again)) = self.reading.list.take() {
            ended = true;
            if let Some(threads) = result {
                self.list_threads(threads);
                self.maybe_wake();
                self.advance_fleets();
            }
            if again {
                self.reread_threads();
            }
        }
        ended
    }

    fn work_dir(&self) -> &Path {
        self.open.as_ref().map_or(&self.root, |o| &o.thread_root)
    }

    pub(super) fn reread_branch(&mut self) {
        let dir = self.work_dir().to_path_buf();
        self.app.status.directory = dir.display().to_string();
        if self.reading.branch_of != dir {
            self.app.status.branch = None;
            self.reading.branch_of.clone_from(&dir);
        }
        self.reading.branch.start(self.bridge.handle(), move || {
            let branch = git_branch(&dir);
            let worktree = is_linked_worktree(&dir);
            (dir, branch, worktree)
        });
    }

    /// Reads the thread list again; the rows change when it ends.
    pub(super) fn reread_threads(&mut self) {
        let root = self.root.clone();
        self.reading.list.start(self.bridge.handle(), move || {
            ThreadStore::new(&root).summaries().unwrap_or_default()
        });
    }

    /// The caller has a newer list than the read in progress.
    pub(super) fn drop_list_read(&mut self) {
        self.reading.list = Read::default();
    }

    /// Reads the open thread's worktree again; what is on screen stays until it ends.
    pub(super) fn reread_changes(&mut self) {
        let Some(open) = &self.open else {
            self.refresh_changes();
            return;
        };
        let id = open.header.id.clone();
        let Some(worktree) = open.header.worktree.clone() else {
            self.refresh_changes();
            return;
        };
        let root = self.root.clone();
        self.reading.changes.start(self.bridge.handle(), move || {
            (id, Self::read_worktree(&root, &worktree))
        });
    }

    /// Reads the open thread's worktree now, keeping the file and line on screen.
    pub(super) fn refresh_changes(&mut self) {
        self.reading.changes = Read::default();
        let next = match &self.open {
            None => Self::no_changes("No thread is open."),
            Some(open) => match &open.header.worktree {
                None => Self::no_changes(
                    "This thread edits your main checkout directly. `git diff` shows what changed.",
                ),
                Some(worktree) => Self::read_worktree(&self.root, worktree),
            },
        };
        self.app.changes = self.app.changes.renewed(next);
    }

    pub(super) fn no_changes(why: &str) -> Changes {
        Changes {
            note: Some(why.to_string()),
            ..Changes::default()
        }
    }

    fn read_worktree(root: &Path, worktree: &ThreadWorktree) -> Changes {
        if !WorktreeHelpers::exists(root, worktree) {
            return Self::no_changes(&Self::removed_worktree(worktree));
        }
        let diff = match WorktreeHelpers::diff(root, worktree) {
            Ok(diff) => diff,
            Err(err) => return Self::no_changes(&err.to_string()),
        };
        let mut files = DiffHelpers::files(&diff.diff);
        // A diff over the size limit names the files it left out.
        for path in &diff.files {
            if !files.iter().any(|f| f.path == *path) {
                files.push(ChangedFile {
                    path: path.clone(),
                    lines: vec![DiffLine {
                        kind: DiffKind::Note,
                        number: None,
                        text: "Not shown: the changes are too large.".to_string(),
                    }],
                    ..ChangedFile::default()
                });
            }
        }
        Changes {
            files,
            branch: diff.branch,
            truncated: diff.truncated,
            ..Changes::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_request_during_a_read_starts_one_more_after_it() {
        let handle = tokio::runtime::Handle::current();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let mut read = Read::default();
        read.start(&handle, move || {
            let _ = wait.recv();
            1
        });
        read.start(&handle, || 2);
        read.start(&handle, || 3);
        assert_eq!(read.take(), None, "it still runs");
        go.send(()).unwrap();
        let taken = loop {
            if let Some(taken) = read.take() {
                break taken;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        };
        assert_eq!(taken, (Some(1), true));
        assert_eq!(read.take(), None);
    }
}
