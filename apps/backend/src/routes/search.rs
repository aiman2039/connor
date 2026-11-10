//! `GET /api/search?query=`: chart search over the repo's folders, files and SCIP symbols.
//! Components are ranked in the browser from the components graph it already has.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use serde::{Deserialize, Serialize};

use super::{RouteHelpers, SharedState};
use crate::agent::{FileQuery, FileSearch};
use crate::error::BackendError;
use crate::scip::{ScipSymbol, TYPE_KINDS, VALUE_KINDS};

/// Folders returned at most.
const FOLDER_LIMIT: usize = 20;
/// Files returned at most.
const FILE_LIMIT: usize = 30;
/// Symbols returned at most.
const SYMBOL_LIMIT: usize = 30;

#[derive(Deserialize)]
pub struct SearchQuery {
    #[serde(default)]
    pub query: String,
}

/// One symbol definition.
#[derive(Debug, Serialize, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SymbolHit {
    pub name: String,
    /// SCIP kind (`Function`, `Struct`, …); `UnspecifiedKind` for TypeScript.
    pub kind: String,
    /// Repo-relative file.
    pub file: String,
    /// 1-based definition line.
    pub line: u32,
}

#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "RepoSearch"))]
#[serde(rename_all = "camelCase")]
pub struct SearchResponse {
    /// Repo-relative folders, best first.
    pub folders: Vec<String>,
    /// Repo-relative files, best first.
    pub files: Vec<String>,
    /// Symbol definitions, best first.
    pub symbols: Vec<SymbolHit>,
    /// Why symbols are missing (no SCIP index), else `None`.
    pub symbols_note: Option<String>,
}

pub struct SearchHelpers;

impl SearchHelpers {
    /// The folders that hold `files`, ranked like files for `needle` (lowercase).
    pub fn folders(files: &[String], needle: &str, limit: usize) -> Vec<String> {
        let folders: BTreeSet<&str> = files
            .iter()
            .flat_map(|f| {
                f.match_indices('/')
                    .map(|(i, _)| &f[..i])
                    .collect::<Vec<_>>()
            })
            .collect();
        let list: Vec<String> = folders.into_iter().map(str::to_string).collect();
        FileSearch::rank(
            &list,
            &FileQuery {
                query: needle,
                scope: "",
                limit,
            },
        )
    }

    /// Named definitions (functions, types, constants) whose name matches `needle`
    /// (lowercase): exact names first, then prefixes, then the fuzzy score, then shorter
    /// names and paths.
    pub fn symbols(symbols: &[ScipSymbol], needle: &str, limit: usize) -> Vec<SymbolHit> {
        if needle.is_empty() {
            return Vec::new();
        }
        let mut seen = BTreeSet::new();
        let mut scored: Vec<(i64, &ScipSymbol)> = symbols
            .iter()
            .filter(|s| Self::named(s))
            .filter_map(|s| {
                let lower = s.name.to_lowercase();
                let fuzzy = FileSearch::score(&lower, needle)?;
                let bonus = if lower == needle {
                    100
                } else if lower.starts_with(needle) {
                    40
                } else {
                    0
                };
                Some((fuzzy + bonus, s))
            })
            .filter(|(_, s)| seen.insert((s.name.clone(), s.file.clone(), s.line)))
            .collect();
        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then(a.1.name.len().cmp(&b.1.name.len()))
                .then(a.1.file.cmp(&b.1.file))
                .then(a.1.line.cmp(&b.1.line))
        });
        scored
            .into_iter()
            .take(limit)
            .map(|(_, s)| SymbolHit {
                name: s.name.clone(),
                kind: s.kind.clone(),
                file: s.file.clone(),
                line: s.line,
            })
            .collect()
    }

    /// Functions, types and constants; not fields, parameters or modules. TypeScript has
    /// no kinds: its types end with `#` in the SCIP symbol.
    fn named(s: &ScipSymbol) -> bool {
        s.callable
            || TYPE_KINDS.contains(&s.kind.as_str())
            || VALUE_KINDS.iter().any(|(k, _)| *k == s.kind)
            || (s.kind == "UnspecifiedKind" && s.symbol.ends_with('#'))
    }
}

impl RouteHelpers {
    /// Folders, files and symbols for the chart search box.
    pub(super) async fn search_repo(
        State(state): State<Arc<SharedState>>,
        Query(SearchQuery { query }): Query<SearchQuery>,
    ) -> Result<Json<SearchResponse>, BackendError> {
        let root = Self::canonical_root(&state)?;
        let needle = query.trim().trim_start_matches("./").to_lowercase();
        if needle.is_empty() {
            return Ok(Json(SearchResponse {
                folders: Vec::new(),
                files: Vec::new(),
                symbols: Vec::new(),
                symbols_note: None,
            }));
        }
        let worker = Arc::clone(&state);
        let response = tokio::task::spawn_blocking(move || {
            let list = FileSearch::list(&root);
            let files = FileSearch::rank(
                &list,
                &FileQuery {
                    query: &needle,
                    scope: "",
                    limit: FILE_LIMIT,
                },
            );
            let folders = SearchHelpers::folders(&list, &needle, FOLDER_LIMIT);
            let (symbols, symbols_note) = match worker.scip.load(&worker.workspace_root) {
                Ok(graph) => (
                    SearchHelpers::symbols(&graph.symbols, &needle, SYMBOL_LIMIT),
                    None,
                ),
                Err(err) => (Vec::new(), Some(format!("no symbol index: {err}"))),
            };
            SearchResponse {
                folders,
                files,
                symbols,
                symbols_note,
            }
        })
        .await
        .map_err(|err| BackendError::Provider {
            reason: format!("search failed: {err}"),
        })?;
        Ok(Json(response))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::http::StatusCode;

    use super::super::SharedState;
    use super::super::tests::{call, repo, scripted};
    use super::{SearchHelpers, SymbolHit};
    use crate::scip::ScipSymbol;

    fn sym(name: &str, kind: &str, file: &str, line: u32, callable: bool) -> ScipSymbol {
        ScipSymbol {
            symbol: format!("rust-analyzer cargo x 0.1 {name}()."),
            id: format!("{file}::{name}"),
            file: file.to_string(),
            line,
            name: name.to_string(),
            signature: String::new(),
            kind: kind.to_string(),
            callable,
            test: false,
        }
    }

    #[test]
    fn folders_come_from_file_paths() {
        let files = vec![
            "apps/backend/src/llm/mod.rs".to_string(),
            "apps/backend/src/lib.rs".to_string(),
            "README.md".to_string(),
        ];
        let got = SearchHelpers::folders(&files, "llm", 10);
        assert_eq!(got, vec!["apps/backend/src/llm".to_string()]);
        let all = SearchHelpers::folders(&files, "", 10);
        assert_eq!(all.len(), 4, "{all:?}");
    }

    #[test]
    fn symbols_rank_exact_then_prefix_and_skip_fields() {
        let list = vec![
            sym("build_graph", "Function", "a.rs", 3, true),
            sym("graph", "Function", "b.rs", 1, true),
            sym("graph", "Field", "c.rs", 2, false),
            sym("GraphHelpers", "Struct", "d.rs", 4, false),
            sym("graph", "Function", "b.rs", 1, true),
        ];
        let got = SearchHelpers::symbols(&list, "graph", 10);
        let names: Vec<(&str, &str)> = got
            .iter()
            .map(|h| (h.name.as_str(), h.file.as_str()))
            .collect();
        assert_eq!(
            names,
            vec![
                ("graph", "b.rs"),
                ("GraphHelpers", "d.rs"),
                ("build_graph", "a.rs")
            ]
        );
        assert_eq!(
            got[0],
            SymbolHit {
                name: "graph".to_string(),
                kind: "Function".to_string(),
                file: "b.rs".to_string(),
                line: 1,
            }
        );
        assert!(SearchHelpers::symbols(&list, "", 10).is_empty());
    }

    #[tokio::test]
    async fn search_lists_folders_and_files() {
        let root = repo();
        std::fs::create_dir_all(root.join("docs/llm")).unwrap();
        std::fs::write(root.join("docs/llm/notes.md"), "notes\n").unwrap();
        let state = SharedState::new(root.to_path_buf(), scripted(&["ok"]));
        let (status, body) = call(Arc::clone(&state), "GET", "/api/search?query=llm", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["folders"][0], "docs/llm");
        assert_eq!(body["files"][0], "docs/llm/notes.md");
        let (_, empty) = call(state, "GET", "/api/search?query=", None).await;
        assert_eq!(empty["files"].as_array().unwrap().len(), 0);
    }
}
