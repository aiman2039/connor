//! The repo's memory file (`MEMORY.md` at the repo root): one line per thing the user tells
//! the agent to keep, added with `connor memory add`. It is a part of the system prompt of
//! every thread (`runner_prompt.rs`) and of the `[context]` note a CLI thread gets
//! (`PromptParts::lasting`). It is not a rule file: it does not count against the rules
//! budget.

use std::path::{Path, PathBuf};

use crate::scope::AtomicFile;

/// The memory file at the repo root.
pub const MEMORY_FILE: &str = "MEMORY.md";

/// What the file starts with when it is made.
const HEADER: &str =
    "# Memory\n\nThings Connor keeps for this repo; each line is in the agent's system prompt.\n\n";

pub struct MemoryHelpers;

impl MemoryHelpers {
    /// The path of the memory file of `root`.
    pub fn path(root: &Path) -> PathBuf {
        root.join(MEMORY_FILE)
    }

    /// The memory text, or `None` when the file is missing or empty.
    #[must_use]
    pub fn read(root: &Path) -> Option<String> {
        std::fs::read_to_string(Self::path(root))
            .ok()
            .filter(|text| !text.trim().is_empty())
    }

    /// Appends one memory line to the file (made when it is missing) and returns the file's
    /// path. New lines and runs of spaces in `text` become one space.
    pub fn add(root: &Path, text: &str) -> Result<PathBuf, String> {
        let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() {
            return Err("the memory is empty".to_string());
        }
        let path = Self::path(root);
        let mut content = std::fs::read_to_string(&path).unwrap_or_else(|_| HEADER.to_string());
        if !content.is_empty() && !content.ends_with('\n') {
            content.push('\n');
        }
        content.push_str(&format!("- {line}\n"));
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
        assert_eq!(MemoryHelpers::read(&root), None);
        let path = MemoryHelpers::add(&root, "  runs with\nnpm ci ").unwrap();
        assert_eq!(path, root.join(MEMORY_FILE));
        MemoryHelpers::add(&root, "never edits the lock file").unwrap();
        let text = MemoryHelpers::read(&root).unwrap();
        assert!(text.starts_with(HEADER), "{text}");
        assert!(
            text.ends_with("- runs with npm ci\n- never edits the lock file\n"),
            "{text}"
        );
        assert!(MemoryHelpers::add(&root, "  ").is_err());
    }
}
