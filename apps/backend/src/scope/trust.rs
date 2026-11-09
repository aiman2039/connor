//! Per-user record of the repos whose own code Connor may run.
//!
//! A repo can run code through Connor: hooks, checks and MCP servers from `.connor.jsonc`,
//! `build.rs` and proc macros through `rust-analyzer` and `cargo`, and its own
//! `scip-typescript`. None of that runs until the user trusts the repo. The record is in
//! the home folder, so a repo cannot trust itself. A git worktree shares the trust of its
//! main checkout.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

/// Set to `1` to trust the repo for one run (CI).
pub const TRUST_ENV: &str = "CONNOR_TRUST_REPO";
const STORE_FILE: &str = ".connor/trusted-repos.json";

/// Set by `--trust`: trust the repo for this process only.
static ASSUMED: AtomicBool = AtomicBool::new(false);

#[derive(Default, Serialize, Deserialize)]
struct TrustStore {
    repos: BTreeSet<PathBuf>,
}

pub struct RepoTrust;

impl RepoTrust {
    /// `--trust`: trust every repo for this process. Nothing is saved.
    pub fn assume_for_this_process() {
        ASSUMED.store(true, Ordering::Relaxed);
    }

    /// True when code from this repo may run.
    pub fn is_trusted(root: &Path) -> bool {
        ASSUMED.load(Ordering::Relaxed)
            || std::env::var(TRUST_ENV).is_ok_and(|v| v == "1")
            || Self::store_path().is_some_and(|store| Self::listed(&store, root))
    }

    /// Records the user's decision to trust this repo.
    pub fn trust(root: &Path) -> Result<(), String> {
        let store = Self::store_path().ok_or("cannot find the home folder (HOME is not set)")?;
        Self::add(&store, root)
    }

    /// Why repo code did not run, and what to do about it.
    pub fn refusal(root: &Path) -> String {
        format!(
            "repo `{}` is not trusted, so Connor runs no code from it (hooks, checks, MCP servers, build scripts, its scip-typescript). Run Connor in a terminal and answer the trust prompt, or pass `--trust`, or set {TRUST_ENV}=1 (CI).",
            root.display()
        )
    }

    fn store_path() -> Option<PathBuf> {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join(STORE_FILE))
    }

    fn read(store: &Path) -> TrustStore {
        std::fs::read_to_string(store)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    fn listed(store: &Path, root: &Path) -> bool {
        Self::read(store).repos.contains(&Self::main_root(root))
    }

    fn add(store: &Path, root: &Path) -> Result<(), String> {
        let mut record = Self::read(store);
        record.repos.insert(Self::main_root(root));
        let text = serde_json::to_string_pretty(&record).map_err(|err| err.to_string())?;
        if let Some(dir) = store.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|err| format!("cannot create {}: {err}", dir.display()))?;
        }
        let tmp = store.with_extension(format!("tmp{}", std::process::id()));
        std::fs::write(&tmp, text)
            .map_err(|err| format!("cannot write {}: {err}", tmp.display()))?;
        std::fs::rename(&tmp, store)
            .map_err(|err| format!("cannot write {}: {err}", store.display()))
    }

    /// The checkout that owns `root`: the main checkout for a linked git worktree, else
    /// `root`. A `.git` file only counts when the main repo points back at it, so a repo
    /// cannot borrow the trust of another repo with a forged `.git` file.
    fn main_root(root: &Path) -> PathBuf {
        let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        Self::linked_worktree_main(&root).unwrap_or(root)
    }

    fn linked_worktree_main(root: &Path) -> Option<PathBuf> {
        let dot_git = root.join(".git");
        if !dot_git.is_file() {
            return None;
        }
        let text = std::fs::read_to_string(&dot_git).ok()?;
        let gitdir = root.join(text.trim().strip_prefix("gitdir:")?.trim());
        let gitdir = gitdir.canonicalize().ok()?;
        let back = std::fs::read_to_string(gitdir.join("gitdir")).ok()?;
        if Path::new(back.trim()).canonicalize().ok()? != dot_git {
            return None;
        }
        let worktrees = gitdir.parent()?;
        let common = worktrees.parent()?;
        if worktrees.file_name()? != "worktrees" || common.file_name()? != ".git" {
            return None;
        }
        common.parent().map(Path::to_path_buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("connor-trust-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    #[test]
    fn a_repo_is_trusted_only_after_it_is_added() {
        let dir = temp("add");
        let store = dir.join("home/.connor/trusted-repos.json");
        let repo = dir.join("repo");
        let other = dir.join("other");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        assert!(!RepoTrust::listed(&store, &repo));
        RepoTrust::add(&store, &repo).unwrap();
        assert!(RepoTrust::listed(&store, &repo));
        assert!(!RepoTrust::listed(&store, &other));
    }

    /// A main checkout with one linked worktree, as `git worktree add` makes it.
    fn linked_repo(dir: &Path) -> (PathBuf, PathBuf) {
        let main = dir.join("main");
        let tree = main.join(".connor-state/worktrees/t1");
        let admin = main.join(".git/worktrees/t1");
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::create_dir_all(&admin).unwrap();
        std::fs::write(tree.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
        std::fs::write(
            admin.join("gitdir"),
            format!("{}\n", tree.join(".git").display()),
        )
        .unwrap();
        (main, tree)
    }

    #[test]
    fn a_linked_worktree_shares_the_trust_of_its_main_checkout() {
        let dir = temp("worktree");
        let store = dir.join("trusted.json");
        let (main, tree) = linked_repo(&dir);
        RepoTrust::add(&store, &main).unwrap();
        assert!(RepoTrust::listed(&store, &tree));
    }

    #[test]
    fn a_forged_git_file_does_not_borrow_trust() {
        let dir = temp("forged");
        let store = dir.join("trusted.json");
        let (main, _) = linked_repo(&dir);
        RepoTrust::add(&store, &main).unwrap();
        let evil = dir.join("evil");
        std::fs::create_dir_all(&evil).unwrap();
        let admin = main.join(".git/worktrees/t1");
        std::fs::write(evil.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
        assert!(!RepoTrust::listed(&store, &evil));
    }
}
