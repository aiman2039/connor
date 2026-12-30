//! Texts and files that the user gives to every thread, of one project or of all. Only this
//! user has them: they are in the home folder, not in the repo, and outlive a thread.
//!
//! `~/.connor/repos/<repo>/context.json` is for one project, `~/.connor/context.json` for
//! all. A file is kept by its path and read each time.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::prompt_parts::{MAX_PINS, PromptParts};
use crate::scope::{AtomicFile, RepoTrust, UserState};

const FILE: &str = "context.json";

/// The threads that get it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeptFor {
    /// Every thread of this project.
    Project,
    /// Every thread of every project.
    Everywhere,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptContext {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub texts: Vec<String>,
    /// Repo-relative, or absolute.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

impl KeptContext {
    /// Nothing when there is no file yet. A file that cannot be read is an error, so it is
    /// never written over.
    pub fn load(root: &Path, kept: KeptFor) -> Result<Self, String> {
        let Some(path) = Self::path(root, kept) else {
            return Ok(Self::default());
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(format!("cannot read `{}`: {err}", path.display())),
        };
        serde_json::from_str(&text).map_err(|err| format!("`{}`: {err}", path.display()))
    }

    /// Reads it, changes it and saves it.
    pub fn change(
        root: &Path,
        kept: KeptFor,
        change: impl FnOnce(&mut Self) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut all = Self::load(root, kept)?;
        change(&mut all)?;
        let failed = |err: std::io::Error| format!("cannot save the context: {err}");
        UserState::ensure(root).map_err(failed)?;
        let path = Self::path(root, kept).ok_or("cannot find the home folder (HOME is not set)")?;
        let text = serde_json::to_string_pretty(&all).map_err(|err| err.to_string())?;
        AtomicFile::write(&path, format!("{text}\n").as_bytes()).map_err(failed)
    }

    /// See [`PromptParts::set_text`].
    pub fn set_text(&mut self, old: Option<&str>, text: &str) -> Result<(), String> {
        let mut parts = PromptParts {
            texts: self.texts.clone(),
            ..PromptParts::default()
        };
        parts.set_text(old, text)?;
        self.texts = parts.texts;
        Ok(())
    }

    /// Adds a file that can go along now, and returns the path it is kept by.
    pub fn add_file(&mut self, root: &Path, kept: KeptFor, raw: &str) -> Result<String, String> {
        let mut path = PromptParts::pin_path(root, raw)?;
        // Another project has another root, and the worktree of a thread goes away.
        if kept == KeptFor::Everywhere && Path::new(&path).is_relative() {
            let main = RepoTrust::main_root(root).join(&path);
            path = main.to_string_lossy().to_string();
        }
        PromptParts::read_pin(root, &path)?;
        if !self.files.contains(&path) {
            if self.files.len() == MAX_PINS {
                return Err(format!("at most {MAX_PINS} files"));
            }
            self.files.push(path.clone());
        }
        Ok(path)
    }

    fn path(root: &Path, kept: KeptFor) -> Option<PathBuf> {
        match kept {
            KeptFor::Project => Some(UserState::dir(root).join(FILE)),
            KeptFor::Everywhere => Some(UserState::repos_dir(root)?.parent()?.join(FILE)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scope::TestRepo;

    #[test]
    fn a_broken_file_is_said_and_never_written_over() {
        let root = TestRepo::new("kept-broken").canonical();
        let add = |text: &str| {
            KeptContext::change(&root, KeptFor::Project, |all| all.set_text(None, text))
        };
        add("one").unwrap();
        let path = KeptContext::path(&root, KeptFor::Project).unwrap();
        std::fs::write(&path, "{ broken").unwrap();
        assert!(add("two").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ broken");
        let all = PromptParts::default().lasting(&root, &[]);
        assert!(all.len() == 1 && all[0].text.is_err(), "{all:?}");
    }

    #[test]
    fn a_secret_is_not_kept_nor_read() {
        let root = TestRepo::new("kept-secret").canonical();
        std::fs::write(root.join(".env"), "SECRET=1").unwrap();
        for kept in [KeptFor::Project, KeptFor::Everywhere] {
            let add = KeptContext::change(&root, kept, |all| {
                all.add_file(&root, kept, ".env").map(|_| ())
            });
            assert!(add.is_err());
        }
        // Also when the file names one.
        KeptContext::change(&root, KeptFor::Project, |all| {
            all.files.push(".env".into());
            Ok(())
        })
        .unwrap();
        let all = PromptParts::default().lasting(&root, &[]);
        assert!(all.len() == 1 && all[0].text.is_err(), "{all:?}");
    }
}
