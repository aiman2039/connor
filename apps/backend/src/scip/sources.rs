//! Indexer inputs and their content ids, and the per-indexer cache keys built from them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use sha2::{Digest, Sha256};

use super::cache::IndexerKind;
use crate::process::{ProcessHelpers, ProcessRequest};
use crate::scope::{GitHelpers, ScopeHelpers};

/// These calls run under the build lock, so a hung git must not stop the watcher.
const GIT_TIMEOUT: Duration = Duration::from_mins(2);
/// Output kept per git call. A cut list would be wrong, so a longer one counts as a failure.
const GIT_OUTPUT_LIMIT: usize = 256 * 1024 * 1024;

/// Git pathspecs that cover every indexer input. [`SourceHelpers::is_input`] filters exactly.
const INPUT_PATHSPECS: &[&str] = &[
    "*.rs",
    "*.ts",
    "*.tsx",
    "*.mts",
    "*.cts",
    "*.js",
    "*.jsx",
    "*.mjs",
    "*.cjs",
    "*Cargo.toml",
    "*Cargo.lock",
    "*rust-toolchain",
    "*rust-toolchain.toml",
    "*.json",
    "*.lock",
    "*.lockb",
    "*pnpm-lock.yaml",
    "*.py",
    "*.pyi",
    "*pyproject.toml",
    "*setup.cfg",
    "*requirements*.txt",
    "*.go",
    "*go.mod",
    "*go.sum",
    "*go.work",
    "*go.work.sum",
    ".cargo/config",
    ".cargo/config.toml",
];

/// File names (any folder) that change what rust-analyzer produces, besides `*.rs`.
const RUST_FILES: &[&str] = &[
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain",
    "rust-toolchain.toml",
];

/// Cargo configuration at the repo root (in a hidden folder, so listed explicitly).
const CARGO_CONFIG: &[&str] = &[".cargo/config", ".cargo/config.toml"];

const TS_EXTENSIONS: &[&str] = &[".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs"];

/// Package manifests and lockfiles. They count for a TS project in its own folder tree and
/// in its parent folders (hoisted workspaces).
const TS_PACKAGE_FILES: &[&str] = &[
    "package.json",
    "package-lock.json",
    "npm-shrinkwrap.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "bun.lock",
    "bun.lockb",
];

const PY_EXTENSIONS: &[&str] = &[".py", ".pyi"];

/// Python project files besides code: manifests and pyright's config.
const PY_FILES: &[&str] = &["pyproject.toml", "setup.cfg", "pyrightconfig.json"];

/// Go module files. `go.work` counts from the module's parent folders too.
const GO_FILES: &[&str] = &["go.mod", "go.sum", "go.work", "go.work.sum"];

/// Folders the walks skip, as in [`ScopeHelpers::walk_folders`].
const SKIPPED_DIRS: &[&str] = &["target", "node_modules"];

/// Indexer inputs: repo-relative path to a content id. In a git repo the id is the git blob
/// id (worktree content), so the same content gives the same key on any branch.
pub type SourceMap = BTreeMap<String, String>;

pub struct SourceHelpers;

impl SourceHelpers {
    /// Every indexer input under `workspace_root`. Respects `.gitignore`; skips hidden
    /// folders, `node_modules` and `target`.
    pub fn list(workspace_root: &Path) -> SourceMap {
        Self::git_sources(workspace_root).unwrap_or_else(|| Self::walked_sources(workspace_root))
    }

    /// Key of the Rust index: rust-analyzer's version and every Rust input.
    pub fn rust_key(sources: &SourceMap, rust_analyzer_version: &str) -> String {
        let header = format!("rust\n{rust_analyzer_version}\n");
        Self::key(&header, sources, Self::is_rust_input)
    }

    /// Key of one TypeScript project's index: the indexer version, the project's sources
    /// and configs, and package files and `tsconfig*.json` in its parent folders.
    pub fn ts_key(sources: &SourceMap, project: &str, indexer_version: &str) -> String {
        let header = format!("ts {project}\n{indexer_version}\n");
        Self::key(&header, sources, |path| Self::is_ts_input(path, project))
    }

    /// Key of one Python project's or Go module's index: `tag`, its code and its
    /// project files (a Go module also its parents' `go.work`).
    pub fn lang_key(sources: &SourceMap, kind: &IndexerKind, tag: &str) -> String {
        match kind {
            IndexerKind::Python { project } => {
                let header = format!("python {project}\n{tag}\n");
                Self::key(&header, sources, |path| {
                    Self::is_python_input(path, project)
                })
            }
            IndexerKind::Go { module } => {
                let header = format!("go {module}\n{tag}\n");
                Self::key(&header, sources, |path| Self::is_go_input(path, module))
            }
            IndexerKind::Rust | IndexerKind::Ts { .. } => Self::key(tag, sources, |_| false),
        }
    }

    /// The folders that hold code files one index covers (`.rs` for Rust; the project's
    /// TypeScript and JavaScript files; its `.py` files; the module's `.go` files outside
    /// nested modules), sorted. `.` for the root.
    pub(super) fn code_folders(sources: &SourceMap, kind: &IndexerKind) -> Vec<String> {
        let folders: BTreeSet<String> = sources
            .keys()
            .filter(|path| match kind {
                IndexerKind::Rust => path.ends_with(".rs"),
                IndexerKind::Ts { project } => {
                    (project == "." || path.starts_with(&format!("{project}/")))
                        && TS_EXTENSIONS.iter().any(|ext| path.ends_with(ext))
                }
                IndexerKind::Python { project } => {
                    Self::inside(path, project)
                        && PY_EXTENSIONS.iter().any(|ext| path.ends_with(ext))
                }
                IndexerKind::Go { module } => {
                    path.ends_with(".go") && Self::go_module_of(sources, path) == Some(module)
                }
            })
            .map(|path| Self::parent_folder(path).to_string())
            .collect();
        folders.into_iter().collect()
    }

    fn key(header: &str, sources: &SourceMap, include: impl Fn(&str) -> bool) -> String {
        let mut material = header.to_string();
        for (path, id) in sources.iter().filter(|(path, _)| include(path)) {
            material.push_str(&format!("{path} {id}\n"));
        }
        ScopeHelpers::sha256_hex(&material)[..16].to_string()
    }

    /// True when `path` is in `folder` (`.` holds everything).
    fn inside(path: &str, folder: &str) -> bool {
        folder == "." || path.starts_with(&format!("{folder}/"))
    }

    /// The innermost module folder (with a `go.mod` in `sources`) that holds `path`.
    fn go_module_of<'a>(sources: &'a SourceMap, path: &str) -> Option<&'a str> {
        sources
            .keys()
            .filter(|p| Self::file_name(p) == "go.mod")
            .map(|p| Self::parent_folder(p))
            .filter(|module| Self::inside(path, module))
            .max_by_key(|module| if *module == "." { 0 } else { module.len() + 1 })
    }

    fn is_python_input(path: &str, project: &str) -> bool {
        let name = Self::file_name(path);
        let file = PY_EXTENSIONS.iter().any(|ext| path.ends_with(ext))
            || PY_FILES.contains(&name)
            || (name.starts_with("requirements") && name.ends_with(".txt"));
        Self::inside(path, project) && file
    }

    fn is_go_input(path: &str, module: &str) -> bool {
        let name = Self::file_name(path);
        let dir = Self::parent_folder(path);
        let in_parent = dir == "." || module == dir || module.starts_with(&format!("{dir}/"));
        (Self::inside(path, module) && (path.ends_with(".go") || GO_FILES.contains(&name)))
            || (in_parent && name.starts_with("go.work"))
    }

    pub(super) fn is_rust_input(path: &str) -> bool {
        let name = Self::file_name(path);
        path.ends_with(".rs") || RUST_FILES.contains(&name) || CARGO_CONFIG.contains(&path)
    }

    fn is_ts_input(path: &str, project: &str) -> bool {
        let name = Self::file_name(path);
        let config = TS_PACKAGE_FILES.contains(&name)
            || (name.starts_with("tsconfig") && name.ends_with(".json"));
        let inside = project == "." || path.starts_with(&format!("{project}/"));
        let dir = Self::parent_folder(path);
        let in_parent = dir == "." || project == dir || project.starts_with(&format!("{dir}/"));
        (inside && (config || TS_EXTENSIONS.iter().any(|ext| path.ends_with(ext))))
            || (in_parent && config)
    }

    /// True for a path some indexer reads, outside skipped and hidden folders.
    pub(super) fn is_input(path: &str) -> bool {
        if CARGO_CONFIG.contains(&path) {
            return true;
        }
        let mut parts: Vec<&str> = path.split('/').collect();
        parts.pop();
        let skipped = parts
            .iter()
            .any(|part| part.starts_with('.') || SKIPPED_DIRS.contains(part));
        !skipped
            && (Self::is_rust_input(path)
                || Self::is_ts_input(path, ".")
                || Self::is_python_input(path, ".")
                || Self::is_go_input(path, "."))
    }

    fn file_name(path: &str) -> &str {
        path.rsplit('/').next().unwrap_or(path)
    }

    /// Folder of `path`, `.` for a root file.
    fn parent_folder(path: &str) -> &str {
        path.rsplit_once('/').map_or(".", |(dir, _)| dir)
    }

    /// `None` when `workspace_root` is not in a git work tree or a git command fails.
    /// Tracked files use their index blob id; changed and untracked files are hashed
    /// with `git hash-object`; deleted files drop out.
    fn git_sources(workspace_root: &Path) -> Option<SourceMap> {
        let staged = Self::git(workspace_root, &["ls-files", "-s", "-z", "--"])?;
        let changed = Self::git(
            workspace_root,
            &[
                "diff",
                "--name-only",
                "--relative",
                "--no-ext-diff",
                "-z",
                "--",
            ],
        )?;
        let untracked = Self::git(
            workspace_root,
            &["ls-files", "--others", "--exclude-standard", "-z", "--"],
        )?;
        let mut sources = SourceMap::new();
        for entry in staged.split('\0') {
            // `<mode> <blob> <stage>\t<path>`
            let Some((meta, path)) = entry.split_once('\t') else {
                continue;
            };
            if let Some(blob) = meta.split(' ').nth(1) {
                sources.insert(path.to_string(), blob.to_string());
            }
        }
        let rehash: BTreeSet<&str> = changed
            .split('\0')
            .chain(untracked.split('\0'))
            .filter(|path| !path.is_empty())
            .collect();
        let (present, deleted): (Vec<&str>, Vec<&str>) = rehash
            .into_iter()
            .partition(|path| workspace_root.join(path).is_file() && !path.contains('\n'));
        for path in deleted {
            sources.remove(path);
        }
        let blobs = Self::hash_objects(workspace_root, &present)?;
        for (path, blob) in present.into_iter().zip(blobs) {
            sources.insert(path.to_string(), blob);
        }
        sources.retain(|path, _| Self::is_input(path));
        Some(sources)
    }

    fn git(workspace_root: &Path, args: &[&str]) -> Option<String> {
        Self::run_git(GitRun {
            root: workspace_root,
            args: args.iter().chain(INPUT_PATHSPECS).copied().collect(),
            stdin: None,
            timeout: GIT_TIMEOUT,
        })
    }

    /// The stdout of one git call. `None` on a failure or timeout: the caller then hashes
    /// the files without git.
    fn run_git(run: GitRun<'_>) -> Option<String> {
        let GitRun {
            root,
            args,
            stdin,
            timeout,
        } = run;
        let mut argv = vec!["git".to_string()];
        argv.extend(GitHelpers::args(root));
        argv.extend(args.iter().map(ToString::to_string));
        let output = ProcessHelpers::run_blocking(ProcessRequest {
            argv: &argv,
            cwd: root,
            stdin,
            env: &[],
            timeout,
            max_stream_bytes: GIT_OUTPUT_LIMIT,
        })
        .inspect_err(|err| tracing::warn!("git {args:?} failed: {err}"))
        .ok()?;
        (output.status.success() && output.dropped == 0)
            .then(|| String::from_utf8_lossy(&output.stdout).to_string())
    }

    /// Git blob ids of worktree files, in input order.
    fn hash_objects(workspace_root: &Path, paths: &[&str]) -> Option<Vec<String>> {
        if paths.is_empty() {
            return Some(Vec::new());
        }
        let output = Self::run_git(GitRun {
            root: workspace_root,
            args: vec!["hash-object", "--stdin-paths"],
            stdin: Some((paths.join("\n") + "\n").into_bytes()),
            timeout: GIT_TIMEOUT,
        })?;
        let blobs: Vec<String> = output.lines().map(str::to_string).collect();
        (blobs.len() == paths.len()).then_some(blobs)
    }

    /// Outside git: every input file with the SHA-256 of its content.
    fn walked_sources(workspace_root: &Path) -> SourceMap {
        let mut sources = SourceMap::new();
        let mut candidates: Vec<String> = CARGO_CONFIG.iter().map(|p| (*p).to_string()).collect();
        for folder in ScopeHelpers::walk_folders(workspace_root).unwrap_or_default() {
            let Ok(entries) = std::fs::read_dir(workspace_root.join(&folder)) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                candidates.push(if folder == "." {
                    name
                } else {
                    format!("{folder}/{name}")
                });
            }
        }
        for path in candidates {
            let full = workspace_root.join(&path);
            if Self::is_input(&path)
                && full.is_file()
                && let Ok(content) = std::fs::read(&full)
            {
                sources.insert(path, Self::sha256_bytes(&content));
            }
        }
        sources
    }

    fn sha256_bytes(content: &[u8]) -> String {
        let mut out = String::with_capacity(64);
        for byte in Sha256::digest(content) {
            out.push_str(&format!("{byte:02x}"));
        }
        out
    }
}

/// The parts of [`SourceHelpers::run_git`].
struct GitRun<'a> {
    root: &'a Path,
    args: Vec<&'a str>,
    stdin: Option<Vec<u8>>,
    timeout: Duration,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A repo where `git status` starts a program that sleeps.
    #[cfg(unix)]
    #[test]
    fn a_hung_git_call_ends_at_the_time_limit() {
        use std::os::unix::fs::PermissionsExt;

        let root = crate::scope::TestRepo::new("sources-hang");
        let script = root.join("hang.sh");
        std::fs::write(&script, "#!/bin/sh\nsleep 60\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let init = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .unwrap();
        assert!(init.success());
        let setting = format!("core.fsmonitor={}", script.display());
        let started = std::time::Instant::now();
        let output = SourceHelpers::run_git(GitRun {
            root: &root,
            args: vec!["-c", &setting, "status"],
            stdin: None,
            timeout: Duration::from_secs(1),
        });
        assert_eq!(output, None);
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn rust_and_ts_inputs_are_split() {
        assert!(SourceHelpers::is_input("crates/a/src/lib.rs"));
        assert!(SourceHelpers::is_input(".cargo/config.toml"));
        assert!(!SourceHelpers::is_input(".github/x.js"));
        assert!(!SourceHelpers::is_input("web/node_modules/x/index.js"));
        assert!(SourceHelpers::is_rust_input("Cargo.lock"));
        assert!(!SourceHelpers::is_rust_input("web/app.ts"));
        assert!(SourceHelpers::is_ts_input("web/src/app.tsx", "web"));
        assert!(SourceHelpers::is_ts_input("web/tsconfig.node.json", "web"));
        assert!(!SourceHelpers::is_ts_input("web/data.json", "web"));
        assert!(!SourceHelpers::is_ts_input("other/app.ts", "web"));
        assert!(
            SourceHelpers::is_ts_input("package-lock.json", "web"),
            "a hoisted lockfile counts"
        );
        assert!(SourceHelpers::is_ts_input("tools/app.ts", "."));
    }

    #[test]
    fn python_and_go_inputs_and_code_folders() {
        assert!(SourceHelpers::is_input("svc/app/views.py"));
        assert!(SourceHelpers::is_input("svc/requirements-dev.txt"));
        assert!(SourceHelpers::is_input("tools/go.sum"));
        assert!(!SourceHelpers::is_input("notes.txt"));
        assert!(SourceHelpers::is_python_input("svc/pyproject.toml", "svc"));
        assert!(!SourceHelpers::is_python_input("other/a.py", "svc"));
        assert!(
            SourceHelpers::is_go_input("go.work", "tools"),
            "a parent go.work counts"
        );
        assert!(!SourceHelpers::is_go_input("other/main.go", "tools"));

        let sources: SourceMap = [
            "go.mod",
            "main.go",
            "internal/x/x.go",
            "tools/go.mod",
            "tools/gen/gen.go",
            "svc/pyproject.toml",
            "svc/app/views.py",
            "svc/app/types.pyi",
            "scripts/board.py",
        ]
        .into_iter()
        .map(|p| (p.to_string(), "id".to_string()))
        .collect();
        let folders = |kind| SourceHelpers::code_folders(&sources, &kind);
        assert_eq!(
            folders(IndexerKind::Go {
                module: ".".to_string()
            }),
            [".", "internal/x"],
            "a nested module's code is its own"
        );
        assert_eq!(
            folders(IndexerKind::Go {
                module: "tools".to_string()
            }),
            ["tools/gen"]
        );
        assert_eq!(
            folders(IndexerKind::Python {
                project: "svc".to_string()
            }),
            ["svc/app"]
        );
        let key = |kind: &IndexerKind, s: &SourceMap| SourceHelpers::lang_key(s, kind, "t");
        let svc = IndexerKind::Python {
            project: "svc".to_string(),
        };
        let mut edited = sources.clone();
        edited.insert("scripts/board.py".to_string(), "new".to_string());
        assert_eq!(
            key(&svc, &sources),
            key(&svc, &edited),
            "outside the project"
        );
        edited.insert("svc/app/views.py".to_string(), "new".to_string());
        assert_ne!(key(&svc, &sources), key(&svc, &edited));
    }
}
