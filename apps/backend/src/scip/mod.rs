use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};

use protobuf::Message;

use crate::error::BackendError;
use crate::scope::{GraphScanHelpers, ScopeHelpers};

/// SCIP indexer version, pinned in `apps/frontend/package.json`. Bump only after a spike re-check.
pub const SCIP_TYPESCRIPT_VERSION: &str = "0.4.0";

/// Git pathspecs for files that change what the indexers produce.
const INDEXED_PATHSPECS: &[&str] = &[
    "*.rs",
    "*.ts",
    "*.tsx",
    "*.mts",
    "*.cts",
    "*.js",
    "*.jsx",
    "*Cargo.toml",
    "*Cargo.lock",
    "*package.json",
    "*tsconfig.json",
];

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
}

#[derive(Clone, Debug, Default)]
pub struct ScipGraph {
    /// Fingerprint of the indexed sources.
    pub fingerprint: String,
    pub symbols: Vec<ScipSymbol>,
    pub refs: Vec<ScipRef>,
    /// Indexer problems that did not stop the build (for example a missing TS indexer).
    pub warnings: Vec<String>,
}

impl ScipGraph {
    /// Function-to-function calls only.
    pub fn calls(&self) -> impl Iterator<Item = &ScipRef> {
        self.refs
            .iter()
            .filter(|r| r.callee_callable && r.from_id.as_ref().is_some_and(|f| f != &r.to_id))
    }
}

struct FnSpan {
    name: String,
    start: u32,
    end: u32,
}

#[derive(Clone, Default)]
struct SymbolInfo {
    display: String,
    signature: String,
    kind: String,
}

/// Owns the parsed SCIP graph for the current sources. One build runs at a time.
pub struct ScipIndex {
    run_indexers: bool,
    cached: Mutex<Option<Arc<ScipGraph>>>,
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
            cached: Mutex::new(None),
        }
    }

    /// An index that never runs external indexers. Every load reports SCIP as unavailable.
    #[must_use]
    pub fn without_indexers() -> Self {
        Self {
            run_indexers: false,
            cached: Mutex::new(None),
        }
    }

    /// Returns the graph for the current sources. Builds indexes when the sources changed.
    /// Blocking: call from `spawn_blocking`.
    pub fn load(&self, workspace_root: &Path) -> Result<Arc<ScipGraph>, BackendError> {
        if !self.run_indexers {
            return Err(BackendError::Provider {
                reason: "SCIP indexers are disabled".to_string(),
            });
        }
        let fingerprint = ScipHelpers::fingerprint(workspace_root);
        let mut cached = self.cached.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(graph) = cached.as_ref()
            && graph.fingerprint == fingerprint
        {
            return Ok(Arc::clone(graph));
        }
        let graph = Arc::new(ScipHelpers::build_graph(workspace_root, &fingerprint)?);
        *cached = Some(Arc::clone(&graph));
        Ok(graph)
    }
}

pub struct ScipHelpers;

impl ScipHelpers {
    fn build_graph(workspace_root: &Path, fingerprint: &str) -> Result<ScipGraph, BackendError> {
        let dir = Self::cache_root(workspace_root).join(fingerprint);
        let (indexes, mut errors) = Self::ensure_indexes(workspace_root, &dir);
        let mut merged = ScipGraph {
            fingerprint: fingerprint.to_string(),
            ..ScipGraph::default()
        };
        for (path, prefix) in indexes {
            match Self::parse_index(workspace_root, &path, &prefix) {
                Ok(part) => {
                    merged.symbols.extend(part.symbols);
                    merged.refs.extend(part.refs);
                }
                Err(err) => errors.push(err.to_string()),
            }
        }
        // Nothing to index (no Cargo workspace, no frontend) is an empty graph, not an error.
        if merged.symbols.is_empty() && !errors.is_empty() {
            return Err(BackendError::Provider {
                reason: format!("no SCIP symbols produced: {}", errors.join("; ")),
            });
        }
        Self::prune_cache(workspace_root, fingerprint);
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
        Ok(merged)
    }

    fn cache_root(workspace_root: &Path) -> PathBuf {
        workspace_root.join(".connor-cache/scip")
    }

    /// Removes index folders of older source states.
    fn prune_cache(workspace_root: &Path, keep: &str) {
        let Ok(read) = std::fs::read_dir(Self::cache_root(workspace_root)) else {
            return;
        };
        for entry in read.flatten() {
            if entry.file_name().to_string_lossy() != keep && entry.path().is_dir() {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }

    /// Changes whenever an indexed source changes; layout and cache files do not count.
    /// In a git repo: hash of HEAD, the diff of indexed files, and untracked indexed files.
    /// Outside git: hash of every indexed file's path and content.
    fn fingerprint(workspace_root: &Path) -> String {
        let material = Self::git_material(workspace_root)
            .unwrap_or_else(|| Self::file_material(workspace_root));
        ScopeHelpers::sha256_hex(&format!("{SCIP_TYPESCRIPT_VERSION}\n{material}"))[..16]
            .to_string()
    }

    /// `None` when `workspace_root` is not inside a git work tree.
    fn git_material(workspace_root: &Path) -> Option<String> {
        let head = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(workspace_root)
            .output()
            .ok()
            .filter(|o| o.status.success())?;
        let git = |args: &[&str]| {
            Command::new("git")
                .args(args)
                .args(INDEXED_PATHSPECS)
                .current_dir(workspace_root)
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
                .unwrap_or_default()
        };
        let diff = git(&["diff", "HEAD", "--no-ext-diff", "--"]);
        let untracked = git(&["ls-files", "--others", "--exclude-standard", "--"]);
        let mut untracked_files: Vec<&str> = untracked.lines().collect();
        untracked_files.sort_unstable();
        let mut material = format!("{}\n{diff}\n", String::from_utf8_lossy(&head.stdout));
        for file in untracked_files {
            material.push_str(&Self::file_line(workspace_root, file));
        }
        Some(material)
    }

    /// Every indexed file (same set as [`INDEXED_PATHSPECS`]) with its content hash, sorted.
    fn file_material(workspace_root: &Path) -> String {
        let suffixes: Vec<&str> = INDEXED_PATHSPECS
            .iter()
            .map(|p| p.trim_start_matches('*'))
            .collect();
        let mut files = Vec::new();
        for folder in ScopeHelpers::walk_folders(workspace_root).unwrap_or_default() {
            let Ok(entries) = std::fs::read_dir(workspace_root.join(&folder)) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if entry.path().is_file() && suffixes.iter().any(|s| name.ends_with(s)) {
                    files.push(if folder == "." {
                        name
                    } else {
                        format!("{folder}/{name}")
                    });
                }
            }
        }
        files.sort();
        files
            .iter()
            .map(|f| Self::file_line(workspace_root, f))
            .collect()
    }

    fn file_line(workspace_root: &Path, file: &str) -> String {
        let content = std::fs::read(workspace_root.join(file)).unwrap_or_default();
        format!(
            "{file} {}\n",
            ScopeHelpers::sha256_hex(&String::from_utf8_lossy(&content))
        )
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
    /// repo root (hoisted workspaces), then `PATH`.
    fn ts_indexer(workspace_root: &Path, project: &Path) -> Option<PathBuf> {
        const BIN: &str = "node_modules/.bin/scip-typescript";
        let local = project
            .ancestors()
            .take_while(|dir| dir.starts_with(workspace_root))
            .map(|dir| dir.join(BIN))
            .find(|bin| bin.is_file());
        local.or_else(|| {
            std::env::var_os("PATH").and_then(|paths| {
                std::env::split_paths(&paths)
                    .map(|dir| dir.join("scip-typescript"))
                    .find(|bin| bin.is_file())
            })
        })
    }

    /// Returns `(index_path, workspace-relative prefix for its documents)` and indexer errors.
    fn ensure_indexes(workspace_root: &Path, dir: &Path) -> (Vec<(PathBuf, String)>, Vec<String>) {
        let mut out = Vec::new();
        let mut errors = Vec::new();
        if let Err(err) = std::fs::create_dir_all(dir) {
            errors.push(format!("cannot create {}: {err}", dir.display()));
            return (out, errors);
        }

        if workspace_root.join("Cargo.toml").exists() {
            let rust_index = dir.join("index-rust.scip");
            let mut command = Command::new("rust-analyzer");
            command.args(["scip", "."]).current_dir(workspace_root);
            match Self::run_indexer(command, &rust_index) {
                Ok(()) => out.push((rust_index, String::new())),
                Err(err) => errors.push(format!("rust-analyzer scip: {err}")),
            }
        }

        for project in Self::ts_projects(workspace_root) {
            let project_dir = workspace_root.join(&project);
            let Some(bin) = Self::ts_indexer(workspace_root, &project_dir) else {
                errors.push(format!(
                    "scip-typescript not found for `{project}`; run `npm install` there (with \
                     `@sourcegraph/scip-typescript` as a dev dependency) or install it globally"
                ));
                continue;
            };
            let name = if project == "." {
                "root".to_string()
            } else {
                project.replace('/', "__")
            };
            let ts_index = dir.join(format!("index-ts-{name}.scip"));
            let mut command = Command::new(&bin);
            command.arg("index").current_dir(&project_dir);
            let prefix = if project == "." {
                String::new()
            } else {
                project.clone()
            };
            match Self::run_indexer(command, &ts_index) {
                Ok(()) => out.push((ts_index, prefix)),
                Err(err) => errors.push(format!("scip-typescript in `{project}`: {err}")),
            }
        }
        (out, errors)
    }

    /// Runs an indexer into a temp file and renames it on success, so a crash never
    /// leaves a partial index in the cache.
    fn run_indexer(mut command: Command, target: &Path) -> Result<(), String> {
        if target.exists() {
            return Ok(());
        }
        // Unique per process: the server and the CLI may index the same commit at once.
        let tmp = target.with_extension(format!("scip.{}.tmp", std::process::id()));
        let output = command
            .arg("--output")
            .arg(&tmp)
            .output()
            .map_err(|err| err.to_string())?;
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
        std::fs::rename(&tmp, target).map_err(|err| err.to_string())
    }

    fn parse_index(
        workspace_root: &Path,
        path: &Path,
        prefix: &str,
    ) -> Result<ScipGraph, BackendError> {
        let bytes = std::fs::read(path).map_err(|source| BackendError::Io {
            path: path.display().to_string(),
            source,
        })?;
        let index =
            scip::types::Index::parse_from_bytes(&bytes).map_err(|err| BackendError::Provider {
                reason: format!("SCIP parse failed for {}: {err}", path.display()),
            })?;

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
            graph.symbols.push(ScipSymbol {
                symbol: symbol.clone(),
                id,
                file: file.clone(),
                line: *line,
                name,
                signature,
                kind,
                callable,
            });
        }

        // Function body spans per file, from tree-sitter, for caller attribution.
        let mut spans_cache: BTreeMap<String, Vec<FnSpan>> = BTreeMap::new();
        for doc in &index.documents {
            let file = Self::join_prefix(prefix, &doc.relative_path);
            for occ in &doc.occurrences {
                if occ.symbol_roles & 1 != 0 || occ.symbol.starts_with("local ") {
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
                    .or_insert_with(|| Self::fn_spans(workspace_root, &file));
                // Caller = smallest function span that contains the reference,
                // matched to the callable symbol defined on the span's first line by name.
                let from_id = spans
                    .iter()
                    .filter(|s| s.start <= line && line <= s.end)
                    .min_by_key(|s| s.end - s.start)
                    .and_then(|span| {
                        def_at
                            .get(&(file.clone(), span.start))?
                            .iter()
                            .find_map(|sym| {
                                let display = info.get(sym).map(|i| i.display.as_str());
                                let named = display == Some(span.name.as_str())
                                    || Self::name_from_symbol(sym) == span.name;
                                (named && callable_of.get(sym) == Some(&true))
                                    .then(|| symbol_ids.get(sym).cloned())
                                    .flatten()
                            })
                    });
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
                });
            }
        }
        Ok(graph)
    }

    /// Uses the SCIP kind when the indexer sets one. scip-typescript leaves kinds unset,
    /// so fall back to the method descriptor (`name().`) or an arrow-function signature.
    fn is_callable(symbol: &str, kind: &str, signature: &str) -> bool {
        if CALLABLE_KINDS.contains(&kind) {
            return true;
        }
        kind == "UnspecifiedKind" && (symbol.ends_with(").") || signature.contains("=>"))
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

    fn fn_spans(workspace_root: &Path, file: &str) -> Vec<FnSpan> {
        let path = workspace_root.join(file);
        let Ok(source) = std::fs::read_to_string(&path) else {
            return Vec::new();
        };
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let mut parser = tree_sitter::Parser::new();
        let language: tree_sitter::Language = match ext {
            "rs" => tree_sitter_rust::LANGUAGE.into(),
            "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" => {
                tree_sitter_typescript::LANGUAGE_TSX.into()
            }
            _ => return Vec::new(),
        };
        if parser.set_language(&language).is_err() {
            return Vec::new();
        }
        let Some(tree) = parser.parse(&source, None) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        Self::walk_spans(tree.root_node(), &source, &mut out);
        out.sort_by_key(|s| s.start);
        out
    }

    fn walk_spans(node: tree_sitter::Node<'_>, source: &str, out: &mut Vec<FnSpan>) {
        let text = |n: tree_sitter::Node<'_>| n.utf8_text(source.as_bytes()).ok();
        let is_fn_value = |n: tree_sitter::Node<'_>| {
            matches!(
                n.kind(),
                "arrow_function" | "function_expression" | "function"
            )
        };
        let name = match node.kind() {
            "function_item" | "function_declaration" | "method_definition" => {
                node.child_by_field_name("name").and_then(text)
            }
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
        if let Some(name) = name {
            out.push(FnSpan {
                name: name.to_string(),
                start: node.start_position().row as u32 + 1,
                end: node.end_position().row as u32 + 1,
            });
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            Self::walk_spans(child, source, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_outermost_ts_projects_and_hoisted_indexers() {
        let dir = std::env::temp_dir().join(format!("connor-scip-ts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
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
    fn fingerprint_without_git_follows_file_contents() {
        let dir = std::env::temp_dir().join(format!("connor-scip-nogit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
        std::fs::write(dir.join("notes.md"), "not indexed").unwrap();
        let first = ScipHelpers::fingerprint(&dir);
        assert_eq!(
            first,
            ScipHelpers::fingerprint(&dir),
            "stable without changes"
        );
        std::fs::write(dir.join("notes.md"), "still not indexed").unwrap();
        assert_eq!(
            first,
            ScipHelpers::fingerprint(&dir),
            "non-indexed files do not count"
        );
        std::fs::write(dir.join("src/lib.rs"), "pub fn b() {}\n").unwrap();
        assert_ne!(
            first,
            ScipHelpers::fingerprint(&dir),
            "an edit rebuilds the index"
        );
    }
}
