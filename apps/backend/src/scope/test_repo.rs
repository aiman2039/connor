//! Temp folders for tests, removed when dropped. In the library, not behind `cfg(test)`,
//! so the CLI's tests can use it too. Each has a home folder of its own beside it: the
//! session data of the repo ([`super::UserState`]) goes there, not to the user's `~/.connor`.

use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

static NEXT: AtomicUsize = AtomicUsize::new(0);
/// The canonical paths of the test repos of this process. Always empty outside tests.
static LIVE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// A new empty temp folder. It and its contents go when this is dropped.
#[derive(Debug)]
pub struct TestRepo {
    path: PathBuf,
}

impl TestRepo {
    /// `connor-<tag>-<process>-<n>` under the temp folder; a leftover folder of that name
    /// is replaced.
    #[must_use]
    #[allow(
        clippy::expect_used,
        reason = "a test without its temp folder cannot run"
    )]
    pub fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "connor-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        let _ = std::fs::remove_dir_all(Self::home_beside(&path));
        std::fs::create_dir_all(&path).expect("create test folder");
        let real = path.canonicalize().expect("canonicalize test folder");
        LIVE.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(real);
        Self { path }
    }

    /// The home folder of the test repo that is or holds `path`; `None` when no test repo
    /// of this process does.
    #[must_use]
    pub fn home_of(path: &Path) -> Option<PathBuf> {
        let live = LIVE.lock().unwrap_or_else(PoisonError::into_inner);
        if live.is_empty() {
            return None;
        }
        let real = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        live.iter()
            .find(|repo| real.starts_with(repo))
            .map(|repo| Self::home_beside(repo))
    }

    fn home_beside(path: &Path) -> PathBuf {
        path.with_added_extension("home")
    }

    /// Resolves symlinks in the path, for tests that compare with `Path::canonicalize`.
    #[must_use]
    #[allow(
        clippy::expect_used,
        reason = "a test without its temp folder cannot run"
    )]
    pub fn canonical(mut self) -> Self {
        self.path = self.path.canonicalize().expect("canonicalize test folder");
        self
    }

    /// The folder as an owned path, for code that takes one.
    #[must_use]
    pub fn to_path_buf(&self) -> PathBuf {
        self.path.clone()
    }
}

impl Deref for TestRepo {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for TestRepo {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl Drop for TestRepo {
    fn drop(&mut self) {
        if let Ok(real) = self.path.canonicalize() {
            LIVE.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .retain(|repo| *repo != real);
        }
        let _ = std::fs::remove_dir_all(Self::home_beside(&self.path));
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_repo_exists_until_dropped() {
        let repo = TestRepo::new("support");
        let path = repo.to_path_buf();
        assert!(path.is_dir());
        std::fs::write(repo.join("x"), "1").unwrap();
        drop(repo);
        assert!(!path.exists());
    }

    #[test]
    fn a_test_repo_has_its_own_home_until_dropped() {
        let repo = TestRepo::new("support-home");
        std::fs::create_dir_all(repo.join("a")).unwrap();
        let home = TestRepo::home_of(&repo.join("a")).unwrap();
        assert!(!home.starts_with(repo.canonicalize().unwrap()));
        std::fs::create_dir_all(home.join("x")).unwrap();
        let path = repo.to_path_buf();
        drop(repo);
        assert!(!home.exists());
        assert_eq!(TestRepo::home_of(&path), None);
    }

    #[test]
    fn two_repos_have_different_paths() {
        assert_ne!(
            TestRepo::new("support").to_path_buf(),
            TestRepo::new("support").to_path_buf()
        );
    }
}
