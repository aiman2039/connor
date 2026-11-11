mod background;
mod bun;
mod cache;
mod cached;
mod descriptor;
mod langs;
mod no_build;
mod routes;
mod rust_analyzer;
mod rust_crates;
#[cfg(test)]
pub(crate) mod rust_crates_fixture;
mod rust_surface;
mod sources;
mod test_modules;
mod tools;
mod watch;
mod worktree;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use background::IndexShared;
pub use background::LiveIndexStatus;
pub use bun::{CLAUDE_AGENT_ACP_BUN, CODEX_ACP_BUN, SCIP_PYTHON_BUN, ToolPlace};
pub use cache::IndexStatus;
use cache::{IndexCacheHelpers, IndexError, IndexPlan};
pub use cached::CachedGraph;
pub use descriptor::SymbolPath;
use langs::LangIndexers;
pub use langs::SCIP_GO;
pub(crate) use no_build::NoBuild;
pub use routes::{RouteDef, RouteHelpers};
pub use rust_analyzer::{RUST_ANALYZER, RustAnalyzer, RustAnalyzerProgram};
use serde::Serialize;
use sources::SourceHelpers;
use test_modules::TestModules;
pub use tools::{
    BunInstaller, Bundled, FetchOutcome, FetchPolicy, IndexLanguage, IndexSkip, IndexerNeed,
    PinnedFetch, SCIP_TYPESCRIPT_PACKAGE, ScipTools, ToolInstaller,
};

use crate::error::BackendError;
use crate::scope::{GraphScanHelpers, ScopeHelpers};

/// SCIP indexer version, pinned in `apps/frontend/package.json`. Bump only after a spike re-check.
pub const SCIP_TYPESCRIPT_VERSION: &str = "0.4.0";

/// SCIP kinds that name something you can call.
const CALLABLE_KINDS: &[&str] = &[
    "Function",
    "Method",
    "StaticMethod",
    "TraitMethod",
    "AbstractMethod",
    "Constructor",
    "Getter",
    "Setter",
];

/// SCIP kinds that name a type, so a reference to one carries data across an edge.
pub const TYPE_KINDS: &[&str] = &[
    "Struct",
    "Enum",
    "Trait",
    "TypeAlias",
    "Interface",
    "Class",
    "Union",
    "Type",
];

/// SCIP kinds that name a value defined once and read elsewhere, with the noun used in
/// messages. rust-analyzer reports `const` items and associated consts as `Constant`,
/// `static` items as `StaticVariable`, and enum variants as `EnumMember`.
/// scip-typescript sets no kinds, so these never match TypeScript symbols.
pub const VALUE_KINDS: &[(&str, &str)] = &[
    ("Constant", "constant"),
    ("StaticVariable", "static"),
    ("EnumMember", "enum variant"),
];

#[derive(Clone, Debug)]
pub struct ScipSymbol {
    /// SCIP symbol string.
    pub symbol: String,
    /// Stable Connor node id. Built from the symbol string, so it survives line moves.
    pub id: String,
    /// Workspace-relative file path.
    pub file: String,
    /// 1-based definition line.
    pub line: u32,
    pub name: String,
    pub signature: String,
    pub kind: String,
    pub callable: bool,
    /// Defined in test code (`#[cfg(test)]`, `#[test]`, a test file).
    pub test: bool,
}

/// One cross-symbol reference from SCIP.
#[derive(Clone, Debug)]
pub struct ScipRef {
    /// Enclosing function of the reference, when one contains it.
    pub from_id: Option<String>,
    pub to_id: String,
    pub from_file: String,
    pub to_file: String,
    /// 1-based line of the reference in the caller file.
    pub line: u32,
    pub callee_name: String,
    pub callee_signature: String,
    pub callee_kind: String,
    pub callee_callable: bool,
    /// The reference is in test code.
    pub from_test: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ScipGraph {
    /// Fingerprint of the indexed sources: one hash over every index key.
    pub fingerprint: String,
    /// How each index was obtained (cache hit or indexer run), in build order.
    pub index: Vec<IndexStatus>,
    pub symbols: Vec<ScipSymbol>,
    pub refs: Vec<ScipRef>,
    /// Indexer problems that did not stop the build (for example a missing TS indexer).
    pub warnings: Vec<String>,
    /// Indexes that were not built because their indexer is not installed (also in
    /// `warnings`): the code they cover is not in the graph.
    pub not_indexed: Vec<MissingIndex>,
    /// References to symbols defined outside the workspace (crates, the standard library,
    /// npm packages other than the indexed project's own), one per file, package, path and
    /// test flag; in test code one per function too (the smallest function, closure or
    /// arrow function that holds it).
    pub externals: Vec<ExternalRef>,
    /// Non-test references to third-party symbols from inside a function: one per function,
    /// package and path, at its first line. Transitive effects read them (#687).
    pub external_calls: Vec<ExternalCall>,
}

/// How to get a missing indexer, one command per line (#633).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MissingFix {
    /// Commands that install it, one of them is enough. Empty when skipped.
    pub install: Vec<String>,
    /// Connor can fetch a pinned copy (`--fetch-tools`).
    pub fetchable: bool,
    /// Skipped on purpose (`--skip-index`), not missing.
    pub skipped: bool,
    /// One more line of advice, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// An index that was not built because its indexer is not installed or skipped (#633).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingIndex {
    /// `rust`, `ts <project>`, `python <project>` or `go <module>`.
    pub indexer: String,
    /// What is missing, on one line.
    pub reason: String,
    pub fix: MissingFix,
    /// Workspace-relative folders that hold code only this index would cover, sorted.
    pub folders: Vec<String>,
}

/// A reference to a symbol the index does not define: third-party code.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ExternalRef {
    pub from_file: String,
    /// The package manager of the SCIP symbol (`cargo`, `npm`, `python`, `gomod`).
    pub manager: String,
    /// The package name (`serde`, `std`, `@xyflow/react`, `requests`). For `gomod`, the
    /// module path, or the package path for the Go standard library (`net/http`).
    pub package: String,
    /// The symbol's path inside the package, outermost first (`["fs", "read_to_string"]`).
    pub path: Vec<String>,
    /// The reference is in test code.
    pub from_test: bool,
    /// 1-based line of the first such reference in `from_file` (in test code: in its
    /// function).
    pub line: u32,
}

/// A non-test reference to a third-party symbol from inside one function.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ExternalCall {
    /// Node id of the enclosing function.
    pub from_id: String,
    pub manager: String,
    pub package: String,
    pub path: Vec<String>,
    pub from_file: String,
    /// 1-based line of the first such reference in the function.
    pub line: u32,
}

impl ExternalRef {
    /// `(manager, package)` of a global SCIP symbol: `rust-analyzer cargo serde 1.0.0 …`.
    pub fn package_of(symbol: &str) -> Option<(&str, &str)> {
        let mut parts = symbol.splitn(5, ' ');
        let _scheme = parts.next()?;
        let manager = parts.next()?;
        let package = parts.next()?;
        (!manager.is_empty() && !package.is_empty() && package != ".").then_some((manager, package))
    }
}

impl ScipGraph {
    /// Function-to-function calls only.
    pub fn calls(&self) -> impl Iterator<Item = &ScipRef> {
        self.refs
            .iter()
            .filter(|r| r.callee_callable && r.from_id.as_ref().is_some_and(|f| f != &r.to_id))
    }
}

/// Finds the function that holds a reference: the smallest function span that contains
/// it, matched by name to the callable symbol defined on the span's first line.
struct Callers<'a> {
    def_at: &'a BTreeMap<(String, u32), Vec<String>>,
    info: &'a BTreeMap<String, SymbolInfo>,
    callable_of: &'a BTreeMap<String, bool>,
    symbol_ids: &'a BTreeMap<String, String>,
}

impl Callers<'_> {
    fn of(&self, spans: &FileSpans, file: &str, line: u32) -> Option<String> {
        let span = spans
            .fns
            .iter()
            .filter(|s| s.start <= line && line <= s.end)
            .min_by_key(|s| s.end - s.start)?;
        self.def_at
            .get(&(file.to_string(), span.start))?
            .iter()
            .find_map(|sym| {
                let display = self.info.get(sym).map(|i| i.display.as_str());
                let named = display == Some(span.name.as_str())
                    || ScipHelpers::name_from_symbol(sym) == span.name;
                (named && self.callable_of.get(sym) == Some(&true))
                    .then(|| self.symbol_ids.get(sym).cloned())
                    .flatten()
            })
    }
}

struct FnSpan {
    name: String,
    start: u32,
    end: u32,
}

/// Function bodies and test code of one source file, from tree-sitter.
#[derive(Default)]
struct FileSpans {
    fns: Vec<FnSpan>,
    /// Line ranges of `#[cfg(test)]` and `#[test]` items.
    tests: Vec<(u32, u32)>,
    /// The whole file is test code (by its path, or declared as `#[cfg(test)] mod x;`).
    all_test: bool,
    /// Line ranges of every function, closure and arrow function, named or not.
    scopes: Vec<(u32, u32)>,
}

impl FileSpans {
    fn is_test(&self, line: u32) -> bool {
        self.all_test || self.tests.iter().any(|(s, e)| *s <= line && line <= *e)
    }

    /// The first line of the smallest function that holds `line`, else `line`: test code
    /// keeps one external reference per function (a vitest `it` callback included), so
    /// the evidence check can tell which test uses a package.
    fn scope_of(&self, line: u32) -> u32 {
        self.scopes
            .iter()
            .filter(|(s, e)| *s <= line && line <= *e)
            .min_by_key(|(s, e)| e - s)
            .map_or(line, |(s, _)| *s)
    }
}

#[derive(Clone, Default)]
struct SymbolInfo {
    display: String,
    signature: String,
    kind: String,
}

/// Owns the parsed SCIP graph for the current sources. One build runs at a time.
/// With a watcher ([`ScipIndex::watch`], server only) indexes rebuild in the background
/// and a load during a rebuild returns the last good graph.
pub struct ScipIndex {
    run_indexers: bool,
    shared: Arc<IndexShared>,
}

impl Default for ScipIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl ScipIndex {
    #[must_use]
    pub fn new() -> Self {
        Self {
            run_indexers: true,
            shared: Arc::default(),
        }
    }

    /// An index that never runs external indexers. Every load reports SCIP as unavailable.
    #[must_use]
    pub fn without_indexers() -> Self {
        Self {
            run_indexers: false,
            shared: Arc::default(),
        }
    }

    /// Returns the graph for the current sources. Builds indexes when the sources changed.
    /// When a watcher runs and a graph exists, returns that graph at once (maybe stale)
    /// and lets the watcher rebuild. Blocking: call from `spawn_blocking`.
    pub fn load(&self, workspace_root: &Path) -> Result<Arc<ScipGraph>, BackendError> {
        if !self.run_indexers {
            return Err(BackendError::Provider {
                reason: "SCIP indexers are disabled".to_string(),
            });
        }
        let plans = IndexCacheHelpers::plan(workspace_root);
        let fingerprint = IndexCacheHelpers::fingerprint(&plans);
        if let Some(graph) = self.shared.usable(&plans, &fingerprint) {
            return Ok(graph);
        }
        let _build = self.shared.build_guard();
        if let Some(graph) = self.shared.usable(&plans, &fingerprint) {
            return Ok(graph);
        }
        let graph = Arc::new(ScipHelpers::build_graph(
            workspace_root,
            &plans,
            &fingerprint,
        )?);
        self.shared.store(&plans, Arc::clone(&graph));
        Ok(graph)
    }

    /// True when `statuses` (from a loaded graph) still match the sources on disk: the
    /// index reflects the code as it is now.
    pub fn is_current(workspace_root: &Path, statuses: &[IndexStatus]) -> bool {
        let plans = IndexCacheHelpers::plan(workspace_root);
        plans.len() == statuses.len()
            && plans.iter().all(|p| {
                statuses
                    .iter()
                    .any(|s| s.indexer == p.label && s.key == p.key)
            })
    }

    /// Each index of the last loaded graph, how it was obtained, and whether it is stale,
    /// rebuilding or failed its last rebuild. Indexes not built yet come last. Never waits
    /// for a build.
    pub fn status(&self) -> Vec<LiveIndexStatus> {
        self.shared.status()
    }

    /// Adds the stale, rebuilding and last-error state to statuses from a loaded graph.
    pub fn annotate(&self, statuses: Vec<IndexStatus>) -> Vec<LiveIndexStatus> {
        self.shared.annotate(statuses)
    }

    /// Raised each time a new graph replaces the last good one (a rescan or a load
    /// that rebuilt). Callers that derive data from the graph key on it.
    pub fn generation(&self) -> u64 {
        self.shared.generation()
    }

    /// Swaps in an empty graph, as a finished rescan does.
    #[cfg(test)]
    pub(crate) fn publish_for_test(&self) {
        self.shared.install(Arc::default());
    }

    /// True while a watcher rebuilds this index in the background.
    pub fn watching(&self) -> bool {
        self.shared.watching()
    }
}

pub struct ScipHelpers;

impl ScipHelpers {
    fn build_graph(
        workspace_root: &Path,
        plans: &[IndexPlan],
        fingerprint: &str,
    ) -> Result<ScipGraph, BackendError> {
        let mut merged = ScipGraph {
            fingerprint: fingerprint.to_string(),
            ..ScipGraph::default()
        };
        let mut errors = Vec::new();
        let mut failed = false;
        let mut sources = None;
        for plan in plans {
            match IndexCacheHelpers::load(workspace_root, plan) {
                Ok((index, status)) => {
                    let part = Self::graph_from_index(workspace_root, &index, &plan.prefix);
                    merged.symbols.extend(part.symbols);
                    merged.refs.extend(part.refs);
                    merged.externals.extend(part.externals);
                    merged.external_calls.extend(part.external_calls);
                    merged.index.push(status);
                }
                Err(IndexError {
                    reason,
                    missing: Some(fix),
                }) => {
                    let sources =
                        sources.get_or_insert_with(|| SourceHelpers::list(workspace_root));
                    merged.not_indexed.push(MissingIndex {
                        indexer: plan.label.clone(),
                        reason: reason.clone(),
                        fix,
                        folders: SourceHelpers::code_folders(sources, &plan.kind),
                    });
                    errors.push(reason);
                }
                Err(err) => {
                    failed = true;
                    errors.push(err.reason);
                }
            }
        }
        // Nothing to index (no Cargo workspace, no frontend) is an empty graph, not an
        // error; nor is an indexer that is not installed (the graph says what it misses).
        if merged.symbols.is_empty() && failed {
            return Err(BackendError::Provider {
                reason: format!("no SCIP symbols produced: {}", errors.join("; ")),
            });
        }
        IndexCacheHelpers::prune(workspace_root, plans);
        merged.warnings = errors;
        merged.symbols.sort_by(|a, b| a.id.cmp(&b.id));
        merged.symbols.dedup_by(|a, b| a.id == b.id);
        let key = |r: &ScipRef| {
            (
                r.from_file.clone(),
                r.line,
                r.from_id.clone(),
                r.to_id.clone(),
            )
        };
        merged.refs.sort_by_key(key);
        merged.refs.dedup_by(|a, b| key(a) == key(b));
        merged.externals.sort();
        merged.external_calls.sort();
        merged.external_calls.dedup();
        Ok(merged)
    }

    /// TypeScript projects: folders with both `tsconfig.json` and `package.json`, outermost
    /// only (a nested project is part of its parent's index). Repo-relative, `.` for the root.
    fn ts_projects(workspace_root: &Path) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for folder in ScopeHelpers::walk_folders(workspace_root).unwrap_or_default() {
            let dir = workspace_root.join(&folder);
            let nested = out
                .iter()
                .any(|p| p == "." || folder.starts_with(&format!("{p}/")));
            if !nested && dir.join("tsconfig.json").is_file() && dir.join("package.json").is_file()
            {
                out.push(folder);
            }
        }
        out
    }

    /// `scip-typescript` for a project: its own `node_modules/.bin`, a parent's up to the
    /// repo root (hoisted workspaces), `PATH`, then the copy Connor fetched into
    /// `~/.connor/tools` (fetched now only under [`FetchPolicy::Always`]). The fetched
    /// copy needs the project's `node_modules`: without it imports do not resolve, and
    /// the reason says to install them (#627).
    fn ts_indexer(workspace_root: &Path, project: &Path) -> Option<PathBuf> {
        Self::ts_indexer_with(workspace_root, project, ScipTools::global(), &BunInstaller)
    }

    fn ts_indexer_with(
        workspace_root: &Path,
        project: &Path,
        tools: Option<&ScipTools>,
        installer: &dyn ToolInstaller,
    ) -> Option<PathBuf> {
        Self::bundled_ts_indexer(workspace_root, project)
            .or_else(|| Self::repo_or_path_indexer(workspace_root, project))
            .or_else(|| {
                Self::has_modules(workspace_root, project)
                    .then(|| tools?.indexer(installer))
                    .flatten()
            })
    }

    /// The `scip-typescript` shipped with connor (#811), for a project with its
    /// `node_modules` (without them imports do not resolve).
    pub(super) fn bundled_ts_indexer(workspace_root: &Path, project: &Path) -> Option<PathBuf> {
        Self::has_modules(workspace_root, project)
            .then(|| tools::Bundled::program(&bun::SCIP_TYPESCRIPT_BUN))
            .flatten()
    }

    fn has_modules(workspace_root: &Path, project: &Path) -> bool {
        project.strip_prefix(workspace_root).is_ok_and(|rel| {
            let rel = ScopeHelpers::normalize_rel_folder(&rel.to_string_lossy());
            worktree::WorktreeIndexHelpers::has_modules(workspace_root, &rel)
        })
    }

    /// `scip-typescript` in the repo's `node_modules/.bin` (the project's, then a
    /// parent's) or on `PATH`.
    fn repo_or_path_indexer(workspace_root: &Path, project: &Path) -> Option<PathBuf> {
        const BIN: &str = "node_modules/.bin/scip-typescript";
        let local = project
            .ancestors()
            .take_while(|dir| dir.starts_with(workspace_root))
            .map(|dir| dir.join(BIN))
            .find(|bin| bin.is_file());
        local.or_else(|| which::which("scip-typescript").ok())
    }

    /// Symbols and cross-symbol references of one decoded index.
    fn graph_from_index(
        workspace_root: &Path,
        index: &scip::types::Index,
        prefix: &str,
    ) -> ScipGraph {
        let mut info: BTreeMap<String, SymbolInfo> = BTreeMap::new();
        let symbol_info = |sym: &scip::types::SymbolInformation| SymbolInfo {
            display: sym.display_name.clone(),
            signature: sym.signature_documentation.text.clone(),
            kind: format!("{:?}", sym.kind),
        };
        for doc in &index.documents {
            for sym in &doc.symbols {
                info.insert(sym.symbol.clone(), symbol_info(sym));
            }
        }
        for sym in &index.external_symbols {
            info.entry(sym.symbol.clone())
                .or_insert_with(|| symbol_info(sym));
        }

        // Definitions: symbol -> (file, 1-based line).
        let mut defs: BTreeMap<String, (String, u32)> = BTreeMap::new();
        for doc in &index.documents {
            let file = Self::join_prefix(prefix, &doc.relative_path);
            for occ in &doc.occurrences {
                if occ.symbol_roles & 1 != 0
                    && !occ.symbol.starts_with("local ")
                    && let Some(line) = occ.range.first()
                {
                    defs.entry(occ.symbol.clone())
                        .or_insert((file.clone(), (*line as u32) + 1));
                }
            }
        }

        let mut graph = ScipGraph::default();
        let mut symbol_ids: BTreeMap<String, String> = BTreeMap::new();
        let mut callable_of: BTreeMap<String, bool> = BTreeMap::new();
        // (file, line) -> symbols defined there, for caller lookup.
        let mut def_at: BTreeMap<(String, u32), Vec<String>> = BTreeMap::new();
        // Function body and test spans per file, from tree-sitter.
        let mut spans_cache: BTreeMap<String, FileSpans> = BTreeMap::new();
        for (symbol, (file, line)) in &defs {
            let SymbolInfo {
                display,
                signature,
                kind,
            } = info.get(symbol).cloned().unwrap_or_default();
            let name = if display.is_empty() {
                Self::name_from_symbol(symbol)
            } else {
                display
            };
            let signature = if signature.is_empty() {
                Self::source_line(workspace_root, file, *line)
            } else {
                signature
            };
            let callable = Self::is_callable(symbol, &kind, &signature);
            let id = format!(
                "{}::{name}#{}",
                GraphScanHelpers::slug_for(file),
                &ScopeHelpers::sha256_hex(symbol)[..8]
            );
            symbol_ids.insert(symbol.clone(), id.clone());
            callable_of.insert(symbol.clone(), callable);
            def_at
                .entry((file.clone(), *line))
                .or_default()
                .push(symbol.clone());
            let test = spans_cache
                .entry(file.clone())
                .or_insert_with(|| Self::file_spans(workspace_root, file))
                .is_test(*line);
            graph.symbols.push(ScipSymbol {
                symbol: symbol.clone(),
                id,
                file: file.clone(),
                line: *line,
                name,
                signature,
                kind,
                callable,
                test,
            });
        }

        // External symbol -> (manager, package, path), parsed once per symbol. The project's
        // own package is not third-party: scip-typescript names some local types with it,
        // and a scip-python or scip-go index may name files it did not index.
        let own: Vec<(&str, String)> = [
            ("npm", Self::own_npm_package(workspace_root, prefix)),
            (
                "python",
                LangIndexers::own_package(workspace_root, prefix, "python"),
            ),
            (
                "gomod",
                LangIndexers::own_package(workspace_root, prefix, "gomod"),
            ),
        ]
        .into_iter()
        .filter_map(|(manager, name)| Some((manager, name?)))
        .collect();
        type Package = Option<(String, String, Vec<String>)>;
        let mut external_of: BTreeMap<&str, Package> = BTreeMap::new();
        // (file, manager, package, path, test, scope in test code) -> first line.
        type ExternalKey = (String, String, String, Vec<String>, bool, u32);
        let mut externals: BTreeMap<ExternalKey, u32> = BTreeMap::new();
        type CallKey = (String, String, String, Vec<String>);
        let mut calls: BTreeMap<CallKey, (String, u32)> = BTreeMap::new();
        let callers = Callers {
            def_at: &def_at,
            info: &info,
            callable_of: &callable_of,
            symbol_ids: &symbol_ids,
        };
        for doc in &index.documents {
            let file = Self::join_prefix(prefix, &doc.relative_path);
            for occ in &doc.occurrences {
                if occ.symbol_roles & 1 != 0 || occ.symbol.starts_with("local ") {
                    continue;
                }
                if !defs.contains_key(&occ.symbol) {
                    let package = external_of
                        .entry(occ.symbol.as_str())
                        .or_insert_with(|| {
                            let (manager, package) =
                                ExternalRef::package_of(&occ.symbol).filter(|&(m, p)| {
                                    !own.iter().any(|(om, on)| *om == m && on == p)
                                })?;
                            let path = SymbolPath::parse(&occ.symbol)
                                .map(|p| p.segments)
                                .unwrap_or_default();
                            let package = if manager == "gomod" {
                                LangIndexers::go_package(package, &occ.symbol)
                            } else {
                                package.to_string()
                            };
                            Some((manager.to_string(), package, path))
                        })
                        .clone();
                    if let (Some((manager, package, path)), Some(line0)) =
                        (package, occ.range.first())
                    {
                        let line = (*line0 as u32) + 1;
                        let spans = spans_cache
                            .entry(file.clone())
                            .or_insert_with(|| Self::file_spans(workspace_root, &file));
                        let from_test = spans.is_test(line);
                        if !from_test && let Some(from_id) = callers.of(spans, &file, line) {
                            calls
                                .entry((from_id, manager.clone(), package.clone(), path.clone()))
                                .and_modify(|(_, first): &mut (String, u32)| {
                                    *first = (*first).min(line);
                                })
                                .or_insert((file.clone(), line));
                        }
                        let scope = if from_test { spans.scope_of(line) } else { 0 };
                        externals
                            .entry((file.clone(), manager, package, path, from_test, scope))
                            .and_modify(|first: &mut u32| *first = (*first).min(line))
                            .or_insert(line);
                    }
                    continue;
                }
                let (Some((to_file, _)), Some(to_id), Some(line0)) = (
                    defs.get(&occ.symbol),
                    symbol_ids.get(&occ.symbol),
                    occ.range.first(),
                ) else {
                    continue;
                };
                let line = (*line0 as u32) + 1;
                let callee = info.get(&occ.symbol).cloned().unwrap_or_default();
                let spans = spans_cache
                    .entry(file.clone())
                    .or_insert_with(|| Self::file_spans(workspace_root, &file));
                let from_test = spans.is_test(line);
                let from_id = callers.of(spans, &file, line);
                if from_id.is_none() && file == *to_file {
                    continue;
                }
                graph.refs.push(ScipRef {
                    from_id,
                    to_id: to_id.clone(),
                    from_file: file.clone(),
                    to_file: to_file.clone(),
                    line,
                    callee_name: if callee.display.is_empty() {
                        Self::name_from_symbol(&occ.symbol)
                    } else {
                        callee.display
                    },
                    callee_signature: callee.signature,
                    callee_kind: callee.kind,
                    callee_callable: callable_of.get(&occ.symbol) == Some(&true),
                    from_test,
                });
            }
        }
        graph.externals = externals
            .into_iter()
            .map(
                |((from_file, manager, package, path, from_test, _), line)| ExternalRef {
                    from_file,
                    manager,
                    package,
                    path,
                    from_test,
                    line,
                },
            )
            .collect();
        graph.external_calls = calls
            .into_iter()
            .map(
                |((from_id, manager, package, path), (from_file, line))| ExternalCall {
                    from_id,
                    manager,
                    package,
                    path,
                    from_file,
                    line,
                },
            )
            .collect();
        graph
    }

    /// Uses the SCIP kind when the indexer sets one. scip-typescript leaves kinds unset,
    /// so fall back to the method descriptor (`name().`) or an arrow-function signature.
    fn is_callable(symbol: &str, kind: &str, signature: &str) -> bool {
        if CALLABLE_KINDS.contains(&kind) {
            return true;
        }
        kind == "UnspecifiedKind" && (symbol.ends_with(").") || signature.contains("=>"))
    }

    /// The `name` in the `package.json` of an indexed project folder.
    fn own_npm_package(workspace_root: &Path, prefix: &str) -> Option<String> {
        let text =
            std::fs::read_to_string(workspace_root.join(prefix).join("package.json")).ok()?;
        let value: serde_json::Value = serde_json::from_str(&text).ok()?;
        value.get("name")?.as_str().map(str::to_string)
    }

    fn join_prefix(prefix: &str, rel: &str) -> String {
        let rel = rel.replace('\\', "/");
        if prefix.is_empty() {
            rel
        } else {
            format!("{prefix}/{rel}")
        }
    }

    fn name_from_symbol(symbol: &str) -> String {
        let tail = symbol.rsplit('/').next().unwrap_or(symbol);
        tail.trim_end_matches(['#', '.', ')', '('])
            .rsplit(['#', '/', '.'])
            .next()
            .unwrap_or(tail)
            .trim_matches('`')
            .to_string()
    }

    pub fn source_line(workspace_root: &Path, file: &str, line: u32) -> String {
        let Ok(text) = std::fs::read_to_string(workspace_root.join(file)) else {
            return String::new();
        };
        text.lines()
            .nth((line.saturating_sub(1)) as usize)
            .map(|l| l.trim().trim_end_matches('{').trim().to_string())
            .unwrap_or_default()
    }

    fn file_spans(workspace_root: &Path, file: &str) -> FileSpans {
        let mut out = FileSpans {
            all_test: Self::is_test_path(file) || TestModules::is_test_module(workspace_root, file),
            ..FileSpans::default()
        };
        let path = workspace_root.join(file);
        let Ok(source) = std::fs::read_to_string(&path) else {
            return out;
        };
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let mut parser = tree_sitter::Parser::new();
        let language: tree_sitter::Language = match ext {
            "rs" => tree_sitter_rust::LANGUAGE.into(),
            "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" => {
                tree_sitter_typescript::LANGUAGE_TSX.into()
            }
            "py" | "pyi" => tree_sitter_python::LANGUAGE.into(),
            "go" => tree_sitter_go::LANGUAGE.into(),
            _ => return out,
        };
        if parser.set_language(&language).is_err() {
            return out;
        }
        let Some(tree) = parser.parse(&source, None) else {
            return out;
        };
        Self::walk_spans(tree.root_node(), &source, &mut out);
        out.fns.sort_by_key(|s| s.start);
        out
    }

    /// True when all of `file` (repo-relative) is test code: by its path, or because a
    /// parent module declares it as `#[cfg(test)] mod x;`.
    pub fn is_test_file(workspace_root: &Path, file: &str) -> bool {
        Self::is_test_path(file) || TestModules::is_test_module(workspace_root, file)
    }

    /// A file that holds only test code, by its path.
    fn is_test_path(file: &str) -> bool {
        let name = file.rsplit('/').next().unwrap_or(file);
        let in_test_dir = file
            .split('/')
            .rev()
            .skip(1)
            .any(|seg| matches!(seg, "tests" | "test" | "__tests__"));
        in_test_dir
            || matches!(name, "tests.rs" | "test.rs")
            || name.ends_with("_test.rs")
            || name.ends_with("_tests.rs")
            || name.ends_with("_test.go")
            || (name.ends_with(".py") && (name.starts_with("test_") || name.ends_with("_test.py")))
            || name == "conftest.py"
            || [".test.", ".spec."].iter().any(|m| name.contains(m))
    }

    /// True for `#[test]`, `#[tokio::test]`, `#[cfg(test)]` and `#[cfg(all(test, …))]`.
    pub fn is_test_attribute(text: &str) -> bool {
        let inner = text.trim_start_matches("#[").trim_start();
        inner.starts_with("cfg(test)")
            || inner.starts_with("cfg(all(test")
            || inner.starts_with("test")
            || inner.contains("::test")
    }

    fn walk_spans(node: tree_sitter::Node<'_>, source: &str, out: &mut FileSpans) {
        let text = |n: tree_sitter::Node<'_>| n.utf8_text(source.as_bytes()).ok();
        let is_fn_value = |n: tree_sitter::Node<'_>| {
            matches!(
                n.kind(),
                "arrow_function" | "function_expression" | "function"
            )
        };
        let name = match node.kind() {
            // Rust, TypeScript and Go functions, TypeScript and Go methods, Python `def`.
            "function_item"
            | "function_declaration"
            | "method_definition"
            | "method_declaration"
            | "function_definition" => node.child_by_field_name("name").and_then(text),
            // `const f = () => ...` and `{ f: () => ... }` are named by their binding.
            "variable_declarator" => node
                .child_by_field_name("value")
                .filter(|v| is_fn_value(*v))
                .and(node.child_by_field_name("name"))
                .and_then(text),
            "pair" => node
                .child_by_field_name("value")
                .filter(|v| is_fn_value(*v))
                .and(node.child_by_field_name("key"))
                .and_then(text),
            _ => None,
        };
        if matches!(
            node.kind(),
            "function_item"
                | "closure_expression"
                | "arrow_function"
                | "function_expression"
                | "function"
                | "function_declaration"
                | "method_definition"
                | "method_declaration"
                | "function_definition"
                | "func_literal"
                | "lambda"
        ) {
            out.scopes.push((
                node.start_position().row as u32 + 1,
                node.end_position().row as u32 + 1,
            ));
        }
        if let Some(name) = name {
            out.fns.push(FnSpan {
                name: name.to_string(),
                start: node.start_position().row as u32 + 1,
                end: node.end_position().row as u32 + 1,
            });
        }
        let mut cursor = node.walk();
        // Test attributes are siblings of the item they mark.
        let mut marked = false;
        for child in node.children(&mut cursor) {
            if child.kind() == "attribute_item" {
                marked |= text(child).is_some_and(Self::is_test_attribute);
            } else if child.is_named() {
                if marked {
                    out.tests.push((
                        child.start_position().row as u32 + 1,
                        child.end_position().row as u32 + 1,
                    ));
                }
                marked = false;
            }
            Self::walk_spans(child, source, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_code_is_found_by_path_and_by_attribute() {
        for file in [
            "a/src/tests.rs",
            "a/tests/it.rs",
            "web/src/x.test.ts",
            "web/__tests__/y.tsx",
            "a/src/foo_test.rs",
            "web/src/x.spec.tsx",
            "svc/pkg/handler_test.go",
            "py/app/test_views.py",
            "py/app/views_test.py",
            "py/conftest.py",
        ] {
            assert!(ScipHelpers::is_test_path(file), "{file}");
        }
        for file in [
            "a/src/lib.rs",
            "a/src/contest.rs",
            "web/src/latest.ts",
            "svc/latest.go",
            "py/app/contest.py",
        ] {
            assert!(!ScipHelpers::is_test_path(file), "{file}");
        }
        for attr in [
            "#[test]",
            "#[tokio::test]",
            "#[cfg(test)]",
            "#[cfg(all(test, unix))]",
        ] {
            assert!(ScipHelpers::is_test_attribute(attr), "{attr}");
        }
        for attr in ["#[derive(Clone)]", "#[cfg(any(test, unix))]"] {
            assert!(!ScipHelpers::is_test_attribute(attr), "{attr}");
        }
        let dir = crate::scope::TestRepo::new("scip-spans");
        std::fs::write(
            dir.join("lib.rs"),
            "fn real() {}\n#[test]\nfn one() {}\n#[cfg(test)]\nmod tests {\n    fn two() {}\n}\nfn other() {}\n",
        )
        .unwrap();
        let spans = ScipHelpers::file_spans(&dir, "lib.rs");
        assert!(!spans.is_test(1), "real");
        assert!(spans.is_test(3), "one");
        assert!(spans.is_test(6), "two");
        assert!(!spans.is_test(8), "other");
    }

    #[test]
    fn finds_outermost_ts_projects_and_hoisted_indexers() {
        let dir = crate::scope::TestRepo::new("scip-ts");
        for (path, body) in [
            ("web/package.json", "{}"),
            ("web/tsconfig.json", "{}"),
            ("web/nested/package.json", "{}"),
            ("web/nested/tsconfig.json", "{}"),
            ("packages/ui/package.json", "{}"),
            ("packages/ui/tsconfig.json", "{}"),
            ("packages/js-only/package.json", "{}"),
            ("node_modules/.bin/scip-typescript", ""),
        ] {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        }
        assert_eq!(ScipHelpers::ts_projects(&dir), ["packages/ui", "web"]);
        assert_eq!(
            ScipHelpers::ts_indexer(&dir, &dir.join("packages/ui")),
            Some(dir.join("node_modules/.bin/scip-typescript")),
            "hoisted to the repo root"
        );
        std::fs::create_dir_all(dir.join("web/node_modules/.bin")).unwrap();
        std::fs::write(dir.join("web/node_modules/.bin/scip-typescript"), "").unwrap();
        assert_eq!(
            ScipHelpers::ts_indexer(&dir, &dir.join("web")),
            Some(dir.join("web/node_modules/.bin/scip-typescript")),
            "the project's own first"
        );
    }

    #[test]
    fn the_fetched_indexer_comes_after_the_repo_and_path() {
        let dir = crate::scope::TestRepo::new("scip-tools-order");
        let home = crate::scope::TestRepo::new("scip-tools-home");
        for path in ["web/package.json", "web/tsconfig.json"] {
            std::fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
            std::fs::write(dir.join(path), "{}").unwrap();
        }
        // `Ask` never fetches, so the real installer is never called.
        let tools = ScipTools::new(&home, FetchPolicy::Ask);
        let fetched = tools.dir().join("node_modules/.bin/scip-typescript");
        std::fs::create_dir_all(fetched.parent().unwrap()).unwrap();
        std::fs::write(&fetched, "").unwrap();
        let find =
            || ScipHelpers::ts_indexer_with(&dir, &dir.join("web"), Some(&tools), &BunInstaller);
        let on_path = which::which("scip-typescript").ok();
        assert_eq!(
            find(),
            on_path,
            "no node_modules: the fetched copy is not used"
        );
        std::fs::create_dir_all(dir.join("web/node_modules")).unwrap();
        assert_eq!(find(), on_path.clone().or(Some(fetched)), "after PATH");
        std::fs::create_dir_all(dir.join("node_modules/.bin")).unwrap();
        std::fs::write(dir.join("node_modules/.bin/scip-typescript"), "").unwrap();
        assert_eq!(
            find(),
            Some(dir.join("node_modules/.bin/scip-typescript")),
            "the repo's own first"
        );
        assert_eq!(
            ScipHelpers::ts_indexer_with(&dir, &dir.join("web"), None, &BunInstaller),
            Some(dir.join("node_modules/.bin/scip-typescript"))
        );
    }

    /// A hand-written index of one document, as scip-python or scip-go would write it
    /// (neither indexer is needed): `(line, symbol, definition)` occurrences.
    fn one_document(path: &str, occurrences: &[(i32, &str, bool)]) -> scip::types::Index {
        scip::types::Index {
            documents: vec![scip::types::Document {
                relative_path: path.to_string(),
                occurrences: occurrences
                    .iter()
                    .map(|(line, symbol, def)| scip::types::Occurrence {
                        range: vec![*line, 4, 8],
                        symbol: (*symbol).to_string(),
                        symbol_roles: i32::from(*def),
                        ..Default::default()
                    })
                    .collect(),
                // Both indexers list what a document defines, kind unset.
                symbols: occurrences
                    .iter()
                    .filter(|(_, _, def)| *def)
                    .map(|(_, symbol, _)| scip::types::SymbolInformation {
                        symbol: (*symbol).to_string(),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn callers(graph: &ScipGraph) -> Vec<(String, u32, String)> {
        let name = |id: &str| {
            graph
                .symbols
                .iter()
                .find(|s| s.id == id)
                .map(|s| s.name.clone())
                .unwrap_or_default()
        };
        graph
            .refs
            .iter()
            .map(|r| {
                (
                    r.from_id.as_deref().map(name).unwrap_or_default(),
                    r.line,
                    name(&r.to_id),
                )
            })
            .collect()
    }

    #[test]
    fn python_references_have_callers_and_pypi_packages() {
        let dir = crate::scope::TestRepo::new("scip-python-graph");
        std::fs::create_dir_all(dir.join("svc/app")).unwrap();
        std::fs::write(
            dir.join("svc/pyproject.toml"),
            "[project]\nname = \"svc\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("svc/app/views.py"),
            "import requests\n\ndef helper():\n    return 1\n\nclass View:\n    @staticmethod\n    def get(self):\n        requests.get(\"x\")\n        return helper()\n\nhelper()\n",
        )
        .unwrap();
        let helper = "scip-python python svc 0.1 `app.views`/helper().";
        let get = "scip-python python svc 0.1 `app.views`/View#get().";
        let index = one_document(
            "app/views.py",
            &[
                (
                    0,
                    "scip-python python requests 2.31.0 requests/__init__:",
                    false,
                ),
                (2, helper, true),
                (7, get, true),
                (
                    8,
                    "scip-python python requests 2.31.0 `requests.api`/get().",
                    false,
                ),
                (
                    8,
                    "scip-python python svc 0.1 `app.other`/missing().",
                    false,
                ),
                (9, helper, false),
                (11, helper, false),
                (
                    11,
                    "scip-python python python-stdlib 3.11 builtins/print().",
                    false,
                ),
            ],
        );
        let graph = ScipHelpers::graph_from_index(&dir, &index, "svc");
        assert_eq!(
            callers(&graph),
            [("get".to_string(), 10, "helper".to_string())],
            "a module-level call in the same file has no caller and is left out"
        );
        let packages: Vec<(&str, &str, u32)> = graph
            .externals
            .iter()
            .map(|e| (e.manager.as_str(), e.package.as_str(), e.line))
            .collect();
        assert_eq!(
            packages,
            [
                ("python", "python-stdlib", 12),
                ("python", "requests", 1),
                ("python", "requests", 9),
            ],
            "the project's own package is local code"
        );
    }

    #[test]
    fn go_references_have_callers_and_module_packages() {
        let dir = crate::scope::TestRepo::new("scip-go-graph");
        std::fs::write(dir.join("go.mod"), "module example.com/m\n\ngo 1.22\n").unwrap();
        std::fs::write(
            dir.join("main.go"),
            "package main\n\nimport \"net/http\"\n\ntype S struct{}\n\nfunc (s *S) Serve() {\n\thelper()\n\thttp.Get(\"x\")\n}\n\nfunc helper() {}\n\nfunc main() {\n\terrors.New(\"x\")\n}\n",
        )
        .unwrap();
        let serve = "scip-go gomod example.com/m 0.1 `example.com/m`/S#Serve().";
        let helper = "scip-go gomod example.com/m 0.1 `example.com/m`/helper().";
        let index = one_document(
            "main.go",
            &[
                (6, serve, true),
                (7, helper, false),
                (
                    8,
                    "scip-go gomod github.com/golang/go/src go1.22 `net/http`/Get().",
                    false,
                ),
                (11, helper, true),
                (
                    14,
                    "scip-go gomod github.com/pkg/errors v0.9.1 `github.com/pkg/errors`/New().",
                    false,
                ),
                (
                    14,
                    "scip-go gomod example.com/m 0.1 `example.com/m/gen`/Made().",
                    false,
                ),
            ],
        );
        let graph = ScipHelpers::graph_from_index(&dir, &index, "");
        assert_eq!(
            callers(&graph),
            [("Serve".to_string(), 8, "helper".to_string())]
        );
        let packages: Vec<(&str, &str)> = graph
            .externals
            .iter()
            .map(|e| (e.manager.as_str(), e.package.as_str()))
            .collect();
        assert_eq!(
            packages,
            [("gomod", "github.com/pkg/errors"), ("gomod", "net/http")],
            "the module's own symbols are local code"
        );
    }

    #[test]
    fn the_own_npm_package_is_not_external() {
        let dir = crate::scope::TestRepo::new("scip-own-package");
        std::fs::create_dir_all(dir.join("web/src")).unwrap();
        std::fs::write(dir.join("web/package.json"), r#"{"name": "@me/web"}"#).unwrap();
        std::fs::write(dir.join("web/src/a.ts"), "x\n").unwrap();
        let occurrence = |symbol: &str| scip::types::Occurrence {
            range: vec![0, 0, 1],
            symbol: symbol.to_string(),
            ..Default::default()
        };
        let index = scip::types::Index {
            documents: vec![scip::types::Document {
                relative_path: "src/a.ts".to_string(),
                occurrences: vec![
                    occurrence("scip-typescript npm @me/web 1.0.0 src/`a.ts`/Props#"),
                    occurrence("scip-typescript npm react 18.0.0 `index.d.ts`/useState()."),
                ],
                ..Default::default()
            }],
            ..Default::default()
        };
        let graph = ScipHelpers::graph_from_index(&dir, &index, "web");
        let packages: Vec<&str> = graph.externals.iter().map(|e| e.package.as_str()).collect();
        assert_eq!(
            packages,
            ["react"],
            "the project's own package is local code"
        );
    }
}
