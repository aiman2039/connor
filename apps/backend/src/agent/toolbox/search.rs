//! The `glob` and `grep` tools: find files by name and lines by regex, in-process, with
//! no subprocess.
//!
//! Both only read, so plan mode runs them. They search one folder or file inside the
//! repo (default: the active scope) and:
//! - respect `.gitignore` (and `.ignore`, `.git/info/exclude`), also outside a git repo;
//! - skip hidden entries and build folders ([`SKIPPED_DIRS`]) below the searched folder;
//! - never return or read secret files ([`ScopeHelpers::secret_name`], `.env*`) and
//!   refuse a path that names one;
//! - never follow symlinks, and refuse a path that leaves the repo;
//! - cap their output ([`MAX_LIMIT`] results, [`MAX_FILES`] files walked).

use std::fmt::Write as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use ignore::overrides::{Override, OverrideBuilder};
use regex::{Regex, RegexBuilder};
use serde_json::{Value, json};

use crate::llm::ToolSpec;
use crate::scope::{ScopeHelpers, UserState};

pub(in crate::agent) const GLOB_TOOL: &str = "glob";
pub(in crate::agent) const GREP_TOOL: &str = "grep";
/// Results returned when the call gives no `limit`.
const DEFAULT_LIMIT: usize = 100;
/// Results returned at most.
const MAX_LIMIT: usize = 500;
/// Files walked at most (a guard for very large trees).
const MAX_FILES: usize = 50_000;
/// Bytes of one file that `grep` reads.
const MAX_GREP_BYTES: u64 = 2 * 1024 * 1024;
/// Bytes checked for a NUL byte: a file with one is binary and skipped.
const BINARY_PROBE: usize = 8 * 1024;
/// Characters of one matching line in the result.
const MAX_LINE_CHARS: usize = 240;
/// Build and dependency folders never entered below the searched folder.
const SKIPPED_DIRS: &[&str] = &["target", "node_modules", "dist", "__pycache__"];
/// Folders never searched, also when named directly.
const DENIED_DIRS: &[&str] = &[".git", ".connor-state", ".connor-cache"];

/// The folder or file one call searches.
struct Target {
    /// Absolute, canonical.
    path: PathBuf,
    /// Repo-relative with `/`; empty for the repo root.
    rel: String,
}

pub(in crate::agent) struct SearchToolHelpers;

impl SearchToolHelpers {
    pub(in crate::agent) fn specs() -> [ToolSpec; 2] {
        [
            ToolSpec {
                name: GLOB_TOOL.to_string(),
                description: "Find files by name with a glob (`*.rs`, `src/**/*.ts`, `Cargo.toml`). A pattern without `/` matches the file name at any depth; one with `/` is relative to `path`. Respects .gitignore, skips hidden and build folders and secret files. Returns repo-relative paths, sorted. Use it instead of `run_command` with `ls` or `rg --files`.".to_string(),
                input_schema: json!({ "type": "object", "properties": {
                    "pattern": { "type": "string", "description": "Glob, gitignore syntax" },
                    "path": { "type": "string", "description": "Repo-relative folder to search, default the active scope (`.` = whole repo)" },
                    "limit": { "type": "integer", "description": "Paths returned, default 100, at most 500" } },
                    "required": ["pattern"], "additionalProperties": false }),
            },
            ToolSpec {
                name: GREP_TOOL.to_string(),
                description: "Search file contents with a regex (Rust `regex` syntax). Returns `path:line: text` for each matching line. Respects .gitignore, skips hidden and build folders, binary and secret files. Use it instead of `run_command` with `rg`.".to_string(),
                input_schema: json!({ "type": "object", "properties": {
                    "pattern": { "type": "string", "description": "Regex" },
                    "path": { "type": "string", "description": "Repo-relative folder or file, default the active scope (`.` = whole repo)" },
                    "glob": { "type": "string", "description": "Only files that match this glob, as in the `glob` tool" },
                    "case_insensitive": { "type": "boolean" },
                    "limit": { "type": "integer", "description": "Matching lines returned, default 100, at most 500" } },
                    "required": ["pattern"], "additionalProperties": false }),
            },
        ]
    }

    /// Repo files under `path` whose path matches `pattern`.
    pub(in crate::agent) fn glob(
        root: &Path,
        scope: &str,
        input: &Value,
    ) -> Result<String, String> {
        let pattern = Self::pattern(input)?;
        let target = Self::target(root, scope, input)?;
        let matcher = Self::matcher(&target, &pattern)?;
        let limit = Self::limit(input);
        let mut found = Vec::new();
        let mut more = 0_usize;
        // Sorted before the cut: the walk's order differs between file systems.
        let mut files = Self::files(root, &target);
        files.sort();
        for file in files {
            if !Self::matches(&matcher, &target, &file) {
                continue;
            }
            if found.len() < limit {
                found.push(file);
            } else {
                more += 1;
            }
        }
        if found.is_empty() {
            return Ok(format!(
                "no files match `{pattern}` in `{}`",
                Self::shown(&target)
            ));
        }
        let mut out = found.join("\n");
        if more > 0 {
            let _ = write!(
                out,
                "\n[{more} more files not shown; narrow `path` or `pattern`]"
            );
        }
        Ok(out)
    }

    /// Lines that match the regex `pattern` in the repo files under `path`.
    pub(in crate::agent) fn grep(
        root: &Path,
        scope: &str,
        input: &Value,
    ) -> Result<String, String> {
        let pattern = Self::pattern(input)?;
        let regex = RegexBuilder::new(&pattern)
            .case_insensitive(input.get("case_insensitive").and_then(Value::as_bool) == Some(true))
            .size_limit(1 << 20)
            .build()
            .map_err(|err| format!("invalid regex `{pattern}`: {err}"))?;
        let target = Self::target(root, scope, input)?;
        let filter = match input.get("glob").and_then(Value::as_str) {
            Some(glob) if !glob.trim().is_empty() => Some(Self::matcher(&target, glob)?),
            _ => None,
        };
        let limit = Self::limit(input);
        let mut out = String::new();
        let mut shown = 0_usize;
        let mut more = 0_usize;
        let mut files = Self::files(root, &target);
        files.sort();
        for file in files {
            if filter
                .as_ref()
                .is_some_and(|f| !Self::matches(f, &target, &file))
            {
                continue;
            }
            let Some(text) = Self::text(&root.join(&file)) else {
                continue;
            };
            for (number, line) in Self::matching(&regex, &text) {
                if shown < limit {
                    let _ = writeln!(out, "{file}:{number}: {}", Self::clip(line));
                    shown += 1;
                } else {
                    more += 1;
                }
            }
        }
        if shown == 0 {
            return Ok(format!(
                "no lines match `{pattern}` in `{}`",
                Self::shown(&target)
            ));
        }
        if more > 0 {
            let _ = write!(
                out,
                "[{more} more matching lines not shown; narrow `path`, `glob` or `pattern`]"
            );
        }
        Ok(out.trim_end().to_string())
    }

    fn pattern(input: &Value) -> Result<String, String> {
        input
            .get("pattern")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .ok_or_else(|| "missing string argument `pattern`".to_string())
    }

    fn limit(input: &Value) -> usize {
        input
            .get("limit")
            .and_then(Value::as_u64)
            .map_or(DEFAULT_LIMIT, |n| n as usize)
            .clamp(1, MAX_LIMIT)
    }

    /// The searched folder or file: `path`, else the scope. Refused when it leaves the
    /// repo (also through a symlink), is in a denied folder, or names a secret file.
    fn target(root: &Path, scope: &str, input: &Value) -> Result<Target, String> {
        let raw = input
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map_or_else(|| ScopeHelpers::normalize_rel_folder(scope), str::to_string);
        if Path::new(&raw).is_absolute() {
            return Err(format!("`{raw}` is absolute; give a repo-relative path"));
        }
        let path = root
            .join(&raw)
            .canonicalize()
            .map_err(|err| format!("cannot search `{raw}`: {err}"))?;
        let rel = path
            .strip_prefix(root)
            .map_err(|_| format!("`{raw}` is outside the repo"))?
            .to_string_lossy()
            .replace('\\', "/");
        let parts: Vec<&str> = rel.split('/').filter(|p| !p.is_empty()).collect();
        if parts.iter().any(|p| DENIED_DIRS.contains(p)) || UserState::holds(root, &path) {
            return Err(format!(
                "`{rel}` is Connor or git state and is not searched"
            ));
        }
        if parts.iter().any(|p| ScopeHelpers::secret_name(p)) {
            return Err(format!(
                "`{rel}` may hold secrets, so it is not searched. Ask the user for the values you need."
            ));
        }
        Ok(Target { path, rel })
    }

    fn shown(target: &Target) -> &str {
        if target.rel.is_empty() {
            "."
        } else {
            &target.rel
        }
    }

    /// A glob matcher relative to the searched folder (gitignore syntax).
    fn matcher(target: &Target, glob: &str) -> Result<Override, String> {
        let base = if target.path.is_dir() {
            target.path.as_path()
        } else {
            target.path.parent().unwrap_or(&target.path)
        };
        let mut builder = OverrideBuilder::new(base);
        builder
            .add(glob.trim())
            .map_err(|err| format!("invalid glob `{glob}`: {err}"))?;
        builder
            .build()
            .map_err(|err| format!("invalid glob `{glob}`: {err}"))
    }

    /// True when the repo-relative `file` matches the glob (paths relative to the
    /// searched folder).
    fn matches(matcher: &Override, target: &Target, file: &str) -> bool {
        let base = if target.path.is_dir() {
            target.rel.as_str()
        } else {
            target.rel.rsplit_once('/').map_or("", |(dir, _)| dir)
        };
        let rel = if base.is_empty() {
            file
        } else {
            file.strip_prefix(base)
                .map_or(file, |rest| rest.trim_start_matches('/'))
        };
        matcher.matched(rel, false).is_whitelist()
    }

    /// Repo-relative regular files under the target (or the target file itself), as
    /// git would see them, without hidden, build, denied or secret entries below it.
    fn files(root: &Path, target: &Target) -> Vec<String> {
        let want = target.rel.clone();
        let base = root.to_path_buf();
        ignore::WalkBuilder::new(root)
            .hidden(false)
            .parents(false)
            .git_global(false)
            .require_git(false)
            .follow_links(false)
            .filter_entry(move |entry| {
                if entry.depth() == 0 {
                    return true;
                }
                let Ok(rel) = entry.path().strip_prefix(&base) else {
                    return false;
                };
                let rel = rel.to_string_lossy().replace('\\', "/");
                // On the way down to the target, and the target itself.
                if rel == want || want.starts_with(&format!("{rel}/")) {
                    return true;
                }
                let below = want.is_empty() || rel.starts_with(&format!("{want}/"));
                let name = entry.file_name().to_string_lossy();
                let is_dir = entry.file_type().is_some_and(|t| t.is_dir());
                let skipped = is_dir && SKIPPED_DIRS.contains(&name.as_ref());
                below && !skipped && !name.starts_with('.') && !ScopeHelpers::secret_name(&name)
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

    /// The start of a text file ([`MAX_GREP_BYTES`]); `None` for a binary or unreadable
    /// file.
    fn text(path: &Path) -> Option<String> {
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .ok()?
            .take(MAX_GREP_BYTES)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes[..bytes.len().min(BINARY_PROBE)].contains(&0) {
            return None;
        }
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// 1-based numbers and text of the lines that match.
    fn matching<'t>(regex: &Regex, text: &'t str) -> impl Iterator<Item = (usize, &'t str)> {
        text.lines()
            .enumerate()
            .filter(|(_, line)| regex.is_match(line))
            .map(|(i, line)| (i + 1, line.trim_end()))
    }

    fn clip(line: &str) -> String {
        match line.char_indices().nth(MAX_LINE_CHARS) {
            Some((cut, _)) => format!("{}…", &line[..cut]),
            None => line.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> crate::scope::TestRepo {
        let dir = crate::scope::TestRepo::new("search-tool").canonical();
        for folder in [
            "a/src",
            "a/target",
            "a/node_modules/x",
            "a/.hidden",
            "b",
            "logs",
        ] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        let files = [
            (".gitignore", "logs/\n*.tmp\n"),
            ("a/src/lib.rs", "fn needle() {}\nfn other() {}\n"),
            ("a/src/main.rs", "fn main() { needle(); }\n"),
            ("a/src/skip.tmp", "needle\n"),
            ("a/target/out.rs", "needle\n"),
            ("a/node_modules/x/i.rs", "needle\n"),
            ("a/.hidden/h.rs", "needle\n"),
            ("a/.env", "needle=secret\n"),
            ("a/.env.local", "needle=secret\n"),
            ("b/x.ts", "const NEEDLE = 1;\n"),
            ("logs/a.rs", "needle\n"),
        ];
        for (path, text) in files {
            std::fs::write(dir.join(path), text).unwrap();
        }
        dir
    }

    fn glob(root: &Path, scope: &str, input: Value) -> Result<String, String> {
        SearchToolHelpers::glob(root, scope, &input)
    }

    fn grep(root: &Path, scope: &str, input: Value) -> Result<String, String> {
        SearchToolHelpers::grep(root, scope, &input)
    }

    #[test]
    fn glob_respects_gitignore_and_skips_hidden_build_and_secret_files() {
        let root = repo();
        let out = glob(&root, ".", json!({ "pattern": "*" })).unwrap();
        assert_eq!(
            out.lines().collect::<Vec<_>>(),
            ["a/src/lib.rs", "a/src/main.rs", "b/x.ts"],
            "{out}"
        );
    }

    #[test]
    fn glob_defaults_to_the_scope_and_matches_relative_to_path() {
        let root = repo();
        assert_eq!(
            glob(&root, "a", json!({ "pattern": "*.rs" })).unwrap(),
            "a/src/lib.rs\na/src/main.rs"
        );
        assert_eq!(
            glob(&root, ".", json!({ "pattern": "src/lib.rs", "path": "a" })).unwrap(),
            "a/src/lib.rs"
        );
        assert_eq!(
            glob(&root, ".", json!({ "pattern": "*.rs", "path": "b" })).unwrap(),
            "no files match `*.rs` in `b`"
        );
    }

    #[test]
    fn glob_caps_its_output() {
        let root = repo();
        let out = glob(&root, ".", json!({ "pattern": "*", "limit": 1 })).unwrap();
        assert_eq!(
            out,
            "a/src/lib.rs\n[2 more files not shown; narrow `path` or `pattern`]"
        );
    }

    #[test]
    fn grep_finds_lines_and_never_reads_ignored_hidden_build_or_secret_files() {
        let root = repo();
        let out = grep(&root, ".", json!({ "pattern": "needle" })).unwrap();
        assert_eq!(
            out,
            "a/src/lib.rs:1: fn needle() {}\na/src/main.rs:1: fn main() { needle(); }"
        );
        let out = grep(
            &root,
            ".",
            json!({ "pattern": "needle", "case_insensitive": true, "glob": "*.ts" }),
        )
        .unwrap();
        assert_eq!(out, "b/x.ts:1: const NEEDLE = 1;");
        let out = grep(
            &root,
            ".",
            json!({ "pattern": "needle", "path": "a/src/main.rs" }),
        )
        .unwrap();
        assert_eq!(out, "a/src/main.rs:1: fn main() { needle(); }");
    }

    #[test]
    fn grep_caps_matches_and_long_lines() {
        let root = repo();
        let long = format!("needle {}\n", "x".repeat(400));
        std::fs::write(root.join("b/long.txt"), long.repeat(3)).unwrap();
        let out = grep(&root, "b", json!({ "pattern": "needle", "limit": 2 })).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 3, "{out}");
        assert!(lines[0].starts_with("b/long.txt:1: needle ") && lines[0].ends_with('…'));
        assert_eq!(
            lines[2],
            "[1 more matching lines not shown; narrow `path`, `glob` or `pattern`]"
        );
    }

    #[test]
    fn secret_and_outside_paths_and_state_folders_are_refused() {
        let root = repo();
        for path in ["a/.env", "a/.env.local", "../", "/etc", ".git"] {
            std::fs::create_dir_all(root.join(".git")).unwrap();
            assert!(
                grep(&root, ".", json!({ "pattern": "x", "path": path })).is_err(),
                "{path}"
            );
            assert!(
                glob(&root, ".", json!({ "pattern": "*", "path": path })).is_err(),
                "{path}"
            );
        }
        #[cfg(unix)]
        {
            let outside = crate::scope::TestRepo::new("search-tool-outside").canonical();
            std::fs::write(outside.join("o.rs"), "needle\n").unwrap();
            std::os::unix::fs::symlink(outside.to_path_buf(), root.join("link")).unwrap();
            assert!(grep(&root, ".", json!({ "pattern": "x", "path": "link" })).is_err());
            // A walk never follows the link either.
            let out = grep(&root, ".", json!({ "pattern": "needle" })).unwrap();
            assert!(!out.contains("o.rs"), "{out}");
        }
    }

    #[test]
    fn a_bad_regex_or_missing_pattern_is_an_error() {
        let root = repo();
        assert!(
            grep(&root, ".", json!({ "pattern": "(" }))
                .unwrap_err()
                .contains("invalid regex")
        );
        assert!(glob(&root, ".", json!({})).unwrap_err().contains("pattern"));
    }
}
