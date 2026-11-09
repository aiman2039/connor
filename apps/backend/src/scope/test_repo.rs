//! Temp folders for tests, removed when dropped. In the library, not behind `cfg(test)`,
//! so the CLI's tests can use it too.

use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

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
        std::fs::create_dir_all(&path).expect("create test folder");
        Self { path }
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
    fn two_repos_have_different_paths() {
        assert_ne!(
            TestRepo::new("support").to_path_buf(),
            TestRepo::new("support").to_path_buf()
        );
    }
}
