//! Input history: every sent message and command, per thread, newest last. Kept in
//! memory and in `.connor-state/tui-history.jsonl` (one JSON line per entry, capped).

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Entries kept in memory and loaded from the file.
pub const HISTORY_CAP: usize = 500;
/// The file is rewritten with the last [`HISTORY_CAP`] entries once it holds this many.
const REWRITE_AT: usize = HISTORY_CAP + HISTORY_CAP / 5;
const FILE: &str = "tui-history.jsonl";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    /// The thread it was sent to; `None` before a thread existed.
    pub thread: Option<String>,
    pub text: String,
}

/// ↑ ↓ browsing: which entry is shown, and the draft to go back to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recall {
    /// 0 = newest entry of the thread.
    pub pos: usize,
    pub draft: String,
    /// The entry put in the input; editing it ends browsing.
    pub shown: String,
}

/// Ctrl+R reverse search.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HistorySearch {
    pub query: String,
    /// Index into the ranked matches (Ctrl+R again = next).
    pub skip: usize,
    /// The match shown in the input, if any.
    pub found: Option<String>,
    /// The input before the search (Esc puts it back).
    pub original: String,
}

#[derive(Debug, Default)]
pub struct InputHistory {
    entries: Vec<HistoryEntry>,
    /// `None`: memory only (no file).
    path: Option<PathBuf>,
    lines_on_disk: usize,
}

impl InputHistory {
    /// Loads `<root>/.connor-state/tui-history.jsonl`; a missing or bad file gives an
    /// empty history, and bad lines are skipped.
    pub fn load(root: &Path) -> Self {
        let path = root.join(".connor-state").join(FILE);
        let lines: Vec<HistoryEntry> = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        let lines_on_disk = lines.len();
        let skip = lines.len().saturating_sub(HISTORY_CAP);
        Self {
            entries: lines.into_iter().skip(skip).collect(),
            path: Some(path),
            lines_on_disk,
        }
    }

    #[cfg(test)]
    pub fn entries(&self) -> &[HistoryEntry] {
        &self.entries
    }

    /// Adds an entry unless it repeats the thread's last one; writes it to the file.
    pub fn push(&mut self, thread: Option<&str>, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        let last = self
            .entries
            .iter()
            .rev()
            .find(|e| e.thread.as_deref() == thread);
        if last.is_some_and(|e| e.text == text) {
            return;
        }
        let entry = HistoryEntry {
            thread: thread.map(str::to_string),
            text: text.to_string(),
        };
        self.append(&entry);
        self.entries.push(entry);
        if self.entries.len() > HISTORY_CAP {
            let extra = self.entries.len() - HISTORY_CAP;
            self.entries.drain(..extra);
        }
        if self.lines_on_disk >= REWRITE_AT {
            self.rewrite();
        }
    }

    /// The thread's entries, newest first, without repeats next to each other. With no
    /// thread: every entry.
    pub fn for_thread(&self, thread: Option<&str>) -> Vec<&str> {
        let mut texts: Vec<&str> = Vec::new();
        for entry in self.entries.iter().rev() {
            if thread.is_some() && entry.thread.as_deref() != thread {
                continue;
            }
            if texts.last() != Some(&entry.text.as_str()) {
                texts.push(&entry.text);
            }
        }
        texts
    }

    /// Ctrl+R matches over every thread: entries that contain `query` (any case), each
    /// text once. Entries that start with the query come first; newest first within
    /// each rank. An empty query matches everything.
    pub fn search(&self, query: &str) -> Vec<&str> {
        let needle = query.to_lowercase();
        let mut seen = std::collections::HashSet::new();
        let mut ranked: Vec<(u8, &str)> = Vec::new();
        for entry in self.entries.iter().rev() {
            let text = entry.text.as_str();
            if !seen.insert(text) {
                continue;
            }
            let hay = text.to_lowercase();
            let rank = if hay.starts_with(&needle) {
                0
            } else if hay.contains(&needle) {
                1
            } else {
                continue;
            };
            ranked.push((rank, text));
        }
        ranked.sort_by_key(|(rank, _)| *rank);
        ranked.into_iter().map(|(_, text)| text).collect()
    }

    fn append(&mut self, entry: &HistoryEntry) {
        let Some(path) = &self.path else {
            return;
        };
        let Ok(line) = serde_json::to_string(entry) else {
            return;
        };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let written = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .and_then(|mut file| writeln!(file, "{line}"));
        if written.is_ok() {
            self.lines_on_disk += 1;
        }
    }

    fn rewrite(&mut self) {
        let Some(path) = &self.path else {
            return;
        };
        let text: String = self
            .entries
            .iter()
            .filter_map(|e| serde_json::to_string(e).ok())
            .map(|line| line + "\n")
            .collect();
        if std::fs::write(path, text).is_ok() {
            self.lines_on_disk = self.entries.len();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "connor-history-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn keeps_threads_apart_and_skips_repeats() {
        let mut h = InputHistory::default();
        h.push(Some("t1"), "a");
        h.push(Some("t1"), "a");
        h.push(Some("t2"), "x");
        h.push(Some("t1"), "b");
        h.push(Some("t1"), "  ");
        assert_eq!(h.for_thread(Some("t1")), vec!["b", "a"]);
        assert_eq!(h.for_thread(Some("t2")), vec!["x"]);
        assert_eq!(h.for_thread(None), vec!["b", "x", "a"]);
    }

    #[test]
    fn search_ranks_prefix_first_then_newest() {
        let mut h = InputHistory::default();
        for text in ["fix the parser", "parser tests", "/new parse", "run parser"] {
            h.push(Some("t"), text);
        }
        h.push(Some("u"), "fix the parser");
        assert_eq!(
            h.search("PARSER"),
            vec!["parser tests", "fix the parser", "run parser"]
        );
        assert_eq!(h.search("/n"), vec!["/new parse"]);
        assert_eq!(h.search("").len(), 4);
        assert!(h.search("nothing").is_empty());
    }

    #[test]
    fn persists_and_caps_the_file() {
        let root = root();
        let mut h = InputHistory::load(&root);
        for i in 0..REWRITE_AT + 3 {
            h.push(Some("t"), &format!("m{i}"));
        }
        assert_eq!(h.entries().len(), HISTORY_CAP);
        let file = root.join(".connor-state").join(FILE);
        let lines = std::fs::read_to_string(&file).unwrap().lines().count();
        assert!(lines <= REWRITE_AT, "file has {lines} lines");
        std::fs::write(
            &file,
            std::fs::read_to_string(&file).unwrap() + "not json\n",
        )
        .unwrap();
        let again = InputHistory::load(&root);
        assert_eq!(again.entries().len(), HISTORY_CAP);
        let last = format!("m{}", REWRITE_AT + 2);
        assert_eq!(again.for_thread(Some("t"))[0], last);
        let _ = std::fs::remove_dir_all(&root);
    }
}
