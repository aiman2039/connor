//! Per-indexer index cache: `.connor-cache/scip/<indexer>/<key>.scip`.
//!
//! Each index has its own key, built only from that indexer's inputs, so an edit to a
//! Markdown, spec or frontend file does not re-run rust-analyzer, and a Rust edit does not
//! re-run scip-typescript.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use protobuf::Message;
use serde::Serialize;

use super::langs::{self, LangIndexers};
use super::no_build::{ConfigFile, NoBuild};
use super::rust_crates::{CRATES_DIR, RustCrates};
use super::sources::{SourceHelpers, SourceMap};
use super::tools::{IndexLanguage, IndexSkip};
use super::worktree::WorktreeIndexHelpers;
use super::{MissingFix, SCIP_TYPESCRIPT_VERSION, ScipHelpers};
use crate::process::{MAX_STREAM_BYTES, ProcessError, ProcessHelpers, ProcessRequest};
use crate::scope::{AtomicFile, RepoTrust, ScopeHelpers};

/// A temp index older than this belongs to a crashed run and is removed.
const STALE_TMP: Duration = Duration::from_hours(1);
/// Longest indexer run. The build lock is held for the whole run, so a hung indexer must end.
const INDEXER_TIMEOUT: Duration = Duration::from_mins(30);
/// `rust-analyzer --version` can wait for rustup; the key falls back to `unknown`.
const VERSION_TIMEOUT: Duration = Duration::from_mins(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IndexerKind {
    Rust,
    /// Repo-relative project folder, `.` for the root.
    Ts {
        project: String,
    },
    /// Repo-relative Python project folder (`scip-python`, #651).
    Python {
        project: String,
    },
    /// Repo-relative Go module folder (`scip-go`, #651).
    Go {
        module: String,
    },
}

/// One index to load: which indexer, its key, and where its documents live.
#[derive(Clone, Debug)]
pub struct IndexPlan {
    pub kind: IndexerKind,
    /// `rust`, `ts <project>`, `python <project>` or `go <module>`.
    pub label: String,
    pub key: String,
    /// Cache folder name: `rust`, `ts-<project>`, `py-<project>` or `go-<module>`.
    pub dir_name: String,
    /// Workspace-relative prefix of the index's document paths.
    pub prefix: String,
}

/// How one index of a [`super::ScipGraph`] was obtained.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct IndexStatus {
    /// `rust` or `ts <project>`.
    pub indexer: String,
    /// Cache key: changes only when this indexer's inputs change.
    pub key: String,
    /// Wall time to get the index (run the indexer or read the cache, then decode).
    pub built_ms: u64,
    /// True when the index came from the cache without running the indexer.
    pub from_cache: bool,
}

/// Why an index could not be loaded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexError {
    pub reason: String,
    /// Set when the indexer is not installed or skipped: the run did not start, so the
    /// index is missing, not wrong. `connor check` reports the code it covers as not
    /// indexed (#633).
    pub missing: Option<MissingFix>,
}

impl IndexError {
    pub(super) fn failed(reason: String) -> Self {
        Self {
            reason,
            missing: None,
        }
    }

    pub(super) fn missing(reason: String, fix: MissingFix) -> Self {
        Self {
            reason,
            missing: Some(fix),
        }
    }

    /// `--skip-index`: the indexer of `kind` does not run.
    pub(super) fn skipped(kind: &IndexerKind) -> Self {
        let language = IndexLanguage::of(kind);
        Self::missing(
            format!(
                "{} indexing skipped (`--skip-index {}`)",
                language.title(),
                language.name()
            ),
            MissingFix {
                skipped: true,
                ..MissingFix::default()
            },
        )
    }

    /// `rust-analyzer` is not installed (`detail`: what rustup said, if anything).
    pub(super) fn no_rust_analyzer(detail: Option<&str>) -> Self {
        let reason = match detail {
            Some(detail) => {
                format!("rust-analyzer is not installed for the repo's toolchain ({detail})")
            }
            None => "rust-analyzer not found".to_string(),
        };
        Self::missing(
            reason,
            MissingFix {
                install: vec!["rustup component add rust-analyzer".to_string()],
                ..MissingFix::default()
            },
        )
    }
}

impl std::fmt::Display for IndexError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}

/// How rustup says that the active toolchain has no rust-analyzer component.
const RUSTUP_MISSING: &[&str] = &[
    "is not installed for the toolchain",
    "Unknown binary 'rust-analyzer'",
];

/// One indexer run into the cache file `target`.
struct IndexerRun<'a> {
    /// Program and arguments, without `--output`.
    argv: Vec<String>,
    env: Vec<(String, String)>,
    cwd: &'a Path,
    target: &'a Path,
    timeout: Duration,
}

pub struct IndexCacheHelpers;

impl IndexCacheHelpers {
    /// The indexes for the current sources: Rust when a root `Cargo.toml` exists, then one
    /// per TypeScript project, Python project and Go module.
    pub fn plan(workspace_root: &Path) -> Vec<IndexPlan> {
        let sources = SourceHelpers::list(workspace_root);
        let mut plans = Vec::new();
        if workspace_root.join("Cargo.toml").exists() {
            plans.push(Self::rust_plan(workspace_root, &sources));
        }
        for project in ScipHelpers::ts_projects(workspace_root) {
            plans.push(Self::ts_plan(&sources, project));
        }
        let (python, go) = LangIndexers::projects(workspace_root);
        let python = python
            .into_iter()
            .map(|project| IndexerKind::Python { project });
        let go = go.into_iter().map(|module| IndexerKind::Go { module });
        for kind in python.chain(go) {
            plans.push(Self::lang_plan(workspace_root, &sources, kind));
        }
        plans
    }

    /// A Python or Go index: label `python <project>` / `go <module>`.
    fn lang_plan(workspace_root: &Path, sources: &SourceMap, kind: IndexerKind) -> IndexPlan {
        let (lang, short, folder) = match &kind {
            IndexerKind::Go { module } => ("go", "go", module.clone()),
            IndexerKind::Python { project } => ("python", "py", project.clone()),
            IndexerKind::Rust | IndexerKind::Ts { .. } => unreachable!("not a Python or Go index"),
        };
        let name = if folder == "." {
            "root".to_string()
        } else {
            folder.replace('/', "__")
        };
        IndexPlan {
            label: format!("{lang} {folder}"),
            key: SourceHelpers::lang_key(
                sources,
                &kind,
                &LangIndexers::key_tag(workspace_root, &kind),
            ),
            dir_name: format!("{short}-{name}"),
            prefix: if folder == "." { String::new() } else { folder },
            kind,
        }
    }

    /// One Rust index, keyed per package when it can be built per package (#645).
    fn rust_plan(workspace_root: &Path, sources: &SourceMap) -> IndexPlan {
        let tag = format!(
            "{} {}",
            Self::rust_analyzer_version(workspace_root),
            NoBuild::KEY_TAG
        );
        let key = RustCrates::plan(workspace_root, sources, &tag)
            .map_or_else(|| SourceHelpers::rust_key(sources, &tag), |plan| plan.key);
        IndexPlan {
            kind: IndexerKind::Rust,
            label: "rust".to_string(),
            key,
            dir_name: "rust".to_string(),
            prefix: String::new(),
        }
    }

    fn ts_plan(sources: &SourceMap, project: String) -> IndexPlan {
        let name = if project == "." {
            "root".to_string()
        } else {
            project.replace('/', "__")
        };
        IndexPlan {
            label: format!("ts {project}"),
            key: SourceHelpers::ts_key(sources, &project, SCIP_TYPESCRIPT_VERSION),
            dir_name: format!("ts-{name}"),
            prefix: if project == "." {
                String::new()
            } else {
                project.clone()
            },
            kind: IndexerKind::Ts { project },
        }
    }

    /// `rust-analyzer --version` in the repo (its toolchain), `unknown` when it does not run.
    fn rust_analyzer_version(workspace_root: &Path) -> String {
        // Even `--version` runs a toolchain the repo can name in `rust-toolchain.toml`.
        if !RepoTrust::is_trusted(workspace_root) {
            return "unknown".to_string();
        }
        let argv = ["rust-analyzer".to_string(), "--version".to_string()];
        ProcessHelpers::run_blocking(ProcessRequest {
            argv: &argv,
            cwd: workspace_root,
            stdin: None,
            env: &[],
            timeout: VERSION_TIMEOUT,
            max_stream_bytes: MAX_STREAM_BYTES,
        })
        .ok()
        .filter(|o| o.status.success())
        .map_or_else(
            || "unknown".to_string(),
            |o| String::from_utf8_lossy(&o.stdout).trim().to_string(),
        )
    }

    /// One fingerprint for the whole set of indexes, for the in-memory cache.
    pub fn fingerprint(plans: &[IndexPlan]) -> String {
        let mut material = String::new();
        for plan in plans {
            material.push_str(&format!("{} {}\n", plan.label, plan.key));
        }
        ScopeHelpers::sha256_hex(&material)[..16].to_string()
    }

    pub fn cache_root(workspace_root: &Path) -> PathBuf {
        workspace_root.join(".connor-cache/scip")
    }

    pub fn file(workspace_root: &Path, plan: &IndexPlan) -> PathBuf {
        Self::cache_root(workspace_root)
            .join(&plan.dir_name)
            .join(format!("{}.scip", plan.key))
    }

    /// The decoded index for `plan`, from the cache or a fresh indexer run. A cached file
    /// that does not decode is removed and rebuilt once.
    pub fn load(
        workspace_root: &Path,
        plan: &IndexPlan,
    ) -> Result<(scip::types::Index, IndexStatus), IndexError> {
        if IndexSkip::skips(&plan.kind) {
            return Err(IndexError::skipped(&plan.kind));
        }
        let started = Instant::now();
        let target = Self::file(workspace_root, plan);
        let (index, from_cache) = if target.is_file() {
            match Self::read(&target) {
                Ok(index) => {
                    Self::touch(&target);
                    (index, true)
                }
                Err(reason) => {
                    tracing::warn!(
                        "{}: cached index is unreadable ({reason}); rebuilding",
                        plan.label
                    );
                    let _ = std::fs::remove_file(&target);
                    (Self::fresh(workspace_root, plan, &target)?, false)
                }
            }
        } else if let Some(index) = Self::from_main(workspace_root, plan) {
            (index, true)
        } else {
            (Self::fresh(workspace_root, plan, &target)?, false)
        };
        let status = IndexStatus {
            indexer: plan.label.clone(),
            key: plan.key.clone(),
            built_ms: started.elapsed().as_millis() as u64,
            from_cache,
        };
        Ok((index, status))
    }

    /// The file of the index for `plan` that is already on disk, and whether it is the one
    /// for the current sources. Never runs an indexer and changes no file: the cache file
    /// for the plan's key, else the main checkout's for the same key (a linked worktree),
    /// else the newest index of older sources in this checkout's cache (not current).
    pub(super) fn cached(workspace_root: &Path, plan: &IndexPlan) -> Option<(PathBuf, bool)> {
        let target = Self::file(workspace_root, plan);
        if target.is_file() {
            return Some((target, true));
        }
        if let Some(file) = WorktreeIndexHelpers::main_file(workspace_root, plan) {
            return Some((file, true));
        }
        let mut older: Vec<(SystemTime, PathBuf)> = std::fs::read_dir(target.parent()?)
            .ok()?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "scip"))
            .filter_map(|path| Some((path.metadata().ok()?.modified().ok()?, path)))
            .collect();
        older.sort();
        older.pop().map(|(_, path)| (path, false))
    }

    /// Decodes the index file [`Self::cached`] chose; the file is left as it is.
    pub(super) fn decode(path: &Path) -> Result<scip::types::Index, String> {
        Self::read(path)
    }

    /// In a linked worktree, the main checkout's cached index for the same key. Read only:
    /// an unreadable file is skipped, not removed, and its time is not touched.
    fn from_main(workspace_root: &Path, plan: &IndexPlan) -> Option<scip::types::Index> {
        let file = WorktreeIndexHelpers::main_file(workspace_root, plan)?;
        Self::read(&file)
            .inspect_err(|reason| {
                tracing::warn!(
                    "{}: main checkout's index is unreadable ({reason})",
                    plan.label
                );
            })
            .ok()
    }

    /// Runs the indexer into the cache file `target` and decodes it.
    fn fresh(
        workspace_root: &Path,
        plan: &IndexPlan,
        target: &Path,
    ) -> Result<scip::types::Index, IndexError> {
        let out = Self::build_target(plan, target);
        Self::build(workspace_root, plan, &out)?;
        let index = Self::read(&out)
            .map_err(|reason| IndexError::failed(format!("{}: {reason}", plan.label)));
        if out != target {
            let _ = std::fs::remove_file(&out);
        }
        index
    }

    /// `target`, or a temp file used once when the cache folder cannot be written: a
    /// `connor check` run by an agent command, whose sandbox keeps `.connor-cache`
    /// read-only so that no command can plant an index the turn gate would trust.
    fn build_target(plan: &IndexPlan, target: &Path) -> PathBuf {
        if target.parent().is_some_and(Self::writable) {
            return target.to_path_buf();
        }
        std::env::temp_dir().join(format!(
            "connor-index-{}-{}-{}.scip",
            plan.dir_name,
            plan.key,
            std::process::id()
        ))
    }

    /// True when a file can be made in `dir` (created if missing). The probe ends in
    /// `.tmp`, so [`Self::prune`] removes one a crash leaves.
    pub(super) fn writable(dir: &Path) -> bool {
        if std::fs::create_dir_all(dir).is_err() {
            return false;
        }
        let probe = dir.join(format!("probe.{}.tmp", std::process::id()));
        let made = std::fs::write(&probe, b"").is_ok();
        let _ = std::fs::remove_file(&probe);
        made
    }

    /// Decodes an index file. An empty file or one without metadata counts as corrupt:
    /// both indexers always write metadata.
    fn read(path: &Path) -> Result<scip::types::Index, String> {
        let bytes =
            std::fs::read(path).map_err(|err| format!("cannot read {}: {err}", path.display()))?;
        if bytes.is_empty() {
            return Err(format!("{} is empty", path.display()));
        }
        let index = scip::types::Index::parse_from_bytes(&bytes)
            .map_err(|err| format!("SCIP parse failed for {}: {err}", path.display()))?;
        if index.metadata.is_none() {
            return Err(format!("{} has no SCIP metadata", path.display()));
        }
        Ok(index)
    }

    /// Marks a cache hit as recently used, so pruning keeps the last used previous key.
    pub(super) fn touch(path: &Path) {
        if let Ok(file) = std::fs::File::options().append(true).open(path) {
            let _ = file.set_modified(SystemTime::now());
        }
    }

    fn build(workspace_root: &Path, plan: &IndexPlan, target: &Path) -> Result<(), IndexError> {
        if !RepoTrust::is_trusted(workspace_root) {
            return Err(IndexError::failed(RepoTrust::refusal(workspace_root)));
        }
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir).map_err(|err| {
                IndexError::failed(format!("cannot create {}: {err}", dir.display()))
            })?;
        }
        match &plan.kind {
            IndexerKind::Rust => {
                if which::which("rust-analyzer").is_err() {
                    return Err(IndexError::no_rust_analyzer(None));
                }
                let run = match RustCrates::remembered(&plan.key) {
                    Some(crates) => RustCrates::build(workspace_root, &crates, target),
                    None => ConfigFile::create().and_then(|config| {
                        // `config` is kept until the run ends; removed on drop.
                        let argv = NoBuild::rust_analyzer_argv(config.path())?;
                        Self::run_rust_analyzer(argv, workspace_root, target)
                    }),
                };
                run.map_err(|err| {
                    // A rustup proxy without the component.
                    if RUSTUP_MISSING.iter().any(|text| err.contains(text)) {
                        IndexError::no_rust_analyzer(Some(&err))
                    } else {
                        IndexError::failed(format!("rust-analyzer scip: {err}"))
                    }
                })
            }
            IndexerKind::Ts { project } => {
                let project_dir = workspace_root.join(project);
                let Some(bin) = ScipHelpers::ts_indexer(workspace_root, &project_dir) else {
                    return Err(WorktreeIndexHelpers::missing_ts_indexer(
                        workspace_root,
                        project,
                    ));
                };
                let run = Self::utf8(&bin).and_then(|bin| {
                    Self::run_indexer(IndexerRun {
                        argv: vec![bin, "index".to_string()],
                        env: Vec::new(),
                        cwd: &project_dir,
                        target,
                        timeout: INDEXER_TIMEOUT,
                    })
                });
                run.map_err(|err| {
                    IndexError::failed(format!("scip-typescript in `{project}`: {err}"))
                })
            }
            IndexerKind::Python { project } | IndexerKind::Go { module: project } => {
                Self::build_lang(workspace_root, plan, project, target)
            }
        }
    }

    /// Runs `scip-python` or `scip-go` in the project folder (see [`langs`]).
    fn build_lang(
        workspace_root: &Path,
        plan: &IndexPlan,
        project: &str,
        target: &Path,
    ) -> Result<(), IndexError> {
        let bin = LangIndexers::program(&plan.kind)?;
        let bin = Self::utf8(&bin).map_err(IndexError::failed)?;
        let program = if matches!(plan.kind, IndexerKind::Go { .. }) {
            "scip-go"
        } else {
            "scip-python"
        };
        let project_dir = workspace_root.join(project);
        // Kept until the run ends; removed on drop.
        let environment = match plan.kind {
            IndexerKind::Python { .. } => {
                Some(langs::EnvironmentFile::create(&project_dir).map_err(IndexError::failed)?)
            }
            _ => None,
        };
        let name = LangIndexers::project_name(&project_dir);
        LangIndexers::command(
            &plan.kind,
            bin,
            &name,
            environment.as_ref().map(langs::EnvironmentFile::path),
        )
        .and_then(|(argv, env)| {
            Self::run_indexer(IndexerRun {
                argv,
                env,
                cwd: &project_dir,
                target,
                timeout: INDEXER_TIMEOUT,
            })
        })
        .map_err(|err| IndexError::failed(format!("{program} in `{project}`: {err}")))
    }

    /// Runs `rust-analyzer` (`argv` without `--output`) into `target` with the
    /// [`NoBuild`] environment.
    pub(super) fn run_rust_analyzer(
        argv: Vec<String>,
        cwd: &Path,
        target: &Path,
    ) -> Result<(), String> {
        Self::run_indexer(IndexerRun {
            argv,
            env: NoBuild::env(),
            cwd,
            target,
            timeout: INDEXER_TIMEOUT,
        })
    }

    fn utf8(path: &Path) -> Result<String, String> {
        path.to_str()
            .map(str::to_string)
            .ok_or_else(|| format!("path is not UTF-8: {}", path.display()))
    }

    /// Runs an indexer into a temp file and renames it on success, so a crash or a timeout
    /// never leaves a partial index in the cache. At the time limit the indexer and its
    /// children are killed.
    fn run_indexer(run: IndexerRun<'_>) -> Result<(), String> {
        let IndexerRun {
            mut argv,
            env,
            cwd,
            target,
            timeout,
        } = run;
        if target.exists() {
            return Ok(());
        }
        // Absolute: the indexer runs in another folder, so a relative path would point
        // somewhere else for it.
        let target = std::path::absolute(target)
            .map_err(|err| format!("cannot resolve {}: {err}", target.display()))?;
        // Unique per process: the server and the CLI may index the same sources at once.
        let tmp = target.with_extension(format!("scip.{}.tmp", std::process::id()));
        argv.extend(["--output".to_string(), Self::utf8(&tmp)?]);
        let result = ProcessHelpers::run_blocking(ProcessRequest {
            argv: &argv,
            cwd,
            stdin: None,
            env: &env,
            timeout,
            max_stream_bytes: MAX_STREAM_BYTES,
        });
        let output = match result {
            Ok(output) => output,
            Err(err) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(match err {
                    ProcessError::TimedOut => format!("timed out after {} s", timeout.as_secs()),
                    other => other.to_string(),
                });
            }
        };
        if output.status.success() && !tmp.exists() && target.exists() {
            return Ok(());
        }
        if !output.status.success() || !tmp.exists() {
            let _ = std::fs::remove_file(&tmp);
            let stderr = String::from_utf8_lossy(&output.stderr);
            let tail: Vec<&str> = stderr.lines().rev().take(3).collect();
            return Err(format!(
                "exit {}: {}",
                output.status,
                tail.into_iter().rev().collect::<Vec<_>>().join(" | ")
            ));
        }
        AtomicFile::persist(&tmp, &target).map_err(|err| err.to_string())
    }

    /// Removes cache folders of indexers not in `plans` (and the old one-folder-per-commit
    /// layout). In each indexer folder keeps the current key and the most recently used
    /// previous key, so switching branches back and forth stays fast.
    pub fn prune(workspace_root: &Path, plans: &[IndexPlan]) {
        let root = Self::cache_root(workspace_root);
        let mut current: BTreeSet<&str> = plans.iter().map(|p| p.dir_name.as_str()).collect();
        if plans.iter().any(|p| p.kind == IndexerKind::Rust) {
            current.insert(CRATES_DIR);
            RustCrates::prune(&root);
        }
        if let Ok(read) = std::fs::read_dir(&root) {
            for entry in read.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if entry.path().is_dir() && !current.contains(name.as_str()) {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
            }
        }
        for plan in plans {
            Self::prune_dir(&root.join(&plan.dir_name), &plan.key);
        }
    }

    fn prune_dir(dir: &Path, key: &str) {
        let Ok(read) = std::fs::read_dir(dir) else {
            return;
        };
        let keep = format!("{key}.scip");
        let now = SystemTime::now();
        let mut previous: Vec<(SystemTime, PathBuf)> = Vec::new();
        for entry in read.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let modified = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            if name.ends_with(".tmp") {
                // Another process may still write it; remove only when it is old.
                if now.duration_since(modified).unwrap_or_default() > STALE_TMP {
                    let _ = std::fs::remove_file(entry.path());
                }
            } else if name != keep {
                previous.push((modified, entry.path()));
            }
        }
        previous.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
        for (_, path) in previous.into_iter().skip(1) {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    fn fixture(name: &str, files: &[(&str, &str)]) -> crate::scope::TestRepo {
        let dir = crate::scope::TestRepo::new(&format!("scip-{name}"));
        for (path, body) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        }
        dir
    }

    const REPO: &[(&str, &str)] = &[
        (
            "Cargo.toml",
            "[package]\nname = \"fx\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        ("src/lib.rs", "pub fn a() -> u32 { 1 }\n"),
        ("README.md", "readme\n"),
        (".connor.jsonc", "{}\n"),
        (".connor.md", "```connor\ncomponent .\n```\n"),
        ("web/package.json", "{}\n"),
        ("web/tsconfig.json", "{}\n"),
        ("web/src/app.ts", "export const a = 1;\n"),
        ("web/README.md", "web readme\n"),
    ];

    fn keys(dir: &Path) -> (String, String) {
        let plans = IndexCacheHelpers::plan(dir);
        let key = |label: &str| {
            plans
                .iter()
                .find(|p| p.label == label)
                .map(|p| p.key.clone())
                .unwrap()
        };
        (key("rust"), key("ts web"))
    }

    fn git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap()
            .status;
        assert!(status.success(), "git {args:?}");
    }

    /// Edits the fixture and checks which keys move. Runs with and without git.
    fn assert_keys_follow_inputs(dir: &Path) {
        let (rust, ts) = keys(dir);
        assert_eq!(
            keys(dir),
            (rust.clone(), ts.clone()),
            "stable without changes"
        );

        for (path, body) in [
            ("README.md", "changed\n"),
            (".connor.jsonc", "{ \"title\": \"x\" }\n"),
            (".connor.md", "```connor\ncomponent .\n# changed\n```\n"),
            ("web/README.md", "changed\n"),
            ("notes/new.md", "untracked\n"),
        ] {
            std::fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
            std::fs::write(dir.join(path), body).unwrap();
        }
        assert_eq!(
            keys(dir),
            (rust.clone(), ts.clone()),
            "non-code edits keep both keys"
        );

        std::fs::write(dir.join("src/lib.rs"), "pub fn b() -> u32 { 2 }\n").unwrap();
        let (rust2, ts2) = keys(dir);
        assert_ne!(rust2, rust, "a Rust edit changes the Rust key");
        assert_eq!(ts2, ts, "a Rust edit keeps the TS key");

        std::fs::write(dir.join("web/src/app.ts"), "export const b = 2;\n").unwrap();
        let (rust3, ts3) = keys(dir);
        assert_eq!(rust3, rust2, "a TS edit keeps the Rust key");
        assert_ne!(ts3, ts2, "a TS edit changes the TS key");

        std::fs::write(dir.join("src/new.rs"), "pub fn c() {}\n").unwrap();
        assert_ne!(keys(dir).0, rust3, "a new Rust file changes the Rust key");

        std::fs::write(dir.join("src/lib.rs"), "pub fn a() -> u32 { 1 }\n").unwrap();
        std::fs::write(dir.join("web/src/app.ts"), "export const a = 1;\n").unwrap();
        std::fs::remove_file(dir.join("src/new.rs")).unwrap();
        assert_eq!(
            keys(dir),
            (rust, ts),
            "the same content gives the same keys again"
        );
    }

    #[test]
    fn keys_follow_only_their_inputs_without_git() {
        let dir = fixture("keys-nogit", REPO);
        assert_keys_follow_inputs(&dir);
    }

    #[test]
    fn keys_follow_only_their_inputs_with_git() {
        let dir = fixture("keys-git", REPO);
        git(&dir, &["init", "-q"]);
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-q", "-m", "init"]);
        assert_keys_follow_inputs(&dir);

        let (rust, ts) = keys(&dir);
        std::fs::write(dir.join("src/lib.rs"), "pub fn z() {}\n").unwrap();
        git(&dir, &["commit", "-q", "-am", "z"]);
        let committed = keys(&dir);
        std::fs::write(dir.join("src/lib.rs"), "pub fn a() -> u32 { 1 }\n").unwrap();
        assert_eq!(
            keys(&dir),
            (rust, ts),
            "an uncommitted edit back to old content gives the old key"
        );
        assert_ne!(committed.0, keys(&dir).0);
    }

    /// A Rust plan with key `key` and its cache folder created.
    fn plan_in(dir: &Path, key: &str) -> IndexPlan {
        let plan = IndexPlan {
            kind: IndexerKind::Rust,
            label: "rust".to_string(),
            key: key.to_string(),
            dir_name: "rust".to_string(),
            prefix: String::new(),
        };
        std::fs::create_dir_all(IndexCacheHelpers::cache_root(dir).join(&plan.dir_name)).unwrap();
        plan
    }

    /// A sandboxed `connor check` cannot write the cache folder: the index it builds goes
    /// to a temp file instead, so the check still runs and nothing lands in the cache.
    #[cfg(unix)]
    #[test]
    fn a_read_only_cache_builds_into_a_temp_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = fixture("read-only-cache", &[]);
        let plan = plan_in(&dir, "k");
        let target = IndexCacheHelpers::file(&dir, &plan);
        assert_eq!(IndexCacheHelpers::build_target(&plan, &target), target);
        let folder = target.parent().unwrap();
        assert_eq!(
            std::fs::read_dir(folder).unwrap().count(),
            0,
            "probe removed"
        );
        let set = |mode| std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode));
        set(0o555).unwrap();
        let out = IndexCacheHelpers::build_target(&plan, &target);
        set(0o755).unwrap();
        assert!(out.starts_with(std::env::temp_dir()), "{}", out.display());
        assert!(!out.starts_with(&*dir), "{}", out.display());
    }

    /// The hang must end at the time limit, with the whole process group gone and no
    /// partial index left. Without the limit this waits for the 60 s sleep.
    #[cfg(unix)]
    #[test]
    fn a_hung_indexer_is_killed_at_the_time_limit() {
        let dir = fixture("hung", &[]);
        let plan = plan_in(&dir, "k");
        let target = IndexCacheHelpers::file(&dir, &plan);
        // `--output <tmp>` follows, so the temp file is `$1`.
        let script = "echo partial > \"$1\"; sleep 60 & echo $! > pid; wait";
        let started = Instant::now();
        let err = IndexCacheHelpers::run_indexer(IndexerRun {
            argv: ["sh", "-c", script].map(String::from).to_vec(),
            env: Vec::new(),
            cwd: &dir,
            target: &target,
            timeout: Duration::from_secs(1),
        })
        .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(20), "{err}");
        assert!(err.contains("timed out after 1 s"), "{err}");

        let cache: Vec<_> = std::fs::read_dir(target.parent().unwrap())
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert!(cache.is_empty(), "no partial index: {cache:?}");

        let pid = std::fs::read_to_string(dir.join("pid")).unwrap();
        let alive = || {
            Command::new("kill")
                .args(["-0", pid.trim()])
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap()
                .success()
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while alive() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!alive(), "the indexer's children are killed");
    }

    #[test]
    fn prune_keeps_current_and_last_used_previous_key() {
        let dir = fixture("prune", &[]);
        let plan = plan_in(&dir, "current");
        let rust_dir = IndexCacheHelpers::cache_root(&dir).join("rust");
        let old_layout = IndexCacheHelpers::cache_root(&dir).join("0123456789abcdef");
        std::fs::create_dir_all(&old_layout).unwrap();
        let at = |secs: u64| SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + secs);
        for (name, time) in [
            ("oldest.scip", at(0)),
            ("previous.scip", at(20)),
            ("older.scip", at(10)),
            ("current.scip", at(5)),
            ("x.scip.1.tmp", at(0)),
            ("y.scip.2.tmp", SystemTime::now()),
        ] {
            let path = rust_dir.join(name);
            std::fs::write(&path, "x").unwrap();
            std::fs::File::options()
                .append(true)
                .open(&path)
                .unwrap()
                .set_modified(time)
                .unwrap();
        }
        IndexCacheHelpers::prune(&dir, std::slice::from_ref(&plan));
        let mut left: Vec<String> = std::fs::read_dir(&rust_dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        left.sort();
        assert_eq!(left, ["current.scip", "previous.scip", "y.scip.2.tmp"]);
        assert!(!old_layout.exists(), "old layout folders are removed");
    }

    #[test]
    fn corrupt_cached_index_is_rebuilt_once() {
        let dir = fixture("corrupt", &[]);
        let plan = plan_in(&dir, "k");
        let target = IndexCacheHelpers::file(&dir, &plan);
        std::fs::write(&target, b"\xff\xff\xff not protobuf").unwrap();
        assert!(
            IndexCacheHelpers::read(&target).is_err(),
            "detected as corrupt"
        );
        std::fs::write(&target, b"").unwrap();
        assert!(
            IndexCacheHelpers::read(&target).is_err(),
            "an empty file is corrupt"
        );

        // No Cargo workspace here, so the rebuild fails: the corrupt file must be gone and
        // the error must come from the rebuild, not from the stale file.
        std::fs::write(&target, b"\xff\xff\xff not protobuf").unwrap();
        let err = IndexCacheHelpers::load(&dir, &plan).unwrap_err().reason;
        assert!(err.starts_with("rust-analyzer"), "{err}");
        assert!(!target.exists(), "the corrupt file is removed");
    }

    #[test]
    fn is_current_refuses_an_index_of_older_sources() {
        let dir = fixture("current", REPO);
        let statuses: Vec<IndexStatus> = IndexCacheHelpers::plan(&dir)
            .into_iter()
            .map(|p| IndexStatus {
                indexer: p.label,
                key: p.key,
                built_ms: 0,
                from_cache: true,
            })
            .collect();
        assert!(crate::scip::ScipIndex::is_current(&dir, &statuses));
        std::fs::write(dir.join("src/lib.rs"), "pub fn a() -> u32 { 2 }\n").unwrap();
        assert!(!crate::scip::ScipIndex::is_current(&dir, &statuses));
        assert!(!crate::scip::ScipIndex::is_current(&dir, &[]));
    }

    /// Runs the real `scip-python` / `scip-go` when installed; skipped otherwise (the
    /// not-installed path is covered by the CLI tests).
    #[test]
    fn python_and_go_indexes_build_when_their_indexer_is_installed() {
        let dir = fixture(
            "langs-real",
            &[
                ("svc/pyproject.toml", "[project]\nname = \"svc\"\n"),
                ("svc/app.py", "def handler():\n    return 1\n"),
                ("svc/main.py", "from app import handler\n\nhandler()\n"),
                ("gosvc/go.mod", "module example.com/gosvc\n\ngo 1.21\n"),
                (
                    "gosvc/main.go",
                    "package main\n\nfunc helper() int { return 1 }\n\nfunc main() { helper() }\n",
                ),
            ],
        );
        let plans = IndexCacheHelpers::plan(&dir);
        let labels: Vec<&str> = plans.iter().map(|p| p.label.as_str()).collect();
        assert_eq!(labels, ["python svc", "go gosvc"]);
        for plan in &plans {
            match IndexCacheHelpers::load(&dir, plan) {
                Ok((index, status)) => {
                    assert!(!status.from_cache);
                    assert!(!index.documents.is_empty(), "{}", plan.label);
                }
                Err(err) => {
                    // Not installed: reported as missing, never as a failure.
                    let installed = LangIndexers::program(&plan.kind).is_ok();
                    assert!(installed || err.missing.is_some(), "{err}");
                }
            }
        }
    }

    #[test]
    fn corrupt_cached_index_is_replaced_by_a_real_build() {
        if Command::new("rust-analyzer")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = fixture("corrupt-ra", REPO);
        let plan = IndexCacheHelpers::plan(&dir)
            .into_iter()
            .find(|p| p.kind == IndexerKind::Rust)
            .unwrap();
        let target = IndexCacheHelpers::file(&dir, &plan);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, b"\xff\xff\xff not protobuf").unwrap();
        let Ok((index, status)) = IndexCacheHelpers::load(&dir, &plan) else {
            return; // rust-analyzer present but cannot index here (no toolchain).
        };
        assert!(!status.from_cache, "rebuilt");
        assert!(!index.documents.is_empty());
        let (_, again) = IndexCacheHelpers::load(&dir, &plan).unwrap();
        assert!(again.from_cache, "the rebuilt index is cached");
    }
}
