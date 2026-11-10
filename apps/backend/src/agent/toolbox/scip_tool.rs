//! The `scip_query` tool: where a symbol is defined, who calls it, what it calls, and where
//! it is used, from the code index (SCIP) of the thread's own checkout.
//!
//! It reads only. By default it uses the index that is already on disk and never runs an
//! indexer, so plan mode lets it through; `refresh: true` builds a current index first
//! (indexers run), which plan mode refuses, as it refuses `connor_check`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use serde_json::{Value, json};

use crate::llm::ToolSpec;
use crate::scip::{ScipGraph, ScipHelpers, ScipIndex, ScipRef, ScipSymbol, SymbolPath};
use crate::scope::{META_FILE, ScopeHelpers};

pub(in crate::agent) const SCIP_TOOL: &str = "scip_query";
const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 200;
/// Names offered when no symbol matches.
const MAX_SIMILAR: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QueryKind {
    Definitions,
    Callers,
    Callees,
    References,
}

/// One parsed `scip_query` call.
#[derive(Debug)]
struct Query {
    kind: QueryKind,
    /// `name` or `Type::name`.
    symbol: String,
    /// Keep only definitions in this repo-relative file or folder.
    path: Option<String>,
    /// Keep only uses that cross a component boundary.
    cross_component: bool,
    limit: usize,
}

/// Where a query runs: the checkout and the thread's scope (its results come first).
struct Place<'a> {
    root: &'a Path,
    scope: &'a str,
}

pub(in crate::agent) struct ScipToolHelpers;

impl ScipToolHelpers {
    pub(in crate::agent) fn spec() -> ToolSpec {
        ToolSpec {
            name: SCIP_TOOL.to_string(),
            description: "Query the code index (SCIP) instead of searching text: `definitions` of a symbol, its `callers`, its `callees`, or all `references` to it, each with file:line and the component that owns the file. Name the symbol as `name` or `Type::name`. It reads the index that is already on disk and says when that index is older than the sources; `refresh: true` builds a current one first (can take a minute; not in plan mode).".to_string(),
            input_schema: json!({ "type": "object", "properties": {
                "query": { "type": "string", "enum": ["definitions", "callers", "callees", "references"] },
                "symbol": { "type": "string", "description": "`name` or `Type::name`, case-sensitive" },
                "path": { "type": "string", "description": "Only symbols defined in this repo-relative file or folder" },
                "cross_component": { "type": "boolean", "description": "Only callers, callees or references in another component than the symbol" },
                "limit": { "type": "integer", "description": "Lines returned, default 50, at most 200" },
                "refresh": { "type": "boolean", "description": "Build a current index first (runs the indexers)" } },
                "required": ["query", "symbol"], "additionalProperties": false }),
        }
    }

    /// True when the call asks for a fresh index: indexers run, so plan mode refuses it.
    pub(in crate::agent) fn refreshes(input: &Value) -> bool {
        input.get("refresh").and_then(Value::as_bool) == Some(true)
    }

    /// Loads the index on a blocking thread and renders the answer for the model.
    pub(in crate::agent) async fn run(
        workspace_root: &Path,
        scope: &str,
        input: &Value,
    ) -> Result<String, String> {
        let query = Self::parse(input)?;
        let refresh = Self::refreshes(input);
        let root = workspace_root.to_path_buf();
        let scope = scope.to_string();
        tokio::task::spawn_blocking(move || {
            let place = Place {
                root: &root,
                scope: &scope,
            };
            if refresh {
                let graph = ScipIndex::new()
                    .load(&root)
                    .map_err(|err| format!("the index could not be built: {err}"))?;
                let notes = graph
                    .not_indexed
                    .iter()
                    .map(|m| format!("[not indexed: {}: {}]", m.indexer, m.reason))
                    .collect();
                return Ok(Self::answer(&place, &graph, &query, notes));
            }
            let cached = ScipIndex::cached(&root);
            if cached.is_empty() {
                return Err(format!(
                    "no code index on disk yet. Call `{SCIP_TOOL}` with `refresh: true` to build it (it runs the indexers, so not in plan mode)."
                ));
            }
            let mut notes = Vec::new();
            if !cached.stale.is_empty() {
                notes.push(format!(
                    "[the index of {} is older than the sources: later edits are not in it; `refresh: true` builds a current one]",
                    cached.stale.join(", ")
                ));
            }
            if !cached.missing.is_empty() {
                notes.push(format!(
                    "[no index on disk for {}: that code is not in the answer]",
                    cached.missing.join(", ")
                ));
            }
            Ok(Self::answer(&place, &cached.graph, &query, notes))
        })
        .await
        .map_err(|err| format!("the query stopped early: {err}"))?
    }

    fn parse(input: &Value) -> Result<Query, String> {
        let text = |key: &str| input.get(key).and_then(Value::as_str).map(str::trim);
        let kind = match text("query") {
            Some("definitions") => QueryKind::Definitions,
            Some("callers") => QueryKind::Callers,
            Some("callees") => QueryKind::Callees,
            Some("references") => QueryKind::References,
            _ => {
                return Err(
                    "`query` must be one of definitions, callers, callees, references".to_string(),
                );
            }
        };
        let symbol = text("symbol").unwrap_or_default().replace('.', "::");
        if symbol.is_empty() {
            return Err("missing string argument `symbol`".to_string());
        }
        let path = text("path")
            .map(ScopeHelpers::normalize_rel_folder)
            .filter(|p| p != ".");
        Ok(Query {
            kind,
            symbol,
            path,
            cross_component: input.get("cross_component").and_then(Value::as_bool) == Some(true),
            limit: input
                .get("limit")
                .and_then(Value::as_u64)
                .map_or(DEFAULT_LIMIT, |n| (n as usize).clamp(1, MAX_LIMIT)),
        })
    }

    /// The answer text: notes about the index, then the result lines.
    fn answer(place: &Place<'_>, graph: &ScipGraph, query: &Query, notes: Vec<String>) -> String {
        let mut out = String::new();
        for note in notes {
            let _ = writeln!(out, "{note}");
        }
        let mut found: Vec<&ScipSymbol> = graph
            .symbols
            .iter()
            .filter(|sym| Self::names(sym, &query.symbol))
            .filter(|sym| {
                query
                    .path
                    .as_deref()
                    .is_none_or(|p| Self::under(&sym.file, p))
            })
            .collect();
        if found.is_empty() {
            out.push_str(&Self::not_found(graph, query));
            return out;
        }
        found.sort_by_key(|sym| {
            (
                !Self::under(&sym.file, place.scope),
                sym.test,
                sym.file.clone(),
                sym.line,
            )
        });
        let mut owners = Owners {
            root: place.root,
            known: BTreeMap::new(),
        };
        let lines = match query.kind {
            QueryKind::Definitions => found
                .iter()
                .map(|sym| Self::definition(sym, &mut owners))
                .collect(),
            QueryKind::Callers => Self::callers(graph, &found, query, &mut owners),
            QueryKind::Callees => Self::callees(graph, &found, query, &mut owners),
            QueryKind::References => Self::references(place, graph, &found, query, &mut owners),
        };
        let what = match query.kind {
            QueryKind::Definitions => "definition(s) of",
            QueryKind::Callers => "caller(s) of",
            QueryKind::Callees => "callee(s) of",
            QueryKind::References => "reference(s) to",
        };
        let across = if query.cross_component && query.kind != QueryKind::Definitions {
            " from another component"
        } else {
            ""
        };
        let _ = writeln!(out, "{} {what} `{}`{across}", lines.len(), query.symbol);
        if query.kind != QueryKind::Definitions && found.len() > 1 {
            let _ = writeln!(
                out,
                "[`{}` names {} symbols, all are counted; write `Type::name` or set `path` to pick one]",
                query.symbol,
                found.len()
            );
        }
        for line in lines.iter().take(query.limit) {
            let _ = writeln!(out, "{line}");
        }
        if lines.len() > query.limit {
            let _ = writeln!(
                out,
                "… and {} more (raise `limit` or set `path`)",
                lines.len() - query.limit
            );
        }
        out
    }

    /// True when `wanted` (`name` or `Type::name`) names `sym`.
    fn names(sym: &ScipSymbol, wanted: &str) -> bool {
        if !wanted.contains("::") && sym.name == wanted {
            return true;
        }
        SymbolPath::parse(&sym.symbol).is_some_and(|path| path.ends_with(wanted))
    }

    /// True when `file` is `folder` or inside it (`.` holds every file).
    fn under(file: &str, folder: &str) -> bool {
        let folder = ScopeHelpers::normalize_rel_folder(folder);
        folder == "." || file == folder || file.starts_with(&format!("{folder}/"))
    }

    fn not_found(graph: &ScipGraph, query: &Query) -> String {
        let needle = query
            .symbol
            .rsplit("::")
            .next()
            .unwrap_or_default()
            .to_lowercase();
        let mut similar: Vec<&str> = graph
            .symbols
            .iter()
            .filter(|sym| sym.name.to_lowercase().contains(&needle))
            .map(|sym| sym.name.as_str())
            .collect();
        similar.sort_unstable();
        similar.dedup();
        similar.truncate(MAX_SIMILAR);
        let place = query
            .path
            .as_ref()
            .map(|p| format!(" under `{p}`"))
            .unwrap_or_default();
        let hint = if similar.is_empty() {
            String::new()
        } else {
            format!(" Similar names: {}.", similar.join(", "))
        };
        format!(
            "no symbol `{}`{place} in the index (names are case-sensitive).{hint}\n",
            query.symbol
        )
    }

    fn definition(sym: &ScipSymbol, owners: &mut Owners<'_>) -> String {
        let test = if sym.test { " (test)" } else { "" };
        format!(
            "{}:{}  {}  {}  [{}]{test}",
            sym.file,
            sym.line,
            sym.kind,
            sym.signature.lines().next().unwrap_or(&sym.name).trim(),
            owners.of(&sym.file)
        )
    }

    /// References to any of `found`, in file and line order.
    fn refs_to<'g>(
        graph: &'g ScipGraph,
        found: &[&ScipSymbol],
        query: &Query,
        owners: &mut Owners<'_>,
    ) -> Vec<&'g ScipRef> {
        let mut refs: Vec<&ScipRef> = graph
            .refs
            .iter()
            .filter(|r| found.iter().any(|sym| sym.id == r.to_id))
            .filter(|r| !query.cross_component || owners.crosses(r))
            .collect();
        refs.sort_by_key(|r| (r.from_file.clone(), r.line));
        refs
    }

    /// One line per calling function, with the lines of its calls.
    fn callers(
        graph: &ScipGraph,
        found: &[&ScipSymbol],
        query: &Query,
        owners: &mut Owners<'_>,
    ) -> Vec<String> {
        // (file, caller id) -> call lines.
        let mut sites: BTreeMap<(&str, Option<&str>), Vec<u32>> = BTreeMap::new();
        for r in Self::refs_to(graph, found, query, owners) {
            sites
                .entry((r.from_file.as_str(), r.from_id.as_deref()))
                .or_default()
                .push(r.line);
        }
        sites
            .into_iter()
            .map(|((file, from), lines)| {
                let caller = from
                    .and_then(|id| graph.symbols.iter().find(|sym| sym.id == id))
                    .map_or("(outside a function)", |sym| sym.name.as_str());
                let lines: Vec<String> = lines.iter().map(u32::to_string).collect();
                format!(
                    "{file}:{}  in {caller}  [{}]",
                    lines.join(","),
                    owners.of(file)
                )
            })
            .collect()
    }

    /// One line per function that any of `found` calls.
    fn callees(
        graph: &ScipGraph,
        found: &[&ScipSymbol],
        query: &Query,
        owners: &mut Owners<'_>,
    ) -> Vec<String> {
        let mut seen: BTreeMap<&str, String> = BTreeMap::new();
        for r in graph.calls() {
            let from = r.from_id.as_deref();
            if !found.iter().any(|sym| Some(sym.id.as_str()) == from)
                || (query.cross_component && !owners.crosses(r))
            {
                continue;
            }
            let line = graph
                .symbols
                .iter()
                .find(|sym| sym.id == r.to_id)
                .map_or(0, |sym| sym.line);
            seen.entry(r.to_id.as_str()).or_insert_with(|| {
                format!(
                    "{}:{line}  {}  called at {}:{}  [{}]",
                    r.to_file,
                    r.callee_signature
                        .lines()
                        .next()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(&r.callee_name)
                        .trim(),
                    r.from_file,
                    r.line,
                    owners.of(&r.to_file)
                )
            });
        }
        let mut lines: Vec<String> = seen.into_values().collect();
        lines.sort();
        lines
    }

    /// One line per use, with the source line, after a count per component.
    fn references(
        place: &Place<'_>,
        graph: &ScipGraph,
        found: &[&ScipSymbol],
        query: &Query,
        owners: &mut Owners<'_>,
    ) -> Vec<String> {
        Self::refs_to(graph, found, query, owners)
            .into_iter()
            .map(|r| {
                let test = if r.from_test { " (test)" } else { "" };
                format!(
                    "{}:{}  [{}]{test}  {}",
                    r.from_file,
                    r.line,
                    owners.of(&r.from_file),
                    ScipHelpers::source_line(place.root, &r.from_file, r.line)
                )
            })
            .collect()
    }
}

/// The component that owns each file: the deepest folder at or above it with a
/// `.connor.jsonc`, looked up once per folder.
struct Owners<'a> {
    root: &'a Path,
    known: BTreeMap<String, String>,
}

impl Owners<'_> {
    fn of(&mut self, file: &str) -> String {
        let folder = file.rsplit_once('/').map_or(".", |(dir, _)| dir);
        if let Some(owner) = self.known.get(folder) {
            return owner.clone();
        }
        let owner = ScopeHelpers::folder_chain(folder)
            .into_iter()
            .rev()
            .find(|f| self.root.join(f).join(META_FILE).is_file())
            .unwrap_or_else(|| ".".to_string());
        self.known.insert(folder.to_string(), owner.clone());
        owner
    }

    /// True when the reference goes from one component to another.
    fn crosses(&mut self, r: &ScipRef) -> bool {
        self.of(&r.from_file) != self.of(&r.to_file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn symbol(symbol: &str, name: &str, file: &str, line: u32) -> ScipSymbol {
        ScipSymbol {
            symbol: symbol.to_string(),
            id: format!("id:{symbol}"),
            file: file.to_string(),
            line,
            name: name.to_string(),
            signature: format!("fn {name}()"),
            kind: "Function".to_string(),
            callable: true,
            test: false,
        }
    }

    fn call(from: &ScipSymbol, to: &ScipSymbol, line: u32) -> ScipRef {
        ScipRef {
            from_id: Some(from.id.clone()),
            to_id: to.id.clone(),
            from_file: from.file.clone(),
            to_file: to.file.clone(),
            line,
            callee_name: to.name.clone(),
            callee_signature: to.signature.clone(),
            callee_kind: to.kind.clone(),
            callee_callable: true,
            from_test: false,
        }
    }

    /// Components `a` and `b`; `a::main` calls `a::helper` and `b::Store::save`; `b` also
    /// has a free `save`.
    fn fixture() -> (crate::scope::TestRepo, ScipGraph) {
        let dir = crate::scope::TestRepo::new("scip-tool");
        for folder in ["a", "b"] {
            std::fs::create_dir_all(dir.join(folder).join("src")).unwrap();
            std::fs::write(dir.join(folder).join(META_FILE), "{}").unwrap();
        }
        std::fs::write(
            dir.join("a/src/lib.rs"),
            "fn main() {\n    helper();\n    Store::save();\n}\nfn helper() {}\n",
        )
        .unwrap();
        let main = symbol(
            "rust-analyzer cargo a 0.1.0 main().",
            "main",
            "a/src/lib.rs",
            1,
        );
        let helper = symbol(
            "rust-analyzer cargo a 0.1.0 helper().",
            "helper",
            "a/src/lib.rs",
            5,
        );
        let save = symbol(
            "rust-analyzer cargo b 0.1.0 store/impl#[Store]save().",
            "save",
            "b/src/store.rs",
            7,
        );
        let free_save = symbol(
            "rust-analyzer cargo b 0.1.0 save().",
            "save",
            "b/src/lib.rs",
            3,
        );
        let graph = ScipGraph {
            refs: vec![call(&main, &helper, 2), call(&main, &save, 3)],
            symbols: vec![main, helper, save, free_save],
            ..ScipGraph::default()
        };
        (dir, graph)
    }

    fn ask(dir: &Path, graph: &ScipGraph, scope: &str, input: Value) -> String {
        let query = ScipToolHelpers::parse(&input).unwrap();
        let place = Place { root: dir, scope };
        ScipToolHelpers::answer(&place, graph, &query, Vec::new())
    }

    #[test]
    fn definitions_put_the_scope_first_and_take_a_type_or_a_path() {
        let (dir, graph) = fixture();
        let input = json!({ "query": "definitions", "symbol": "save" });
        let all = ask(&dir, &graph, "b", input.clone());
        assert_eq!(
            all,
            "2 definition(s) of `save`\nb/src/lib.rs:3  Function  fn save()  [b]\nb/src/store.rs:7  Function  fn save()  [b]\n"
        );
        for (input, shown) in [
            (
                json!({ "query": "definitions", "symbol": "Store::save" }),
                "Store::save",
            ),
            (
                json!({ "query": "definitions", "symbol": "Store.save" }),
                "Store::save",
            ),
            (
                json!({ "query": "definitions", "symbol": "save", "path": "b/src/store.rs" }),
                "save",
            ),
        ] {
            assert_eq!(
                ask(&dir, &graph, ".", input),
                format!(
                    "1 definition(s) of `{shown}`\nb/src/store.rs:7  Function  fn save()  [b]\n"
                )
            );
        }
    }

    #[test]
    fn callers_callees_and_references_name_the_component() {
        let (dir, graph) = fixture();
        let callers = ask(
            &dir,
            &graph,
            ".",
            json!({ "query": "callers", "symbol": "Store::save" }),
        );
        assert_eq!(
            callers,
            "1 caller(s) of `Store::save`\na/src/lib.rs:3  in main  [a]\n"
        );
        let callees = ask(
            &dir,
            &graph,
            ".",
            json!({ "query": "callees", "symbol": "main" }),
        );
        assert_eq!(
            callees,
            "2 callee(s) of `main`\na/src/lib.rs:5  fn helper()  called at a/src/lib.rs:2  [a]\nb/src/store.rs:7  fn save()  called at a/src/lib.rs:3  [b]\n"
        );
        let across = ask(
            &dir,
            &graph,
            ".",
            json!({ "query": "callees", "symbol": "main", "cross_component": true }),
        );
        assert_eq!(
            across,
            "1 callee(s) of `main` from another component\nb/src/store.rs:7  fn save()  called at a/src/lib.rs:3  [b]\n"
        );
        let refs = ask(
            &dir,
            &graph,
            ".",
            json!({ "query": "references", "symbol": "helper" }),
        );
        assert_eq!(
            refs,
            "1 reference(s) to `helper`\na/src/lib.rs:2  [a]  helper();\n"
        );
        let none = ask(
            &dir,
            &graph,
            ".",
            json!({ "query": "references", "symbol": "helper", "cross_component": true }),
        );
        assert_eq!(none, "0 reference(s) to `helper` from another component\n");
    }

    #[test]
    fn an_unknown_symbol_gets_similar_names_and_the_limit_holds() {
        let (dir, graph) = fixture();
        let missing = ask(
            &dir,
            &graph,
            ".",
            json!({ "query": "definitions", "symbol": "Help" }),
        );
        assert_eq!(
            missing,
            "no symbol `Help` in the index (names are case-sensitive). Similar names: helper.\n"
        );
        let cut = ask(
            &dir,
            &graph,
            ".",
            json!({ "query": "definitions", "symbol": "save", "limit": 1 }),
        );
        assert!(
            cut.ends_with("… and 1 more (raise `limit` or set `path`)\n"),
            "{cut}"
        );
        assert!(ScipToolHelpers::parse(&json!({ "query": "x", "symbol": "a" })).is_err());
        assert!(ScipToolHelpers::parse(&json!({ "query": "callers" })).is_err());
    }

    #[tokio::test]
    async fn without_an_index_on_disk_it_says_how_to_build_one_and_runs_no_indexer() {
        let (dir, _) = fixture();
        std::fs::write(dir.join("Cargo.toml"), "[workspace]\n").unwrap();
        let input = json!({ "query": "definitions", "symbol": "main" });
        let err = ScipToolHelpers::run(&dir, ".", &input).await.unwrap_err();
        assert!(err.contains("no code index on disk"), "{err}");
        // Nothing was built: the cache holds no index file.
        let cache = dir.join(".connor-cache/scip/rust");
        assert!(!cache.exists() || std::fs::read_dir(&cache).unwrap().next().is_none());
        assert!(!ScipToolHelpers::refreshes(&input));
        assert!(ScipToolHelpers::refreshes(&json!({ "refresh": true })));
    }
}
