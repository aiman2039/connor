//! Repo file search for `@path` mentions: the files git does not ignore (tracked and
//! untracked), ranked with the scope's files first, then by a fuzzy score.

use std::path::Path;
#[cfg(test)]
use std::process::Command;

/// Results a search returns at most.
pub const FILE_SEARCH_LIMIT: usize = 50;
/// Files listed at most (a guard for very large trees).
const MAX_FILES: usize = 100_000;
/// Folders the fallback walker never enters.
const SKIPPED_DIRS: &[&str] = &[".git", "target", "node_modules"];
/// Connor's own state; never offered, even where `.gitignore` does not list it.
const STATE_DIRS: &[&str] = &[".connor-state/", ".connor-cache/"];

/// What to search for.
pub struct FileQuery<'a> {
    /// Fuzzy text; empty lists the files in path order.
    pub query: &'a str,
    /// Repo-relative scope folder; its files come first. `.` or empty = no preference.
    pub scope: &'a str,
    pub limit: usize,
}

pub struct FileSearch;

impl FileSearch {
    /// The names in `folder` that start with `start` (any case), sorted; a folder ends with
    /// `/`. Hidden names only when `start` begins with a dot. For a folder outside the repo.
    pub fn in_folder(folder: &Path, start: &str) -> std::io::Result<Vec<String>> {
        let start = start.to_lowercase();
        let mut names: Vec<String> = std::fs::read_dir(folder)?
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let hidden = name.starts_with('.') && !start.starts_with('.');
                let shown = !hidden && name.to_lowercase().starts_with(&start);
                // `is_dir` of the path follows a link.
                let end = if entry.path().is_dir() { "/" } else { "" };
                shown.then(|| format!("{name}{end}"))
            })
            .collect();
        names.sort_unstable_by_key(|name| name.to_lowercase());
        Ok(names)
    }

    /// The best files under `root` for `query`.
    pub fn search(root: &Path, query: &FileQuery<'_>) -> Vec<String> {
        Self::rank(&Self::list(root), query)
    }

    /// Every file git does not ignore (tracked and untracked), repo-relative with `/`,
    /// sorted. Outside a git repo the `ignore` walker reads `.gitignore` files instead.
    pub fn list(root: &Path) -> Vec<String> {
        let mut files = Self::git_files(root).unwrap_or_else(|| Self::walk(root));
        files.retain(|f| !STATE_DIRS.iter().any(|d| f.starts_with(d)));
        files.truncate(MAX_FILES);
        files.sort();
        files.dedup();
        files
    }

    /// `files` ordered for `query`: files in the scope first, then by score (higher
    /// first), then shorter paths, then by path. Files that do not match are dropped.
    pub fn rank(files: &[String], query: &FileQuery<'_>) -> Vec<String> {
        let FileQuery {
            query,
            scope,
            limit,
        } = query;
        let needle = query.trim().trim_start_matches("./").to_lowercase();
        let scope = scope.trim().trim_matches('/');
        let prefix = format!("{scope}/");
        let in_scope = |path: &str| scope.is_empty() || scope == "." || path.starts_with(&prefix);
        let mut scored: Vec<(bool, i64, &String)> = files
            .iter()
            .filter_map(|path| Self::score(path, &needle).map(|s| (in_scope(path), s, path)))
            .collect();
        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then(b.1.cmp(&a.1))
                .then(a.2.len().cmp(&b.2.len()))
                .then(a.2.cmp(b.2))
        });
        scored
            .into_iter()
            .take(*limit)
            .map(|(_, _, path)| path.clone())
            .collect()
    }

    /// A fuzzy score: every query char must appear in order. Matches at the start of a
    /// path segment or word, runs of matches, and matches in the file name score more;
    /// the query as one piece of the file name or path scores most. `None` = no match.
    pub fn score(path: &str, needle: &str) -> Option<i64> {
        if needle.is_empty() {
            return Some(0);
        }
        let hay: Vec<char> = path.to_lowercase().chars().collect();
        let name_start = hay.iter().rposition(|c| *c == '/').map_or(0, |i| i + 1);
        let mut score = 0_i64;
        let mut at = 0;
        let mut last: Option<usize> = None;
        for want in needle.chars() {
            let found = (at..hay.len()).find(|i| hay[*i] == want)?;
            score += 1;
            if last.is_some_and(|l| l + 1 == found) {
                score += 5;
            }
            if found == 0 || matches!(hay[found - 1], '/' | '_' | '-' | '.' | ' ') {
                score += 8;
            }
            if found >= name_start {
                score += 2;
            }
            last = Some(found);
            at = found + 1;
        }
        let name: String = hay[name_start..].iter().collect();
        if name.contains(needle) {
            score += 30;
        } else if path.to_lowercase().contains(needle) {
            score += 15;
        }
        Some(score)
    }

    fn git_files(root: &Path) -> Option<Vec<String>> {
        let output = crate::scope::GitHelpers::command(root)
            .args([
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
            ])
            .output()
            .ok()
            .filter(|o| o.status.success())?;
        let text = String::from_utf8_lossy(&output.stdout);
        Some(
            text.split('\0')
                .filter(|p| !p.is_empty())
                // Deleted files stay in the index until they are staged.
                .filter(|p| root.join(p).is_file())
                .map(str::to_string)
                .collect(),
        )
    }

    fn walk(root: &Path) -> Vec<String> {
        ignore::WalkBuilder::new(root)
            .hidden(false)
            .parents(false)
            .git_global(false)
            .require_git(false)
            .filter_entry(|entry| {
                let is_dir = entry.file_type().is_some_and(|t| t.is_dir());
                !(is_dir
                    && entry.depth() > 0
                    && SKIPPED_DIRS.iter().any(|d| entry.file_name() == *d))
            })
            .build()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_some_and(|t| t.is_file()))
            .filter_map(|entry| {
                let rel = entry.path().strip_prefix(root).ok()?;
                Some(rel.to_string_lossy().replace('\\', "/"))
            })
            .take(MAX_FILES)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    fn rank(list: &[String], query: &str, scope: &str) -> Vec<String> {
        FileSearch::rank(
            list,
            &FileQuery {
                query,
                scope,
                limit: FILE_SEARCH_LIMIT,
            },
        )
    }

    #[test]
    fn ranks_name_matches_over_scattered_ones() {
        let list = files(&[
            "apps/backend/src/agent/mod.rs",
            "apps/cli/src/main.rs",
            "docs/mainframe-notes.md",
            "src/m_a_i_n.txt",
        ]);
        let got = rank(&list, "main", ".");
        assert_eq!(got[0], "apps/cli/src/main.rs");
        assert!(got.contains(&"src/m_a_i_n.txt".to_string()));
        assert!(!got.contains(&"apps/backend/src/agent/mod.rs".to_string()));
        assert!(rank(&list, "zzz", ".").is_empty());
    }

    #[test]
    fn scope_files_come_first_and_the_limit_holds() {
        let list = files(&["a/readme.md", "b/x/readme.md", "readme.md"]);
        assert_eq!(
            rank(&list, "readme", "b/x"),
            ["b/x/readme.md", "readme.md", "a/readme.md"]
        );
        let many: Vec<String> = (0..80).map(|i| format!("f{i:02}.rs")).collect();
        let got = rank(&many, "", ".");
        assert_eq!(got.len(), FILE_SEARCH_LIMIT);
        assert_eq!(got[0], "f00.rs");
    }

    #[test]
    fn lists_files_git_does_not_ignore() {
        let dir = crate::scope::TestRepo::new("files");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("build")).unwrap();
        std::fs::write(dir.join(".gitignore"), "build/\n*.log\n").unwrap();
        std::fs::write(dir.join("src/lib.rs"), "x").unwrap();
        std::fs::write(dir.join("src/new.rs"), "x").unwrap();
        std::fs::write(dir.join("build/out.txt"), "x").unwrap();
        std::fs::write(dir.join("debug.log"), "x").unwrap();
        std::fs::create_dir_all(dir.join(".connor-state/threads")).unwrap();
        std::fs::write(dir.join(".connor-state/threads/t.jsonl"), "x").unwrap();
        // Without git: the walker reads `.gitignore`.
        assert_eq!(
            FileSearch::list(&dir),
            [".gitignore", "src/lib.rs", "src/new.rs"]
        );
        // With git: tracked files and untracked files that are not ignored.
        let git = |args: &[&str]| {
            Command::new("git")
                .args(args)
                .current_dir(&dir)
                .output()
                .unwrap()
        };
        git(&["init", "-q"]);
        git(&["add", "src/lib.rs"]);
        assert_eq!(
            FileSearch::list(&dir),
            [".gitignore", "src/lib.rs", "src/new.rs"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
