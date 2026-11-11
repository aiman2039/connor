//! Per-package Rust indexes (#645): an edit re-indexes only the packages it can change.
//!
//! `rust-analyzer scip` has no per-crate option: for a Cargo workspace it indexes every path
//! package. Given a `rust-project.json` instead, it indexes only the crates marked
//! `is_workspace_member` and reads the others as dependencies, with the same SCIP symbols
//! (`rust-analyzer cargo <package> <version> …`). So Connor writes that project from
//! `cargo metadata` into a temp folder whose entries are symlinks to the repo's (document
//! paths are relative to that folder), marks the packages whose key changed as members, runs
//! rust-analyzer once for all of them, and caches each package's documents in
//! `.connor-cache/scip/rust-crates/<package>/<key>.scip`. The Rust index is their merge.
//!
//! A package's key covers its own `.rs` files, those of every local package it depends on
//! (normal, dev or build, transitively), and the Rust inputs no package owns (every
//! `Cargo.toml`, `Cargo.lock`, toolchain and Cargo config files, loose `.rs` files). In this
//! mode rust-analyzer runs no `cargo` for the project, so no build script or proc macro can
//! run; Connor's own `cargo metadata` runs with the [`NoBuild`] environment.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use protobuf::Message;
use serde_json::{Value, json};

use super::cache::IndexCacheHelpers;
use super::no_build::{ConfigFile, NoBuild};
use super::rust_surface::RustSurface;
use super::sources::{SourceHelpers, SourceMap};
use super::worktree::WorktreeIndexHelpers;
use crate::process::{ProcessHelpers, ProcessRequest};
use crate::scope::{AtomicFile, RepoTrust, ScopeHelpers};

/// Cache folder of the per-package indexes, beside the merged `rust` folder.
pub(super) const CRATES_DIR: &str = "rust-crates";
/// Part of every package key: changes when the generated project changes.
const PROJECT_TAG: &str = "rust-project-v1";
/// `cargo metadata` and `rustc --print sysroot`.
const CARGO_TIMEOUT: Duration = Duration::from_mins(10);
/// Kept `cargo metadata` output. A cut JSON would not parse, so more is a failure.
const METADATA_LIMIT: usize = 256 * 1024 * 1024;
/// Remembered plans and package lists; more than this clears the map.
const MEMO_LIMIT: usize = 64;
/// Top-level repo entries never linked into the project folder.
const UNLINKED: &[&str] = &[
    ".git",
    ".connor-cache",
    ".connor-state",
    "target",
    "node_modules",
];
/// Target kinds that make a package's library crate.
const LIB_KINDS: &[&str] = &["lib", "rlib", "dylib", "proc-macro", "cdylib", "staticlib"];
/// A temp file of a crashed run older than this is removed.
const STALE_TMP: Duration = Duration::from_hours(1);

static NEXT: AtomicU64 = AtomicU64::new(0);

/// One local package's index key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CrateKey {
    pub name: String,
    /// Repo-relative folder of its `Cargo.toml`, `.` for the root.
    pub folder: String,
    /// Changes with any of its inputs: names the merged Rust index.
    pub key: String,
    /// Changes with its own `.rs` files and the shared inputs only.
    pub local: String,
    /// The local packages it depends on (any kind, transitively), by name.
    pub deps: Vec<String>,
    /// Its own `.rs` files.
    pub files: Vec<String>,
}

/// The Rust index as per-package indexes. `key` is the Rust plan's key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CratePlan {
    pub key: String,
    pub crates: Vec<CrateKey>,
}

/// A package's index and its public surface ([`RustSurface`]).
struct Part {
    index: scip::types::Index,
    surface: String,
}

/// A workspace package from `cargo metadata --no-deps`.
#[derive(Clone, Debug)]
struct LocalPackage {
    name: String,
    folder: String,
    /// Folders of the local packages it depends on (any kind).
    deps: Vec<String>,
}

#[cfg(test)]
thread_local! {
    /// Tests: index the whole workspace with `rust-analyzer scip .`, as before #645.
    static WORKSPACE_ONLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Tests: the packages the last rust-analyzer run of this thread indexed.
    static LAST_MEMBERS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub(super) struct RustCrates;

impl RustCrates {
    /// Tests: `true` makes this thread's Rust index one `rust-analyzer scip .` run.
    #[cfg(test)]
    pub(crate) fn workspace_only_for_test(on: bool) {
        WORKSPACE_ONLY.set(on);
    }

    /// Tests: the packages the last rust-analyzer run of this thread indexed.
    #[cfg(test)]
    pub(crate) fn take_last_members_for_test() -> Vec<String> {
        LAST_MEMBERS.take()
    }

    /// The per-package plan, or `None` when the workspace is indexed whole: an untrusted
    /// repo (`cargo` must not run), not Unix (the project folder needs symlinks), or
    /// `cargo metadata` failed.
    pub(super) fn plan(workspace_root: &Path, sources: &SourceMap, tag: &str) -> Option<CratePlan> {
        #[cfg(test)]
        if WORKSPACE_ONLY.get() {
            return None;
        }
        if !cfg!(unix) || !RepoTrust::is_trusted(workspace_root) {
            return None;
        }
        let packages = Self::packages(workspace_root, sources)?;
        let plan = Self::keys(&packages, sources, tag);
        let mut plans = Self::plans()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if plans.len() >= MEMO_LIMIT {
            plans.clear();
        }
        plans.insert(plan.key.clone(), plan.clone());
        Some(plan)
    }

    /// The plan [`Self::plan`] made for the Rust key `key` in this process.
    pub(super) fn remembered(key: &str) -> Option<CratePlan> {
        let plans = Self::plans()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        plans.get(key).cloned()
    }

    fn plans() -> &'static Mutex<BTreeMap<String, CratePlan>> {
        static PLANS: Mutex<BTreeMap<String, CratePlan>> = Mutex::new(BTreeMap::new());
        &PLANS
    }

    /// Workspace packages, from `cargo metadata --no-deps` once per manifest content.
    fn packages(workspace_root: &Path, sources: &SourceMap) -> Option<Arc<Vec<LocalPackage>>> {
        static PACKAGES: Mutex<BTreeMap<String, Arc<Vec<LocalPackage>>>> =
            Mutex::new(BTreeMap::new());
        let root = workspace_root.canonicalize().ok()?;
        let mut material = format!("{}\n", root.display());
        for (path, id) in sources {
            if !path.ends_with(".rs") && SourceHelpers::is_rust_input(path) {
                material.push_str(&format!("{path} {id}\n"));
            }
        }
        let memo = ScopeHelpers::sha256_hex(&material);
        let lock = || {
            PACKAGES
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        if let Some(found) = lock().get(&memo) {
            return Some(Arc::clone(found));
        }
        let meta = Self::metadata(&root, None)
            .inspect_err(|err| tracing::warn!("rust: indexing the workspace whole: {err}"))
            .ok()?;
        let packages = Arc::new(Self::local_packages(&meta, &root));
        if packages.is_empty() {
            return None;
        }
        let mut map = lock();
        if map.len() >= MEMO_LIMIT {
            map.clear();
        }
        map.insert(memo, Arc::clone(&packages));
        Some(packages)
    }

    fn local_packages(meta: &Value, root: &Path) -> Vec<LocalPackage> {
        let folder_of = |manifest: &str| {
            let dir = Path::new(manifest).parent()?.canonicalize().ok()?;
            Self::relative(&dir, root)
        };
        let mut out = Vec::new();
        for pkg in Self::array(meta, "packages") {
            let name = pkg.get("name").and_then(Value::as_str);
            let manifest = pkg.get("manifest_path").and_then(Value::as_str);
            let (Some(name), Some(folder)) = (name, manifest.and_then(folder_of)) else {
                continue;
            };
            let deps = Self::array(pkg, "dependencies")
                .filter_map(|dep| dep.get("path").and_then(Value::as_str))
                .filter_map(|path| Self::relative(&Path::new(path).canonicalize().ok()?, root))
                .collect();
            out.push(LocalPackage {
                name: name.to_string(),
                folder,
                deps,
            });
        }
        out
    }

    /// Repo-relative form of `path` (`.` for the root), `None` outside `root`.
    fn relative(path: &Path, root: &Path) -> Option<String> {
        let rel = path.strip_prefix(root).ok()?.to_str()?.replace('\\', "/");
        Some(if rel.is_empty() { ".".to_string() } else { rel })
    }

    fn array<'a>(value: &'a Value, field: &str) -> impl Iterator<Item = &'a Value> {
        value
            .get(field)
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
    }

    fn inside(path: &str, folder: &str) -> bool {
        folder == "." || path.starts_with(&format!("{folder}/"))
    }

    /// The innermost of `folders` that holds `path`.
    fn owner<'a>(folders: impl Iterator<Item = &'a str>, path: &str) -> Option<&'a str> {
        folders
            .filter(|folder| Self::inside(path, folder))
            .max_by_key(|folder| if *folder == "." { 0 } else { folder.len() + 1 })
    }

    fn keys(packages: &[LocalPackage], sources: &SourceMap, tag: &str) -> CratePlan {
        let mut shared = String::new();
        let mut owned: BTreeMap<&str, String> = BTreeMap::new();
        let mut files: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for (path, id) in sources
            .iter()
            .filter(|(p, _)| SourceHelpers::is_rust_input(p))
        {
            let line = format!("{path} {id}\n");
            let owner = path
                .ends_with(".rs")
                .then(|| Self::owner(packages.iter().map(|p| p.folder.as_str()), path))
                .flatten();
            match owner {
                Some(folder) => {
                    owned.entry(folder).or_default().push_str(&line);
                    files.entry(folder).or_default().push(path.clone());
                }
                None => shared.push_str(&line),
            }
        }
        let by_folder: BTreeMap<&str, &LocalPackage> =
            packages.iter().map(|p| (p.folder.as_str(), p)).collect();
        let mut crates: Vec<CrateKey> = packages
            .iter()
            .map(|package| {
                let mut closure = BTreeSet::from([package.folder.as_str()]);
                let mut todo = vec![package];
                while let Some(next) = todo.pop() {
                    for dep in &next.deps {
                        if let Some(found) = by_folder.get(dep.as_str())
                            && closure.insert(found.folder.as_str())
                        {
                            todo.push(found);
                        }
                    }
                }
                let own = |folder: &str| owned.get(folder).map_or("", String::as_str);
                let base = format!(
                    "rust-crate {}\n{tag}\n{PROJECT_TAG}\n{shared}",
                    package.name
                );
                let local = format!("{base}== own\n{}", own(&package.folder));
                let mut material = base;
                for folder in &closure {
                    material.push_str(&format!("== {folder}\n{}", own(folder)));
                }
                let mut deps: Vec<String> = closure
                    .iter()
                    .filter(|folder| **folder != package.folder)
                    .filter_map(|folder| by_folder.get(folder).map(|p| p.name.clone()))
                    .collect();
                deps.sort();
                CrateKey {
                    name: package.name.clone(),
                    folder: package.folder.clone(),
                    key: ScopeHelpers::sha256_hex(&material)[..16].to_string(),
                    local: ScopeHelpers::sha256_hex(&local)[..16].to_string(),
                    deps,
                    files: files
                        .get(package.folder.as_str())
                        .cloned()
                        .unwrap_or_default(),
                }
            })
            .collect();
        crates.sort_by(|a, b| a.name.cmp(&b.name));
        let mut material = "rust-crates\n".to_string();
        for krate in &crates {
            material.push_str(&format!("{} {} {}\n", krate.name, krate.folder, krate.key));
        }
        CratePlan {
            key: ScopeHelpers::sha256_hex(&material)[..16].to_string(),
            crates,
        }
    }

    /// The cache folder of one package's indexes.
    fn dir(workspace_root: &Path, krate: &CrateKey) -> PathBuf {
        IndexCacheHelpers::cache_root(workspace_root)
            .join(CRATES_DIR)
            .join(&krate.name)
    }

    /// The cache file of one package's index, named by its own inputs and the surfaces of
    /// the packages it depends on (`deps`, from [`Self::dep_surfaces`]). Its own surface is
    /// beside it, in the `.surface` file of the same name.
    pub(super) fn file(workspace_root: &Path, krate: &CrateKey, deps: &str) -> PathBuf {
        Self::dir(workspace_root, krate).join(format!("{}-{deps}.scip", krate.local))
    }

    /// Writes the merged Rust index for `plan` to `out`: cached package indexes (this
    /// checkout's, else the main checkout's, read only), and rust-analyzer runs for the
    /// packages that have none. Errors are rust-analyzer's.
    ///
    /// A package's index is reused while its own inputs and the surfaces of the packages it
    /// depends on are unchanged, so a body-only edit re-indexes the edited package only.
    /// The first run indexes every package whose own inputs have no cached index; a package
    /// that only depends on one of them waits for its surface, and is indexed in a second
    /// run when that surface changed.
    pub(super) fn build(
        workspace_root: &Path,
        program: &Path,
        plan: &CratePlan,
        out: &Path,
    ) -> Result<(), String> {
        let main = WorktreeIndexHelpers::main_root(workspace_root);
        let mut done: BTreeMap<String, Part> = BTreeMap::new();
        // Indexed, not yet named: a package it depends on has no surface yet.
        let mut fresh: BTreeMap<String, Part> = BTreeMap::new();
        let mut writable = None;
        #[cfg(test)]
        let mut ran: Vec<String> = Vec::new();
        loop {
            while Self::name_parts(
                workspace_root,
                main.as_deref(),
                plan,
                &mut done,
                &mut fresh,
                &mut writable,
            )? {}
            if done.len() == plan.crates.len() {
                break;
            }
            let pending: Vec<&CrateKey> = plan
                .crates
                .iter()
                .filter(|c| !done.contains_key(&c.name) && !fresh.contains_key(&c.name))
                .collect();
            let mut members: Vec<&CrateKey> = pending
                .iter()
                .copied()
                .filter(|c| {
                    let known = Self::known_surfaces(c, &done, &fresh);
                    known.len() == c.deps.len()
                        || !Self::may_hit(workspace_root, main.as_deref(), c, &known)
                })
                .collect();
            if members.is_empty() {
                // A dependency cycle (dev-dependencies) of packages that each wait for another.
                members = pending;
            }
            if members.is_empty() {
                return Err("rust: no package left to index".to_string());
            }
            #[cfg(test)]
            ran.extend(members.iter().map(|c| c.name.clone()));
            let before: Vec<Option<BTreeMap<String, String>>> = members
                .iter()
                .map(|c| Self::texts(workspace_root, c))
                .collect();
            let index = Self::index_members(workspace_root, program, &members)?;
            for ((krate, index), before) in
                Self::split(index, plan, &members).into_iter().zip(before)
            {
                // A file changed during the run: the index may not match the text read.
                let texts =
                    before.filter(|t| Self::texts(workspace_root, krate).as_ref() == Some(t));
                let surface = match texts {
                    Some(texts) => RustSurface::hash(&index, &texts)[..16].to_string(),
                    None => format!("o{}", krate.key),
                };
                fresh.insert(krate.name.clone(), Part { index, surface });
            }
        }
        #[cfg(test)]
        if !ran.is_empty() {
            LAST_MEMBERS.set(ran);
        }
        let merged = Self::merge(done.into_values().map(|p| p.index));
        let bytes = merged.write_to_bytes().map_err(|err| err.to_string())?;
        AtomicFile::write(out, &bytes)
            .map_err(|err| format!("cannot write {}: {err}", out.display()))
    }

    /// Moves to `done` each package whose dependencies all have a surface: its fresh index
    /// (now cached under its name), else its cached one. `true` when one moved.
    fn name_parts(
        workspace_root: &Path,
        main: Option<&Path>,
        plan: &CratePlan,
        done: &mut BTreeMap<String, Part>,
        fresh: &mut BTreeMap<String, Part>,
        writable: &mut Option<bool>,
    ) -> Result<bool, String> {
        let mut progress = false;
        for krate in &plan.crates {
            if done.contains_key(&krate.name) {
                continue;
            }
            let known = Self::known_surfaces(krate, done, fresh);
            if known.len() != krate.deps.len() {
                continue;
            }
            let deps = Self::dep_surfaces(&known);
            let part = match fresh.remove(&krate.name) {
                Some(part) => {
                    let cache = IndexCacheHelpers::cache_root(workspace_root).join(CRATES_DIR);
                    if *writable.get_or_insert_with(|| IndexCacheHelpers::writable(&cache)) {
                        Self::store(workspace_root, krate, &known, &part)?;
                    }
                    part
                }
                None => match Self::cached(workspace_root, main, krate, &deps) {
                    Some(part) => part,
                    None => continue,
                },
            };
            done.insert(krate.name.clone(), part);
            progress = true;
        }
        Ok(progress)
    }

    /// The surfaces known so far of the packages `krate` depends on.
    fn known_surfaces(
        krate: &CrateKey,
        done: &BTreeMap<String, Part>,
        fresh: &BTreeMap<String, Part>,
    ) -> BTreeMap<String, String> {
        krate
            .deps
            .iter()
            .filter_map(|dep| {
                let part = done.get(dep).or_else(|| fresh.get(dep))?;
                Some((dep.clone(), part.surface.clone()))
            })
            .collect()
    }

    /// The `<dep> <surface>` lines of the surfaces of every package a package depends on.
    fn surface_lines(surfaces: &BTreeMap<String, String>) -> String {
        let mut lines = String::new();
        for (dep, surface) in surfaces {
            lines.push_str(&format!("{dep} {surface}\n"));
        }
        lines
    }

    /// The hash of the surfaces of every package a package depends on.
    fn dep_surfaces(surfaces: &BTreeMap<String, String>) -> String {
        let material = format!("rust-deps\n{}", Self::surface_lines(surfaces));
        ScopeHelpers::sha256_hex(&material)[..16].to_string()
    }

    /// The package's own `.rs` files, `None` when one cannot be read.
    fn texts(workspace_root: &Path, krate: &CrateKey) -> Option<BTreeMap<String, String>> {
        krate
            .files
            .iter()
            .map(|path| {
                let text = std::fs::read_to_string(workspace_root.join(path)).ok()?;
                Some((path.clone(), text))
            })
            .collect()
    }

    /// Whether some cached index of `krate` has its current own inputs and was made with
    /// the dependency surfaces `known` so far (its `.surface` file lists them after its own).
    fn may_hit(
        workspace_root: &Path,
        main: Option<&Path>,
        krate: &CrateKey,
        known: &BTreeMap<String, String>,
    ) -> bool {
        let prefix = format!("{}-", krate.local);
        let matches = |path: PathBuf| {
            let Ok(text) = std::fs::read_to_string(path) else {
                return false;
            };
            let recorded: BTreeMap<&str, &str> = text
                .lines()
                .skip(1)
                .filter_map(|line| line.split_once(' '))
                .collect();
            known
                .iter()
                .all(|(dep, surface)| recorded.get(dep.as_str()) == Some(&surface.as_str()))
        };
        [Some(workspace_root), main]
            .into_iter()
            .flatten()
            .any(|root| {
                std::fs::read_dir(Self::dir(root, krate))
                    .into_iter()
                    .flatten()
                    .flatten()
                    .any(|entry| {
                        let name = entry.file_name().to_string_lossy().to_string();
                        name.starts_with(&prefix)
                            && name.ends_with(".surface")
                            && entry.path().with_extension("scip").is_file()
                            && matches(entry.path())
                    })
            })
    }

    /// Caches a package's index and, beside it, its surface and those of its dependencies.
    fn store(
        workspace_root: &Path,
        krate: &CrateKey,
        deps: &BTreeMap<String, String>,
        part: &Part,
    ) -> Result<(), String> {
        let file = Self::file(workspace_root, krate, &Self::dep_surfaces(deps));
        let bytes = part.index.write_to_bytes().map_err(|err| err.to_string())?;
        let surfaces = format!("{}\n{}", part.surface, Self::surface_lines(deps));
        let written = AtomicFile::write(&file, &bytes)
            .and_then(|()| AtomicFile::write(&file.with_extension("surface"), surfaces.as_bytes()));
        if let Err(err) = written {
            tracing::warn!("cannot cache {}: {err}", file.display());
        }
        Ok(())
    }

    /// A package's cached index and surface: this checkout's (a corrupt one is removed),
    /// else the main checkout's of a linked worktree (never changed).
    fn cached(
        workspace_root: &Path,
        main: Option<&Path>,
        krate: &CrateKey,
        deps: &str,
    ) -> Option<Part> {
        let read = |file: &Path| -> Option<Result<Part, String>> {
            let text = std::fs::read_to_string(file.with_extension("surface")).ok()?;
            let surface = text.lines().next()?.to_string();
            if !file.is_file() {
                return None;
            }
            Some(IndexCacheHelpers::decode(file).map(|index| Part { index, surface }))
        };
        let file = Self::file(workspace_root, krate, deps);
        match read(&file) {
            Some(Ok(part)) => {
                IndexCacheHelpers::touch(&file);
                IndexCacheHelpers::touch(&file.with_extension("surface"));
                return Some(part);
            }
            Some(Err(reason)) => {
                tracing::warn!("rust {}: cached index is unreadable ({reason})", krate.name);
                let _ = std::fs::remove_file(&file);
                let _ = std::fs::remove_file(file.with_extension("surface"));
            }
            None => {}
        }
        read(&Self::file(main?, krate, deps))?.ok()
    }

    /// Each document of `index` goes to the innermost package folder that holds it; a
    /// document outside every member goes to the first member.
    fn split<'a>(
        index: scip::types::Index,
        plan: &CratePlan,
        members: &[&'a CrateKey],
    ) -> Vec<(&'a CrateKey, scip::types::Index)> {
        let mut parts: Vec<(&CrateKey, scip::types::Index)> = members
            .iter()
            .map(|krate| {
                let mut part = scip::types::Index::new();
                part.metadata = index.metadata.clone();
                part.external_symbols.clone_from(&index.external_symbols);
                (*krate, part)
            })
            .collect();
        for doc in index.documents {
            let owner = Self::owner(
                plan.crates.iter().map(|c| c.folder.as_str()),
                &doc.relative_path,
            );
            let slot = parts
                .iter()
                .position(|(krate, _)| Some(krate.folder.as_str()) == owner)
                .unwrap_or(0);
            parts[slot].1.documents.push(doc);
        }
        parts
    }

    /// One index from package indexes: their documents in order, external symbols once.
    fn merge(parts: impl Iterator<Item = scip::types::Index>) -> scip::types::Index {
        let mut merged = scip::types::Index::new();
        let mut seen = BTreeSet::new();
        for part in parts {
            if merged.metadata.is_none() {
                merged.metadata = part.metadata;
            }
            merged.documents.extend(part.documents);
            for symbol in part.external_symbols {
                if seen.insert(symbol.symbol.clone()) {
                    merged.external_symbols.push(symbol);
                }
            }
        }
        if merged.metadata.is_none() {
            merged.metadata = Some(scip::types::Metadata::new()).into();
        }
        merged
    }

    /// One rust-analyzer run that indexes exactly the packages `members`.
    fn index_members(
        workspace_root: &Path,
        program: &Path,
        members: &[&CrateKey],
    ) -> Result<scip::types::Index, String> {
        let root = workspace_root
            .canonicalize()
            .map_err(|err| format!("cannot resolve {}: {err}", workspace_root.display()))?;
        let sysroot = Self::rustc(&root, &["--print", "sysroot"])?;
        let host = Self::rustc(&root, &["-vV"])?;
        let host = host
            .lines()
            .find_map(|line| line.strip_prefix("host: "))
            .ok_or("`rustc -vV` names no host")?;
        let meta = Self::metadata(&root, Some(host))?;
        let folder = ProjectFolder::create()?;
        let names: BTreeSet<&str> = members.iter().map(|c| c.name.as_str()).collect();
        let mut project = ProjectJson {
            root: &root,
            project: &folder.project,
            links: BTreeSet::new(),
        };
        let json = project.build(&meta, &names, &sysroot);
        folder.link(&root, &project.links)?;
        let body = serde_json::to_vec_pretty(&json).map_err(|err| err.to_string())?;
        std::fs::write(folder.project.join("rust-project.json"), body)
            .map_err(|err| format!("cannot write rust-project.json: {err}"))?;
        let config = ConfigFile::create()?;
        let output = folder.base.join("index.scip");
        IndexCacheHelpers::run_rust_analyzer(
            NoBuild::rust_analyzer_project_argv(program, &folder.project, config.path())?,
            workspace_root,
            &output,
        )?;
        IndexCacheHelpers::decode(&output)
    }

    /// `cargo metadata` in `root` with the [`NoBuild`] environment: with the dependencies
    /// of platform `host` (as rust-analyzer loads them, so no `windows-sys` on macOS), else
    /// workspace packages only.
    fn metadata(root: &Path, host: Option<&str>) -> Result<Value, String> {
        let mut argv = ["cargo", "metadata", "--format-version", "1"]
            .map(String::from)
            .to_vec();
        match host {
            Some(host) => argv.extend(["--filter-platform".to_string(), host.to_string()]),
            None => argv.push("--no-deps".to_string()),
        }
        let stdout = Self::run(&argv, root)?;
        serde_json::from_slice(&stdout)
            .map_err(|err| format!("`cargo metadata` output is not JSON: {err}"))
    }

    /// `rustc <args>` of the repo's toolchain, trimmed.
    fn rustc(root: &Path, args: &[&str]) -> Result<String, String> {
        let mut argv = vec!["rustc".to_string()];
        argv.extend(args.iter().map(|a| (*a).to_string()));
        let stdout = Self::run(&argv, root)?;
        Ok(String::from_utf8_lossy(&stdout).trim().to_string())
    }

    fn run(argv: &[String], cwd: &Path) -> Result<Vec<u8>, String> {
        let shown = argv.join(" ");
        let output = ProcessHelpers::run_blocking(ProcessRequest {
            argv,
            cwd,
            stdin: None,
            env: &NoBuild::env(),
            timeout: CARGO_TIMEOUT,
            max_stream_bytes: METADATA_LIMIT,
        })
        .map_err(|err| format!("`{shown}`: {err}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let tail: Vec<&str> = stderr.lines().rev().take(3).collect();
            let tail: Vec<&str> = tail.into_iter().rev().collect();
            return Err(format!("`{shown}` failed: {}", tail.join(" | ")));
        }
        if output.stdout.len() >= METADATA_LIMIT {
            return Err(format!("`{shown}`: output too long"));
        }
        Ok(output.stdout)
    }

    /// Removes per-package indexes (and their `.surface` files) beyond the two most recently
    /// used of each package (the current ones are touched on every use), and stale temp
    /// files.
    pub(super) fn prune(cache_root: &Path) {
        let Ok(read) = std::fs::read_dir(cache_root.join(CRATES_DIR)) else {
            return;
        };
        let now = SystemTime::now();
        for dir in read.flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
            let mut kept: Vec<(SystemTime, PathBuf)> = Vec::new();
            for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                let path = entry.path();
                let modified = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                if path.extension().is_some_and(|ext| ext == "scip") {
                    kept.push((modified, path));
                } else if path.extension().is_some_and(|ext| ext == "surface") {
                    if !path.with_extension("scip").is_file() {
                        let _ = std::fs::remove_file(path);
                    }
                } else if now.duration_since(modified).unwrap_or_default() > STALE_TMP {
                    let _ = std::fs::remove_file(path);
                }
            }
            kept.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
            for (_, path) in kept.into_iter().skip(2) {
                let _ = std::fs::remove_file(&path);
                let _ = std::fs::remove_file(path.with_extension("surface"));
            }
        }
    }
}

/// A temp folder: `project/` holds `rust-project.json` and symlinks to the repo's entries,
/// the index is written beside it. Removed on drop (the links, never what they point to).
struct ProjectFolder {
    base: PathBuf,
    project: PathBuf,
}

impl ProjectFolder {
    fn create() -> Result<Self, String> {
        let base = std::env::temp_dir().join(format!(
            "connor-rust-project-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&base);
        let project = base.join("project");
        std::fs::create_dir_all(&project)
            .map_err(|err| format!("cannot create {}: {err}", project.display()))?;
        Ok(Self { base, project })
    }

    /// Links each repo entry in `links`; `.` links every top-level entry but [`UNLINKED`].
    fn link(&self, root: &Path, links: &BTreeSet<String>) -> Result<(), String> {
        let mut names: BTreeSet<String> = links.iter().filter(|l| *l != ".").cloned().collect();
        if links.contains(".") {
            let read = std::fs::read_dir(root)
                .map_err(|err| format!("cannot read {}: {err}", root.display()))?;
            for entry in read.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if !UNLINKED.contains(&name.as_str()) {
                    names.insert(name);
                }
            }
        }
        for name in names {
            Self::symlink(&root.join(&name), &self.project.join(&name))
                .map_err(|err| format!("cannot link {name}: {err}"))?;
        }
        Ok(())
    }

    #[cfg(unix)]
    fn symlink(target: &Path, link: &Path) -> std::io::Result<()> {
        std::os::unix::fs::symlink(target, link)
    }

    #[cfg(not(unix))]
    fn symlink(_target: &Path, _link: &Path) -> std::io::Result<()> {
        Err(std::io::Error::other("symlinks need Unix"))
    }
}

impl Drop for ProjectFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

/// A `rust-project.json` that matches rust-analyzer's own model of the Cargo workspace:
/// one crate per library of every package, plus the other targets of local packages, with
/// the resolved features, `test` for local packages, and dev-dependencies for them.
struct ProjectJson<'a> {
    /// The repo, canonical.
    root: &'a Path,
    /// The project folder that stands for `root`.
    project: &'a Path,
    /// Top-level repo entries the project's paths go through (`.` for the root itself).
    links: BTreeSet<String>,
}

impl ProjectJson<'_> {
    fn build(&mut self, meta: &Value, members: &BTreeSet<&str>, sysroot: &str) -> Value {
        let nodes: BTreeMap<&str, &Value> =
            RustCrates::array(meta.get("resolve").unwrap_or(&Value::Null), "nodes")
                .filter_map(|n| Some((n.get("id")?.as_str()?, n)))
                .collect();
        let packages: Vec<&Value> = RustCrates::array(meta, "packages").collect();
        let mut crates: Vec<Value> = Vec::new();
        // Package id -> (index of its library crate, its extern name).
        let mut libs: BTreeMap<&str, (usize, String)> = BTreeMap::new();
        for pkg in &packages {
            let Some(id) = pkg.get("id").and_then(Value::as_str) else {
                continue;
            };
            let lib = RustCrates::array(pkg, "targets").find(|t| Self::is_lib(t));
            if let Some(target) = lib {
                let name = Self::str(target, "name").replace('-', "_");
                libs.insert(id, (crates.len(), name));
                let member = self.is_member(pkg, members);
                crates.push(self.krate(pkg, target, nodes.get(id).copied(), member));
            }
        }
        let deps_of = |id: &str, dev: bool, build: bool| -> Vec<Value> {
            let node = nodes.get(id).copied().unwrap_or(&Value::Null);
            RustCrates::array(node, "deps")
                .filter(|dep| {
                    RustCrates::array(dep, "dep_kinds").any(|kind| {
                        match kind.get("kind").and_then(Value::as_str) {
                            None => !build,
                            Some("dev") => dev,
                            Some("build") => build,
                            Some(_) => false,
                        }
                    })
                })
                .filter_map(|dep| {
                    let (index, _) = libs.get(dep.get("pkg")?.as_str()?)?;
                    Some(json!({ "crate": index, "name": Self::str(dep, "name") }))
                })
                .collect()
        };
        for pkg in &packages {
            let Some(id) = pkg.get("id").and_then(Value::as_str) else {
                continue;
            };
            let local = pkg.get("source").is_none_or(Value::is_null);
            if let Some((index, _)) = libs.get(id) {
                crates[*index]["deps"] = Value::Array(deps_of(id, local, false));
            }
            if !local {
                continue;
            }
            let member = self.is_member(pkg, members);
            for target in RustCrates::array(pkg, "targets").filter(|t| !Self::is_lib(t)) {
                let build = Self::has_kind(target, "custom-build");
                let mut deps = deps_of(id, !build, build);
                if let (Some((index, name)), false) = (libs.get(id), build) {
                    deps.push(json!({ "crate": index, "name": name }));
                }
                let mut krate = self.krate(pkg, target, nodes.get(id).copied(), member);
                krate["deps"] = Value::Array(deps);
                crates.push(krate);
            }
        }
        json!({
            "sysroot": sysroot,
            "sysroot_src": format!("{sysroot}/lib/rustlib/src/rust/library"),
            "crates": crates,
        })
    }

    fn is_lib(target: &Value) -> bool {
        LIB_KINDS.iter().any(|kind| Self::has_kind(target, kind))
    }

    fn has_kind(target: &Value, kind: &str) -> bool {
        RustCrates::array(target, "kind").any(|k| k.as_str() == Some(kind))
    }

    fn str<'v>(value: &'v Value, field: &str) -> &'v str {
        value.get(field).and_then(Value::as_str).unwrap_or_default()
    }

    /// A package inside the repo whose name is in `members`.
    fn is_member(&self, pkg: &Value, members: &BTreeSet<&str>) -> bool {
        members.contains(Self::str(pkg, "name"))
            && Path::new(Self::str(pkg, "manifest_path"))
                .parent()
                .and_then(|dir| dir.canonicalize().ok())
                .is_some_and(|dir| dir.starts_with(self.root))
    }

    fn krate(&mut self, pkg: &Value, target: &Value, node: Option<&Value>, member: bool) -> Value {
        let local = pkg.get("source").is_none_or(Value::is_null);
        let mut cfg = vec!["debug_assertions".to_string(), "miri".to_string()];
        if let Some(node) = node {
            cfg.extend(
                RustCrates::array(node, "features")
                    .filter_map(Value::as_str)
                    .map(|f| format!("feature=\"{f}\"")),
            );
        }
        if local {
            cfg.push("test".to_string());
        }
        let manifest_dir = Path::new(Self::str(pkg, "manifest_path"))
            .parent()
            .unwrap_or(Path::new("."))
            .to_path_buf();
        let edition = target
            .get("edition")
            .and_then(Value::as_str)
            .unwrap_or_else(|| Self::str(pkg, "edition"));
        let src = Path::new(Self::str(target, "src_path"));
        json!({
            "display_name": Self::str(pkg, "name"),
            "version": Self::str(pkg, "version"),
            "root_module": self.map(src, local, true),
            "edition": edition,
            "deps": [],
            "cfg": cfg,
            "is_workspace_member": member,
            "is_proc_macro": Self::has_kind(target, "proc-macro"),
            "source": {
                "include_dirs": [self.map(&manifest_dir, local, true)],
                "exclude_dirs": [self.map(&manifest_dir.join("target"), local, false)],
            },
            "env": {
                "CARGO_PKG_NAME": Self::str(pkg, "name"),
                "CARGO_PKG_VERSION": Self::str(pkg, "version"),
                "CARGO_CRATE_NAME": Self::str(target, "name").replace('-', "_"),
                "CARGO_MANIFEST_DIR": manifest_dir,
            },
        })
    }

    /// A local path inside the repo, as seen through the project folder; any other path as
    /// it is. With `link`, records the top-level entry to link.
    fn map(&mut self, path: &Path, local: bool, link: bool) -> PathBuf {
        if !local {
            return path.to_path_buf();
        }
        // `target` may not exist yet: resolve its folder and keep its name.
        let resolved = path.canonicalize().ok().or_else(|| {
            let parent = path.parent()?.canonicalize().ok()?;
            Some(parent.join(path.file_name()?))
        });
        let Some(rel) = resolved
            .as_deref()
            .and_then(|p| p.strip_prefix(self.root).ok())
        else {
            return path.to_path_buf();
        };
        let first = rel.components().next().map_or_else(
            || ".".to_string(),
            |c| c.as_os_str().to_string_lossy().to_string(),
        );
        if link {
            self.links.insert(first);
        }
        self.project.join(rel)
    }
}

#[cfg(test)]
#[path = "rust_crates_test.rs"]
mod tests;
