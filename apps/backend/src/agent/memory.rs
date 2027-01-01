//! The repo's memory file (`MEMORY.md` at the repo root): one line per thing the user tells
//! the agent to keep, added with `connor memory add`. It is a part of the system prompt of
//! every thread and of the `[context]` note a CLI thread gets, both through
//! `PromptParts::lasting`. It is not a rule file: it does not count against the rules budget.
//! A thread in a worktree uses the file of the checkout that owns the worktree.

use std::path::{Path, PathBuf};

use super::worktree::WorktreeHelpers;
use super::{MAX_PIN_BYTES, PromptParts};
use crate::scope::AtomicFile;

/// The memory file at the repo root.
pub const MEMORY_FILE: &str = "MEMORY.md";

/// What the file starts with when it is made.
const HEADER: &str =
    "# Memory\n\nThings Connor keeps for this repo; each line is in the agent's system prompt.\n\n";

pub struct MemoryHelpers;

impl MemoryHelpers {
    /// The checkout whose memory file holds for `root`: the one outside all of Connor's
    /// worktrees (a worktree can be in another one).
    pub(super) fn home(root: &Path) -> PathBuf {
        let mut home = root.to_path_buf();
        loop {
            let outer = WorktreeHelpers::main_root(&home);
            if outer == home {
                return home;
            }
            home = outer;
        }
    }

    /// The path of the memory file that holds for `root`.
    pub fn path(root: &Path) -> PathBuf {
        Self::home(root).join(MEMORY_FILE)
    }

    /// The memory text; `None` when the file is missing or empty. A file the model must not
    /// get is an error, by the rules for a pinned file: a link out of the repo, no text, too
    /// large.
    pub fn read(root: &Path) -> Result<Option<String>, String> {
        let home = Self::home(root);
        match home.join(MEMORY_FILE).symlink_metadata() {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            _ => {}
        }
        let text = PromptParts::read_pin(&home, MEMORY_FILE)?;
        Ok(Some(text).filter(|text| !text.trim().is_empty()))
    }

    /// Appends one memory line to the file (made when it is missing) and returns the file's
    /// path. New lines and runs of spaces in `text` become one space. A file that cannot be
    /// read is left as it is.
    pub fn add(root: &Path, text: &str) -> Result<PathBuf, String> {
        let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() {
            return Err("the memory is empty".to_string());
        }
        let path = Self::path(root);
        let mut content = Self::read(root)?.unwrap_or_else(|| HEADER.to_string());
        if !content.ends_with('\n') {
            content.push('\n');
        }
        content.push_str(&format!("- {line}\n"));
        if content.len() as u64 > MAX_PIN_BYTES {
            return Err(format!(
                "`{MEMORY_FILE}` would be over its limit of {} KB; make it shorter first",
                MAX_PIN_BYTES / 1024
            ));
        }
        AtomicFile::write(&path, content.as_bytes())
            .map_err(|err| format!("cannot write {}: {err}", path.display()))?;
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scope::TestRepo;

    #[test]
    fn add_writes_one_line_per_memory_and_read_gives_it_back() {
        let root = TestRepo::new("agent-memory").canonical();
        assert_eq!(MemoryHelpers::read(&root), Ok(None));
        let path = MemoryHelpers::add(&root, "  runs with\nnpm ci ").unwrap();
        assert_eq!(path, root.join(MEMORY_FILE));
        MemoryHelpers::add(&root, "never edits the lock file").unwrap();
        let text = MemoryHelpers::read(&root).unwrap().unwrap();
        assert!(text.starts_with(HEADER), "{text}");
        assert!(
            text.ends_with("- runs with npm ci\n- never edits the lock file\n"),
            "{text}"
        );
        assert!(MemoryHelpers::add(&root, "  ").is_err());
    }

    #[test]
    fn a_file_that_cannot_be_read_is_refused_and_left_as_it_is() {
        let root = TestRepo::new("agent-memory-bad").canonical();
        let path = root.join(MEMORY_FILE);
        let large = vec![b'x'; usize::try_from(MAX_PIN_BYTES).unwrap() + 1];
        for bytes in [b"- caf\xe9\n".to_vec(), large] {
            std::fs::write(&path, &bytes).unwrap();
            assert!(MemoryHelpers::read(&root).is_err());
            assert!(MemoryHelpers::add(&root, "more").is_err());
            assert!(std::fs::read(&path).unwrap() == bytes, "the file changed");
        }
        // A line that would make the file too large is not added.
        let full = vec![b'x'; usize::try_from(MAX_PIN_BYTES).unwrap()];
        std::fs::write(&path, &full).unwrap();
        assert!(MemoryHelpers::add(&root, "more").is_err());
        assert!(std::fs::read(&path).unwrap() == full, "the file changed");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_repo_is_refused() {
        let root = TestRepo::new("agent-memory-link").canonical();
        let outside = TestRepo::new("agent-memory-outside").canonical();
        std::fs::write(outside.join("private.txt"), "PRIVATE").unwrap();
        std::os::unix::fs::symlink(outside.join("private.txt"), root.join(MEMORY_FILE)).unwrap();
        let err = MemoryHelpers::read(&root).unwrap_err();
        assert!(err.contains("outside the repo"), "{err}");
        assert!(MemoryHelpers::add(&root, "more").is_err());
        let text = std::fs::read_to_string(outside.join("private.txt")).unwrap();
        assert_eq!(text, "PRIVATE");
    }

    #[test]
    fn a_worktree_uses_the_memory_of_the_checkout_that_owns_it() {
        let root = TestRepo::new("agent-memory-worktree").canonical();
        let outer = root.join(".connor-state/worktrees/t1");
        let inner = outer.join(".connor-state/worktrees/t2");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(outer.join(MEMORY_FILE), "- old\n").unwrap();
        MemoryHelpers::add(&root, "new").unwrap();
        for dir in [&outer, &inner] {
            assert_eq!(MemoryHelpers::path(dir), root.join(MEMORY_FILE));
            let text = MemoryHelpers::read(dir).unwrap().unwrap();
            assert!(text.ends_with("- new\n") && !text.contains("old"), "{text}");
        }
    }
}
