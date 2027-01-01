//! Texts and files that the user gives to every thread, of one project or of all. Only this
//! user has them: they are in the home folder, not in the repo, and outlive a thread.
//!
//! `~/.connor/repos/<repo>/context.json` is for one project, `~/.connor/context.json` for
//! all. A file is kept by its path and read each time. Both are JSONC: Connor puts a comment
//! on each key, and the user can edit them by hand.

use std::path::{Path, PathBuf};

use jsonc_parser::cst::{CstInputValue, CstRootNode};
use serde::Deserialize;

use super::prompt_parts::{MAX_PINS, PromptParts};
use crate::config::{CommentedFile, EmptyValue};
use crate::scope::{AtomicFile, RepoTrust, UserState};

const FILE: &str = "context.json";
/// The file for all projects, in the home folder.
const USER_FILE: &str = ".connor/context.json";

/// Every key of the file with its comment. When you change a line here, add the old one to
/// `old` of [`KeptFor::comments`].
const KEY_COMMENTS: [(&str, &[&str]); 2] = [
    (
        "texts",
        &[
            "  // Texts that go with every message, at most 8.",
            "  // \"texts\": [\"Be brief and concise.\"],",
        ],
    ),
    (
        "files",
        &[
            "  // Files whose text goes with every message, at most 8 of 16 KB each. A path",
            "  // starts with `/` or `~/`, or is relative to the repo.",
            "  // \"files\": [\"~/notes/style.md\"],",
        ],
    ),
];

/// The threads that get it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeptFor {
    /// Every thread of this project.
    Project,
    /// Every thread of every project.
    Everywhere,
}

impl KeptFor {
    fn comments(self) -> CommentedFile {
        CommentedFile {
            header: match self {
                Self::Project => {
                    "// Your context for every thread of this project; only you have it.\n// `/context` in `connor tui` changes it too.\n// More: https://github.com/aiman2039/connor/blob/master/docs/agent.md#what-goes-with-your-messages-context\n"
                }
                Self::Everywhere => {
                    "// Your context for every thread of every project; only you have it.\n// `/context` in `connor tui` changes it too.\n// More: https://github.com/aiman2039/connor/blob/master/docs/agent.md#what-goes-with-your-messages-context\n"
                }
            },
            keys: &KEY_COMMENTS,
            old: &[],
            empty: Some(EmptyValue::List),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct KeptContext {
    #[serde(default)]
    pub texts: Vec<String>,
    /// Repo-relative, or absolute.
    #[serde(default)]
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
        let failed = |err: String| format!("`{}`: {err}", path.display());
        let value = jsonc_parser::parse_to_serde_value(&text, &Default::default())
            .map_err(|err| failed(err.to_string()))?
            .ok_or_else(|| failed("the file is empty".to_string()))?;
        serde_json::from_value(value).map_err(|err| failed(err.to_string()))
    }

    /// Makes the file for all projects when it is missing, with every key and its comment,
    /// and brings Connor's comments in it up to date. True when it changed the file.
    pub fn update_user_file(home: &Path) -> std::io::Result<bool> {
        KeptFor::Everywhere.comments().update(&home.join(USER_FILE))
    }

    /// Reads it, changes it and saves it; the user's comments stay.
    pub fn change(
        root: &Path,
        kept: KeptFor,
        change: impl FnOnce(&mut Self) -> Result<(), String>,
    ) -> Result<(), String> {
        let old = Self::load(root, kept)?;
        let mut all = old.clone();
        change(&mut all)?;
        let failed = |err: std::io::Error| format!("cannot save the context: {err}");
        UserState::ensure(root).map_err(failed)?;
        let path = Self::path(root, kept).ok_or("cannot find the home folder (HOME is not set)")?;
        kept.comments().update(&path).map_err(failed)?;
        // The file can be a link into a dotfiles folder: the link stays.
        let path = std::fs::canonicalize(&path).map_err(failed)?;
        let text = std::fs::read_to_string(&path).map_err(failed)?;
        let invalid = || format!("`{}` is not a JSONC object", path.display());
        let file = CstRootNode::parse(&text, &Default::default()).map_err(|_| invalid())?;
        let top = file.object_value().ok_or_else(invalid)?;
        for (key, before, after) in [
            ("texts", &old.texts, &all.texts),
            ("files", &old.files, &all.files),
        ] {
            if before == after {
                continue;
            }
            let list = after.iter().cloned().map(CstInputValue::String).collect();
            let list = CstInputValue::Array(list);
            match top.get(key) {
                Some(prop) => prop.set_value(list),
                None => {
                    top.append(key, list);
                }
            }
        }
        AtomicFile::write(&path, file.to_string().as_bytes()).map_err(failed)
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
    fn the_file_has_every_key_with_its_comment_and_keeps_the_users_lines() {
        let root = TestRepo::new("kept-comments").canonical();
        let home = TestRepo::home_of(&root).unwrap();
        let path = home.join(USER_FILE);
        assert!(KeptContext::update_user_file(&home).unwrap());
        assert!(!KeptContext::update_user_file(&home).unwrap());
        assert_eq!(KeptContext::path(&root, KeptFor::Everywhere).unwrap(), path);
        let made = std::fs::read_to_string(&path).unwrap();
        let want = format!(
            "{{\n{}\n  \"texts\": [],\n{}\n  \"files\": []\n}}\n",
            KEY_COMMENTS[0].1.join("\n"),
            KEY_COMMENTS[1].1.join("\n"),
        );
        assert!(made.ends_with(&want), "{made}");
        let load = || KeptContext::load(&root, KeptFor::Everywhere).unwrap();
        assert_eq!(load(), KeptContext::default());

        // A file of an older version, with a line of the user.
        std::fs::write(&path, "{\n  // mine\n  \"texts\": [\"one\"]\n}\n").unwrap();
        KeptContext::change(&root, KeptFor::Everywhere, |all| all.set_text(None, "two")).unwrap();
        assert_eq!(load().texts, ["one", "two"]);
        let text = std::fs::read_to_string(&path).unwrap();
        for part in ["// mine", "\"files\": []"] {
            assert!(text.contains(part), "{part} in {text}");
        }
        for (key, lines) in KEY_COMMENTS {
            assert_eq!(
                text.matches(&lines.join("\n")).count(),
                1,
                "{key} in {text}"
            );
        }
        assert!(!KeptContext::update_user_file(&home).unwrap());
    }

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
