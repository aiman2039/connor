//! `/archive` and `/delete` (#263 P2) for `connor tui`.
//!
//! Archive sets a header flag: thread lists hide the thread, nothing else changes, and
//! `/archive off` shows it again. Delete removes the thread log and the thread's own
//! worktree folder; the branch is kept. A delegated child shares its parent's worktree,
//! so it cannot be deleted alone: deleting the parent deletes its delegated children too.

use std::path::Path;

use crate::agent::forge::ThreadForge;
use crate::agent::inputs::attachments::AttachmentStore;
use crate::agent::mcp::McpTools;
use crate::agent::store::{StoreError, ThreadHeader, ThreadOrigin, ThreadStore};
use crate::agent::worktree::{WorktreeError, WorktreeHelpers};
use crate::queue::QueueStore;

/// Input for [`ThreadLifecycle::delete`].
pub struct DeleteInput<'a> {
    /// The main tree (canonical repo root).
    pub root: &'a Path,
    pub id: &'a str,
    /// Discard uncommitted changes in the thread's worktree.
    pub force: bool,
}

/// What [`ThreadLifecycle::delete`] removed.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeletedThread {
    pub id: String,
    /// Delegated children deleted with it.
    pub children: Vec<String>,
    /// The worktree folder that was removed.
    pub worktree: Option<String>,
    /// The thread's branch; it is kept.
    pub branch: Option<String>,
}

impl DeletedThread {
    /// One line for the user: what went, and that the branch stays.
    pub fn notice(&self) -> String {
        let mut text = format!("Deleted thread {}", self.id);
        if !self.children.is_empty() {
            text.push_str(&format!(
                " and its delegated thread(s) {}",
                self.children.join(", ")
            ));
        }
        if let Some(path) = &self.worktree {
            text.push_str(&format!("; removed its worktree {path}"));
        }
        text.push('.');
        if let Some(branch) = &self.branch {
            text.push_str(&format!(
                " Branch `{branch}` is kept: merge it with `git merge {branch}`, or delete it with `git branch -D {branch}`."
            ));
        }
        text
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DeleteError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Worktree(#[from] WorktreeError),
    #[error(
        "thread `{id}` was delegated by `{parent}` and shares its worktree; delete the parent thread (it deletes its delegated threads too), or archive this one"
    )]
    Delegated { id: String, parent: String },
    #[error(
        "worktree {path} has uncommitted changes ({count} file(s)); commit them, or delete with --force to discard them"
    )]
    Dirty { path: String, count: usize },
}

pub struct ThreadLifecycle;

impl ThreadLifecycle {
    /// Hides (`true`) or shows again (`false`) the thread in thread lists. Archiving stops
    /// its MCP servers; the next run starts them again.
    pub fn archive(root: &Path, id: &str, archived: bool) -> Result<ThreadHeader, StoreError> {
        let header = ThreadStore::new(root).set_archived(id, archived)?;
        if archived {
            McpTools::stop_thread(id);
        }
        Ok(header)
    }

    /// Stops the MCP servers of the thread and its delegated children, and deletes the
    /// thread log, its delegated children's logs, and its worktree folder (the
    /// branch stays). Refuses a delegated child, and uncommitted changes unless `force`.
    /// The caller makes sure no run holds the thread.
    pub fn delete(input: DeleteInput<'_>) -> Result<DeletedThread, DeleteError> {
        let DeleteInput { root, id, force } = input;
        let store = ThreadStore::new(root);
        let header = store.header(id)?;
        Self::not_delegated(&header)?;
        let children = Self::delegated_children(&store, id)?;
        let _child_locks = children
            .iter()
            .map(|child| store.lock(child))
            .collect::<Result<Vec<_>, _>>()?;
        Self::check_worktree(root, &header, force)?;
        children
            .iter()
            .chain(std::iter::once(&header.id))
            .for_each(|thread| McpTools::stop_thread(thread));
        let worktree = Self::remove_worktree(root, &header, force)?;
        for child in &children {
            store.remove(child)?;
        }
        store.remove(id)?;
        for thread in children.iter().chain(std::iter::once(&header.id)) {
            Self::remove_data(root, &store, thread);
        }
        Ok(DeletedThread {
            id: id.to_string(),
            children,
            worktree,
            branch: header.worktree.map(|w| w.branch),
        })
    }

    /// Deletes the review queue, the GitHub links and the images of a deleted thread; a
    /// failure only warns.
    fn remove_data(root: &Path, store: &ThreadStore, id: &str) {
        if let Err(err) = QueueStore::new(root).remove(id) {
            tracing::warn!("cannot delete the review queue of thread {id}: {err}");
        }
        if let Err(err) = ThreadForge::remove(root, id) {
            tracing::warn!("cannot delete the GitHub links of thread {id}: {err}");
        }
        // A fork shows the images of the thread it was copied from.
        let removed = match store.any_log_names(&AttachmentStore::folder(id)) {
            Ok(true) => Ok(()),
            Ok(false) => AttachmentStore::new(root).remove(id),
            Err(err) => Err(err),
        };
        if let Err(err) = removed {
            tracing::warn!("cannot delete the images of thread {id}: {err}");
        }
    }

    fn not_delegated(header: &ThreadHeader) -> Result<(), DeleteError> {
        match &header.origin {
            ThreadOrigin::Delegated { parent, .. } => Err(DeleteError::Delegated {
                id: header.id.clone(),
                parent: parent.clone(),
            }),
            _ => Ok(()),
        }
    }

    /// Delegated children of `id` and theirs (delegation goes two levels deep).
    fn delegated_children(store: &ThreadStore, id: &str) -> Result<Vec<String>, StoreError> {
        let headers = store.list()?;
        let mut found: Vec<String> = Vec::new();
        let mut parents = vec![id.to_string()];
        while let Some(parent) = parents.pop() {
            for header in &headers {
                let child = header.origin.parent() == Some(parent.as_str())
                    && header.origin.is_delegated()
                    && header.id != id
                    && !found.contains(&header.id);
                if child {
                    found.push(header.id.clone());
                    parents.push(header.id.clone());
                }
            }
        }
        Ok(found)
    }

    /// Refuses uncommitted changes unless `force`.
    fn check_worktree(root: &Path, header: &ThreadHeader, force: bool) -> Result<(), DeleteError> {
        let Some(worktree) = &header.worktree else {
            return Ok(());
        };
        if force || !WorktreeHelpers::exists(root, worktree) {
            return Ok(());
        }
        let count = WorktreeHelpers::uncommitted(root, worktree)?;
        if count > 0 {
            return Err(DeleteError::Dirty {
                path: worktree.path.clone(),
                count,
            });
        }
        Ok(())
    }

    /// The removed folder, or `None` when there was none.
    fn remove_worktree(
        root: &Path,
        header: &ThreadHeader,
        force: bool,
    ) -> Result<Option<String>, WorktreeError> {
        let Some(worktree) = &header.worktree else {
            return Ok(None);
        };
        let existed = WorktreeHelpers::exists(root, worktree);
        WorktreeHelpers::remove(root, worktree, force)?;
        Ok(existed.then(|| worktree.path.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{AgentThread, NewWorktree};

    fn git(root: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    fn repo() -> crate::scope::TestRepo {
        let dir = crate::scope::TestRepo::new("lifecycle-test");
        std::fs::write(dir.join("f.txt"), "hello\n").unwrap();
        git(&dir, &["init", "-q"]);
        git(&dir, &["config", "user.email", "t@t"]);
        git(&dir, &["config", "user.name", "t"]);
        git(&dir, &["config", "commit.gpgsign", "false"]);
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "base"]);
        dir.canonical()
    }

    fn header(id: &str) -> ThreadHeader {
        ThreadHeader {
            id: id.to_string(),
            goal: "g".to_string(),
            title: None,
            provider: "anthropic".to_string(),
            model: "m".to_string(),
            effort: None,
            created_ms: 1,
            origin: ThreadOrigin::Root,
            worktree: None,
            archived: false,
            orchestrate: false,
            wake_on_child_done: false,
            prompted_by_call: None,
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn archive_and_delete_stop_the_mcp_servers() {
        use crate::agent::McpStart;
        use crate::agent::mcp::tests::{alive, gone, pid_server, wait_for_pid};
        let root = repo();
        let pid_file = pid_server(&root);
        thread(&root, header("mcp1"), false);
        let start = || McpStart {
            workspace_root: &root,
            thread_id: "mcp1",
            scope: ".",
        };

        drop(McpTools::start(start()).await);
        let pid = wait_for_pid(&pid_file).await;
        assert!(alive(&pid));
        ThreadLifecycle::archive(&root, "mcp1", false).unwrap();
        assert!(alive(&pid), "showing a thread again stops nothing");
        ThreadLifecycle::archive(&root, "mcp1", true).unwrap();
        assert!(gone(&pid).await, "archive stops the server");

        std::fs::remove_file(&pid_file).unwrap();
        drop(McpTools::start(start()).await);
        let pid = wait_for_pid(&pid_file).await;
        assert!(alive(&pid));
        ThreadLifecycle::delete(DeleteInput {
            root: &root,
            id: "mcp1",
            force: false,
        })
        .unwrap();
        assert!(gone(&pid).await, "delete stops the server");
    }

    /// A saved thread; `worktree` gives it its own worktree.
    fn thread(root: &Path, header: ThreadHeader, worktree: bool) -> ThreadHeader {
        let worktree = if worktree {
            WorktreeHelpers::create(NewWorktree {
                root,
                thread_id: &header.id,
                from: None,
            })
            .unwrap()
        } else {
            header.worktree
        };
        let header = ThreadHeader { worktree, ..header };
        let thread = AgentThread::new(header.id.clone(), ".".to_string(), "g".to_string());
        ThreadStore::new(root).create(&header, &thread).unwrap();
        header
    }

    #[test]
    fn archive_hides_and_shows_again_keeping_the_log() {
        let root = repo();
        thread(&root, header("t1"), false);
        let archived = ThreadLifecycle::archive(&root, "t1", true).unwrap();
        assert!(archived.archived);
        let store = ThreadStore::new(&root);
        assert!(store.header("t1").unwrap().archived);
        assert!(store.list().unwrap()[0].archived);
        // A later header change (model, goal) keeps the flag.
        let (loaded, _, _) = store.load("t1").unwrap();
        assert!(loaded.archived);
        assert!(
            !ThreadLifecycle::archive(&root, "t1", false)
                .unwrap()
                .archived
        );
        assert!(!store.header("t1").unwrap().archived);
        assert!(matches!(
            ThreadLifecycle::archive(&root, "nope", true),
            Err(StoreError::NotFound { .. })
        ));
    }

    /// A fork shows the images of its source, so they stay until the fork goes too.
    #[test]
    fn delete_removes_every_file_of_the_thread_but_not_the_images_a_fork_shows() {
        use crate::agent::inputs::attachments::{NewImage, tests::png};
        let root = repo();
        let store = ThreadStore::new(&root);
        let mut source = AgentThread::new("t1".into(), ".".into(), "g".into());
        AttachmentStore::new(&root)
            .attach(
                &mut source,
                &[NewImage {
                    name: None,
                    bytes: &png(),
                }],
            )
            .unwrap();
        store.create(&header("t1"), &source).unwrap();
        let mut fork = AgentThread::new("t2".into(), ".".into(), "g".into());
        fork.messages.clone_from(&source.messages);
        store.create(&header("t2"), &fork).unwrap();
        for kind in [
            "cli.json",
            "cli_runs.json",
            "delegating.json",
            "lead_wait.json",
        ] {
            std::fs::write(store.side_file("t1", kind), "{}").unwrap();
        }
        ThreadForge::default().save(&root, "t1").unwrap();
        drop(store.lock("t1").unwrap());
        let delete = |id| {
            ThreadLifecycle::delete(DeleteInput {
                root: &root,
                id,
                force: false,
            })
            .unwrap()
        };
        let named = |id: &str| {
            let mut found = Vec::new();
            let mut folders = vec![
                crate::scope::UserState::dir(&root),
                root.join(".connor-state/threads"),
            ];
            while let Some(folder) = folders.pop() {
                for entry in std::fs::read_dir(folder).unwrap().flatten() {
                    if entry.file_name().to_string_lossy().starts_with(id) {
                        found.push(entry.path());
                    } else if entry.path().is_dir() {
                        folders.push(entry.path());
                    }
                }
            }
            found
        };
        assert_eq!(named("t1").len(), 8, "{:?}", named("t1"));
        delete("t1");
        let images = crate::scope::UserState::dir(&root).join("attachments/t1");
        assert_eq!(named("t1"), std::slice::from_ref(&images));
        delete("t2");
        assert_eq!(named("t2"), Vec::<std::path::PathBuf>::new());
    }

    #[test]
    fn delete_removes_the_log_and_worktree_but_keeps_the_branch() {
        let root = repo();
        let saved = thread(&root, header("t1"), true);
        let wt = saved.worktree.clone().unwrap();
        assert!(root.join(&wt.path).exists());
        let queues = QueueStore::new(&root);
        queues
            .insert_new("t1", &crate::queue::ReviewQueue::default())
            .unwrap();
        let deleted = ThreadLifecycle::delete(DeleteInput {
            root: &root,
            id: "t1",
            force: false,
        })
        .unwrap();
        assert!(!queues.exists("t1"), "the queue file goes with the thread");
        assert_eq!(deleted.worktree.as_deref(), Some(wt.path.as_str()));
        assert_eq!(deleted.branch.as_deref(), Some(wt.branch.as_str()));
        assert!(deleted.notice().contains("is kept"));
        assert!(!root.join(&wt.path).exists());
        assert!(matches!(
            ThreadStore::new(&root).header("t1"),
            Err(StoreError::NotFound { .. })
        ));
        let branch = std::process::Command::new("git")
            .args(["rev-parse", "--verify", &wt.branch])
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(branch.status.success(), "the branch is kept");
    }

    #[test]
    fn delete_refuses_uncommitted_changes_unless_forced() {
        let root = repo();
        let saved = thread(&root, header("t1"), true);
        let wt = saved.worktree.unwrap();
        std::fs::write(root.join(&wt.path).join("new.txt"), "x\n").unwrap();
        let input = |force| DeleteInput {
            root: &root,
            id: "t1",
            force,
        };
        let err = ThreadLifecycle::delete(input(false)).unwrap_err();
        assert!(matches!(err, DeleteError::Dirty { count: 1, .. }), "{err}");
        assert!(err.to_string().contains("--force"));
        assert!(
            ThreadStore::new(&root).header("t1").is_ok(),
            "nothing deleted"
        );
        ThreadLifecycle::delete(input(true)).unwrap();
        assert!(!root.join(&wt.path).exists());
    }

    #[test]
    fn delegated_children_go_with_their_parent_and_not_alone() {
        let root = repo();
        let parent = thread(&root, header("p1"), true);
        let child = thread(
            &root,
            ThreadHeader {
                origin: ThreadOrigin::Delegated {
                    parent: "p1".to_string(),
                    call: "call1".to_string(),
                },
                worktree: parent.worktree.clone(),
                ..header("c1")
            },
            false,
        );
        // A fork is not delegated: it stays.
        thread(
            &root,
            ThreadHeader {
                origin: ThreadOrigin::Forked {
                    parent: "p1".to_string(),
                },
                ..header("f1")
            },
            false,
        );
        let err = ThreadLifecycle::delete(DeleteInput {
            root: &root,
            id: &child.id,
            force: false,
        })
        .unwrap_err();
        assert!(matches!(err, DeleteError::Delegated { .. }), "{err}");
        assert!(
            root.join(&parent.worktree.clone().unwrap().path).exists(),
            "the parent's worktree is untouched"
        );
        let deleted = ThreadLifecycle::delete(DeleteInput {
            root: &root,
            id: "p1",
            force: false,
        })
        .unwrap();
        assert_eq!(deleted.children, ["c1"]);
        let left: Vec<String> = ThreadStore::new(&root)
            .list()
            .unwrap()
            .into_iter()
            .map(|h| h.id)
            .collect();
        assert_eq!(left, ["f1"]);
    }

    #[test]
    fn a_thread_without_worktree_is_just_removed_and_bad_ids_are_not_found() {
        let root = repo();
        thread(&root, header("t1"), false);
        let deleted = ThreadLifecycle::delete(DeleteInput {
            root: &root,
            id: "t1",
            force: false,
        })
        .unwrap();
        assert_eq!(deleted.worktree, None);
        assert_eq!(deleted.branch, None);
        assert!(matches!(
            ThreadStore::new(&root).remove("../t1"),
            Err(StoreError::NotFound { .. })
        ));
    }
}
