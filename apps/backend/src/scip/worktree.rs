//! Indexes in a linked git worktree (a thread worktree): read-only reuse of the main
//! checkout's cached index for the same key, and what to do when `node_modules` is missing.
//!
//! A new worktree has an empty `.connor-cache`, but before its first edit its sources equal
//! the main checkout's, so the keys (content hashes) are the same and the main checkout's
//! index is the right one. It is only read: a worktree run never writes, removes or touches
//! a file of the main checkout's cache, and a different key is never reused.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::cache::{IndexCacheHelpers, IndexError, IndexPlan};
use super::{MissingFix, SCIP_TYPESCRIPT_PACKAGE};
use crate::process::{MAX_STREAM_BYTES, ProcessHelpers, ProcessRequest};
use crate::scope::{GitHelpers, RepoTrust};

/// A stuck `git rev-parse` (a network mount) must not hold the check.
const GIT_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) struct WorktreeIndexHelpers;

impl WorktreeIndexHelpers {
    /// The main checkout's cached index for exactly `plan.key`, when `workspace_root` is a
    /// linked worktree and that file exists.
    pub(super) fn main_file(workspace_root: &Path, plan: &IndexPlan) -> Option<PathBuf> {
        let main = Self::main_root(workspace_root)?;
        let file = IndexCacheHelpers::file(&main, plan);
        file.is_file().then_some(file)
    }

    /// The main checkout of the linked worktree `workspace_root`, from
    /// `git rev-parse --git-common-dir`. `None` for the main checkout itself, a folder that is
    /// not a worktree's top level, or when git's answer differs from the owner
    /// [`RepoTrust`] verifies (the main repo must point back at the worktree).
    pub(super) fn main_root(workspace_root: &Path) -> Option<PathBuf> {
        let mut argv = vec!["git".to_string()];
        argv.extend(GitHelpers::args(workspace_root));
        argv.extend(["rev-parse", "--path-format=absolute", "--git-common-dir"].map(String::from));
        let output = ProcessHelpers::run_blocking(ProcessRequest {
            argv: &argv,
            cwd: workspace_root,
            stdin: None,
            env: &[],
            timeout: GIT_TIMEOUT,
            max_stream_bytes: MAX_STREAM_BYTES,
        })
        .ok()?;
        if !output.status.success() {
            return None;
        }
        let common = PathBuf::from(String::from_utf8(output.stdout).ok()?.trim());
        if common.file_name()? != ".git" {
            return None;
        }
        let main = common.parent()?.canonicalize().ok()?;
        let root = workspace_root.canonicalize().ok()?;
        (main != root && RepoTrust::main_root(&root) == main).then_some(main)
    }

    /// Why `scip-typescript` was not found for `project`, and how to fix it: one command
    /// per line. A missing `node_modules` is the usual cause in a new thread worktree:
    /// git-ignored folders are not in it.
    pub(super) fn missing_ts_indexer(workspace_root: &Path, project: &str) -> IndexError {
        let cd = if project == "." {
            String::new()
        } else {
            format!("cd {project} && ")
        };
        if Self::has_modules(workspace_root, project) {
            return IndexError::missing(
                format!("scip-typescript not found for {project}"),
                MissingFix {
                    install: vec![
                        format!("npm install -g {SCIP_TYPESCRIPT_PACKAGE}"),
                        format!("{cd}npm install --save-dev {SCIP_TYPESCRIPT_PACKAGE}"),
                    ],
                    fetchable: true,
                    ..MissingFix::default()
                },
            );
        }
        let modules = if project == "." {
            "node_modules".to_string()
        } else {
            format!("{project}/node_modules")
        };
        IndexError::missing(
            format!("scip-typescript not found for {project}: {modules} is missing"),
            MissingFix {
                install: vec![format!("{cd}npm ci")],
                hint: Some(format!(
                    "a new thread worktree has no git-ignored folders: for every new one, set \
                     `scripts.setup` (for example `\"{cd}npm ci\"`) or `\"copy\": [\"{modules}\"]` \
                     in the main checkout's `.connor.jsonc` or `.connor/settings.local.jsonc`"
                )),
                ..MissingFix::default()
            },
        )
    }

    /// True when `project` or a parent folder up to the repo root has a `node_modules`.
    pub(super) fn has_modules(workspace_root: &Path, project: &str) -> bool {
        workspace_root
            .join(project)
            .ancestors()
            .take_while(|dir| dir.starts_with(workspace_root))
            .any(|dir| dir.join("node_modules").is_dir())
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::time::SystemTime;

    use protobuf::Message;

    use super::*;
    use crate::scip::cache::IndexerKind;

    fn git(dir: &Path, args: &[&str]) {
        let output = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
    }

    /// A main checkout with one commit and a linked worktree, as Connor makes a thread's.
    fn repo_with_worktree(tag: &str) -> (crate::scope::TestRepo, PathBuf, PathBuf) {
        let base = crate::scope::TestRepo::new(&format!("scip-wt-{tag}")).canonical();
        let main = base.join("main");
        std::fs::create_dir_all(&main).unwrap();
        std::fs::write(main.join("README.md"), "x\n").unwrap();
        git(&main, &["init", "-q"]);
        git(&main, &["add", "."]);
        git(&main, &["commit", "-q", "-m", "init"]);
        let tree = main.join(".connor-state/worktrees/t1");
        git(
            &main,
            &["worktree", "add", "-q", "-b", "t1", tree.to_str().unwrap()],
        );
        (base, main, tree)
    }

    fn plan(key: &str) -> IndexPlan {
        IndexPlan {
            kind: IndexerKind::Rust,
            label: "rust".to_string(),
            key: key.to_string(),
            dir_name: "rust".to_string(),
            prefix: String::new(),
        }
    }

    /// A decodable index with one document, cached in `root` under `key`.
    fn cache_index(root: &Path, key: &str) -> PathBuf {
        let mut index = scip::types::Index::new();
        index.metadata = Some(scip::types::Metadata::new()).into();
        let mut doc = scip::types::Document::new();
        doc.relative_path = "src/lib.rs".to_string();
        index.documents.push(doc);
        let file = IndexCacheHelpers::file(root, &plan(key));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, index.write_to_bytes().unwrap()).unwrap();
        let old = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        std::fs::File::options()
            .append(true)
            .open(&file)
            .unwrap()
            .set_modified(old)
            .unwrap();
        file
    }

    /// Every file of the main checkout's cache with its size and modified time.
    fn snapshot(main: &Path) -> Vec<(PathBuf, u64, SystemTime)> {
        let mut files = Vec::new();
        let mut dirs = vec![IndexCacheHelpers::cache_root(main)];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let meta = entry.metadata().unwrap();
                if meta.is_dir() {
                    dirs.push(entry.path());
                } else {
                    files.push((entry.path(), meta.len(), meta.modified().unwrap()));
                }
            }
        }
        files.sort();
        files
    }

    #[test]
    fn a_worktree_reuses_the_main_index_of_the_same_key_read_only() {
        let (_base, main, tree) = repo_with_worktree("same");
        cache_index(&main, "k1");
        let before = snapshot(&main);
        assert_eq!(WorktreeIndexHelpers::main_root(&tree), Some(main.clone()));

        let (index, status) = IndexCacheHelpers::load(&tree, &plan("k1")).unwrap();
        assert!(status.from_cache, "reused, no indexer run");
        assert_eq!(index.documents.len(), 1);
        assert!(
            !IndexCacheHelpers::file(&tree, &plan("k1")).exists(),
            "not copied into the worktree"
        );
        IndexCacheHelpers::prune(&tree, &[plan("k1")]);
        assert_eq!(snapshot(&main), before, "the main cache is not written");
    }

    #[test]
    fn a_worktree_never_reuses_a_main_index_of_another_key() {
        let (_base, main, tree) = repo_with_worktree("other");
        cache_index(&main, "k1");
        let before = snapshot(&main);
        assert_eq!(WorktreeIndexHelpers::main_file(&tree, &plan("k2")), None);
        // No Cargo workspace (and maybe no trust): the indexer cannot run, so this fails
        // instead of borrowing the `k1` index.
        assert!(IndexCacheHelpers::load(&tree, &plan("k2")).is_err());
        assert_eq!(snapshot(&main), before, "the main cache is not written");
    }

    #[test]
    fn an_unreadable_main_index_is_left_alone() {
        let (_base, main, tree) = repo_with_worktree("corrupt");
        let file = cache_index(&main, "k1");
        std::fs::write(&file, b"\xff\xff not protobuf").unwrap();
        let before = snapshot(&main);
        assert!(IndexCacheHelpers::load(&tree, &plan("k1")).is_err());
        assert_eq!(snapshot(&main), before, "not removed or rewritten");
    }

    #[test]
    fn the_main_checkout_has_no_main_to_borrow_from() {
        let (_base, main, _tree) = repo_with_worktree("self");
        assert_eq!(WorktreeIndexHelpers::main_root(&main), None);
        let plain = crate::scope::TestRepo::new("scip-wt-plain");
        assert_eq!(WorktreeIndexHelpers::main_root(&plain), None);
    }

    #[test]
    fn a_missing_node_modules_says_how_to_install_it() {
        let dir = crate::scope::TestRepo::new("scip-wt-modules");
        std::fs::create_dir_all(dir.join("apps/web")).unwrap();
        let err = WorktreeIndexHelpers::missing_ts_indexer(&dir, "apps/web");
        assert_eq!(
            err.reason,
            "scip-typescript not found for apps/web: apps/web/node_modules is missing"
        );
        let fix = err.missing.unwrap();
        assert_eq!(fix.install, ["cd apps/web && npm ci"]);
        assert!(!fix.fetchable, "the fetched copy needs node_modules too");
        let hint = fix.hint.unwrap();
        assert!(hint.contains("scripts.setup"), "{hint}");
        assert!(
            hint.contains("\"copy\": [\"apps/web/node_modules\"]"),
            "{hint}"
        );

        std::fs::create_dir_all(dir.join("apps/web/node_modules")).unwrap();
        let err = WorktreeIndexHelpers::missing_ts_indexer(&dir, "apps/web");
        assert_eq!(err.reason, "scip-typescript not found for apps/web");
        let fix = err.missing.unwrap();
        assert_eq!(
            fix.install,
            [
                "npm install -g @sourcegraph/scip-typescript",
                "cd apps/web && npm install --save-dev @sourcegraph/scip-typescript",
            ]
        );
        assert!(fix.fetchable);
    }
}
