use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

use serde_json::Value;

use super::components::{Component, ComponentHelpers, Intent};
use super::diagnostic::{Code, Diagnostic, Stage};
use crate::error::BackendError;
use crate::scip::{ScipGraph, ScipIndex, ScipRef, TYPE_KINDS, VALUE_KINDS};
use crate::scope::{META_FILE, ScopeHelpers};

/// A real dependency between two components, with the first evidence found for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Edge {
    pub from: String,
    pub to: String,
    pub file: String,
    pub line: Option<usize>,
    /// Short reason, e.g. "calls `hello()`".
    pub via: String,
    /// Graph node id of the used symbol; the package name for a Cargo dependency.
    pub to_id: String,
    /// Name of the used symbol or package.
    pub to_name: String,
}

pub(super) struct DependencyHelpers;

impl DependencyHelpers {
    /// Real edges from SCIP and `cargo metadata`, one per component pair, sorted.
    /// Fails when an indexer is missing or reports a problem: a partial index would
    /// silently hide dependencies.
    pub(super) fn collect(
        workspace_root: &Path,
        graph: &ScipGraph,
        folders: &[&str],
    ) -> Result<Vec<Edge>, BackendError> {
        let mut edges = Self::scip_edges(folders, graph);
        edges.extend(Self::cargo_edges(workspace_root, folders)?);
        Ok(Self::first_per_pair(edges))
    }

    /// C0003: `uses` entries that do not name another component. Needs no index.
    pub(super) fn targets(components: &[Component]) -> Vec<Diagnostic> {
        let folders = Self::folders(components);
        let mut out = Vec::new();
        for component in components {
            let Some(intent) = component.intent() else {
                continue;
            };
            let folder = component.folder.as_str();
            let list = Self::list_name(&intent);
            for dep in &intent.uses {
                let target = &dep.folder;
                if let Some(reason) = Self::invalid_target(folder, target, &folders) {
                    out.push(Diagnostic {
                        file: intent.file.clone(),
                        line: dep.line,
                        code: Code::C0003,
                        message: format!("`{list}` entry `{target}` {reason}"),
                        help: Some(format!("remove `{target}` from `{list}`")),
                        component: Some(folder.to_string()),
                        target: Some(target.clone()),
                        stage: Stage::Intent,
                    });
                }
            }
        }
        out
    }

    /// C0004, C0005, C0010 from each component's intent (`.connor.md` or `.connor.jsonc`)
    /// and the real edges. Entries that are C0003 are skipped here.
    pub(super) fn check(components: &[Component], edges: &[Edge]) -> Vec<Diagnostic> {
        let folders = Self::folders(components);
        let used: BTreeSet<(&str, &str)> = edges
            .iter()
            .map(|e| (e.from.as_str(), e.to.as_str()))
            .collect();
        let mut out = Vec::new();
        let mut intents: BTreeMap<&str, (Intent, BTreeSet<String>)> = BTreeMap::new();
        for component in components {
            let Some(intent) = component.intent() else {
                continue;
            };
            let folder = component.folder.as_str();
            let list = Self::list_name(&intent);
            let mut valid = BTreeSet::new();
            for dep in &intent.uses {
                let target = dep.folder.clone();
                if Self::invalid_target(folder, &target, &folders).is_some() {
                    continue;
                }
                if !used.contains(&(folder, target.as_str())) {
                    out.push(Diagnostic {
                        file: intent.file.clone(),
                        line: dep.line,
                        code: Code::C0005,
                        message: format!(
                            "declared dependency `{target}` is not used by `{folder}`"
                        ),
                        help: Some(format!("remove `{target}` from `{list}`")),
                        component: Some(folder.to_string()),
                        target: Some(target.clone()),
                        stage: Stage::Dependencies,
                    });
                }
                valid.insert(target);
            }
            intents.insert(folder, (intent, valid));
        }
        for edge in edges {
            let Some((intent, allowed)) = intents.get(edge.from.as_str()) else {
                continue;
            };
            if let Some(never) = intent
                .never
                .iter()
                .find(|n| n.folder == edge.to || ComponentHelpers::is_inside(&edge.to, &n.folder))
            {
                out.push(Diagnostic {
                    file: edge.file.clone(),
                    line: edge.line,
                    code: Code::C0010,
                    message: format!(
                        "forbidden dependency: `{}` uses `{}` ({}); the spec says `never {}`",
                        edge.from, edge.to, edge.via, never.folder
                    ),
                    help: Some(format!(
                        "remove the dependency, or change `never {}` in `{}`",
                        never.folder, intent.file
                    )),
                    component: Some(edge.from.clone()),
                    target: Some(edge.to.clone()),
                    stage: Stage::Dependencies,
                });
            } else if !allowed.contains(&edge.to) {
                out.push(Diagnostic {
                    file: edge.file.clone(),
                    line: edge.line,
                    code: Code::C0004,
                    message: format!(
                        "undeclared dependency: `{}` uses `{}` ({})",
                        edge.from, edge.to, edge.via
                    ),
                    help: Some(format!(
                        "add `{}` to `{}` in `{}`",
                        edge.to,
                        Self::list_name(intent),
                        intent.file
                    )),
                    component: Some(edge.from.clone()),
                    target: Some(edge.to.clone()),
                    stage: Stage::Dependencies,
                });
            }
        }
        out
    }

    fn folders(components: &[Component]) -> BTreeSet<&str> {
        components.iter().map(|c| c.folder.as_str()).collect()
    }

    /// The name of the list the intent's dependencies are written in.
    fn list_name(intent: &Intent) -> &'static str {
        if intent.from_spec {
            "uses"
        } else {
            "declaredDeps"
        }
    }

    fn invalid_target(folder: &str, dep: &str, folders: &BTreeSet<&str>) -> Option<String> {
        if dep == folder {
            Some("is the component itself".to_string())
        } else if !folders.contains(dep) {
            Some(format!("is not a component (no `{META_FILE}` file)"))
        } else if ComponentHelpers::is_inside(dep, folder) {
            Some(format!(
                "is inside `{folder}`; a parent scope already includes it"
            ))
        } else {
            None
        }
    }

    pub(super) fn load_scip(
        workspace_root: &Path,
        scip: &ScipIndex,
    ) -> Result<std::sync::Arc<ScipGraph>, BackendError> {
        let hint = "install rust-analyzer (`rustup component add rust-analyzer`) and run `npm install` in the frontend";
        let graph = scip
            .load(workspace_root)
            .map_err(|err| BackendError::Index {
                reason: format!("{err}; {hint}"),
            })?;
        if !graph.warnings.is_empty() {
            return Err(BackendError::Index {
                reason: format!("{}; {hint}", graph.warnings.join("; ")),
            });
        }
        Ok(graph)
    }

    /// Calls, type references, and constant / static / enum variant references that
    /// cross a component boundary, sorted by `(file, line)`: the evidence kept per pair
    /// (and the witness of a proven `uses`) is the smallest one, the same on every run.
    fn scip_edges(folders: &[&str], graph: &ScipGraph) -> Vec<Edge> {
        let mut edges: Vec<Edge> = graph
            .refs
            .iter()
            .filter_map(|r| {
                let via = Self::via(r)?;
                let from = Self::owner(folders, &r.from_file)?;
                let to = Self::owner(folders, &r.to_file)?;
                Self::counts(from, to).then(|| Edge {
                    from: from.to_string(),
                    to: to.to_string(),
                    file: r.from_file.clone(),
                    line: Some(r.line as usize),
                    via,
                    to_id: r.to_id.clone(),
                    to_name: r.callee_name.clone(),
                })
            })
            .collect();
        edges.sort_by(|a, b| (&a.file, a.line).cmp(&(&b.file, b.line)));
        edges
    }

    /// Why a reference is a dependency, e.g. "uses constant `META_FILE`"; `None` for
    /// references that do not count (fields, modules, locals).
    pub(super) fn via(r: &ScipRef) -> Option<String> {
        let name = &r.callee_name;
        let kind = r.callee_kind.as_str();
        if r.callee_callable {
            return Some(format!("calls `{name}()`"));
        }
        if TYPE_KINDS.contains(&kind) {
            return Some(format!("uses type `{name}`"));
        }
        VALUE_KINDS
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, noun)| format!("uses {noun} `{name}`"))
    }

    /// Dependencies between workspace packages, from `cargo metadata`.
    fn cargo_edges(workspace_root: &Path, folders: &[&str]) -> Result<Vec<Edge>, BackendError> {
        if !workspace_root.join("Cargo.toml").is_file()
            || !crate::scope::RepoTrust::is_trusted(workspace_root)
        {
            return Ok(Vec::new());
        }
        let root = workspace_root
            .canonicalize()
            .map_err(|source| BackendError::Io {
                path: workspace_root.display().to_string(),
                source,
            })?;
        let output = Command::new("cargo")
            .args(["metadata", "--no-deps", "--format-version", "1"])
            .current_dir(&root)
            .output()
            .map_err(|err| BackendError::Index {
                reason: format!("cannot run `cargo metadata`: {err}"),
            })?;
        if !output.status.success() {
            return Err(BackendError::Index {
                reason: format!(
                    "`cargo metadata` failed: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ),
            });
        }
        let value: Value =
            serde_json::from_slice(&output.stdout).map_err(|err| BackendError::Index {
                reason: format!("`cargo metadata` output is not JSON: {err}"),
            })?;
        let packages = value
            .get("packages")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        // Package name -> repo-relative folder of its manifest.
        let mut package_folder: BTreeMap<&str, String> = BTreeMap::new();
        for pkg in packages {
            let name = pkg.get("name").and_then(Value::as_str);
            let manifest = pkg.get("manifest_path").and_then(Value::as_str);
            if let (Some(name), Some(manifest)) = (name, manifest)
                && let Some(dir) = Path::new(manifest).parent()
                && let Ok(rel) = dir.strip_prefix(&root)
            {
                package_folder.insert(
                    name,
                    ScopeHelpers::normalize_rel_folder(&rel.to_string_lossy().replace('\\', "/")),
                );
            }
        }
        let mut edges = Vec::new();
        for pkg in packages {
            let Some(name) = pkg.get("name").and_then(Value::as_str) else {
                continue;
            };
            let Some(pkg_folder) = package_folder.get(name) else {
                continue;
            };
            let manifest = ComponentHelpers::rel_file(pkg_folder, "Cargo.toml");
            let manifest_text = std::fs::read_to_string(root.join(&manifest)).unwrap_or_default();
            let deps = pkg.get("dependencies").and_then(Value::as_array);
            for dep in deps.map(Vec::as_slice).unwrap_or_default() {
                let Some(dep_name) = dep.get("name").and_then(Value::as_str) else {
                    continue;
                };
                let Some(dep_folder) = package_folder.get(dep_name) else {
                    continue;
                };
                let (Some(from), Some(to)) = (
                    Self::owner(folders, pkg_folder),
                    Self::owner(folders, dep_folder),
                ) else {
                    continue;
                };
                if Self::counts(from, to) {
                    edges.push(Edge {
                        from: from.to_string(),
                        to: to.to_string(),
                        file: manifest.clone(),
                        line: Self::manifest_line(&manifest_text, dep_name),
                        via: format!("Cargo dependency `{dep_name}`"),
                        to_id: dep_name.to_string(),
                        to_name: dep_name.to_string(),
                    });
                }
            }
        }
        Ok(edges)
    }

    /// 1-based line where `dep` is declared in a Cargo manifest, when found.
    fn manifest_line(text: &str, dep: &str) -> Option<usize> {
        text.lines()
            .position(|line| {
                let line = line.trim_start();
                line.strip_prefix(dep)
                    .is_some_and(|rest| rest.starts_with([' ', '=', '.']))
                    || line.contains(&format!("package = \"{dep}\""))
            })
            .map(|i| i + 1)
    }

    /// Deepest component folder that contains `path`.
    pub(super) fn owner<'a>(folders: &[&'a str], path: &str) -> Option<&'a str> {
        folders
            .iter()
            .copied()
            .filter(|f| *f == "." || path == *f || ComponentHelpers::is_inside(path, f))
            .max_by_key(|f| (*f != ".", f.len()))
    }

    /// A dependency counts unless it stays inside one component or goes from a
    /// parent into its own descendant (the parent scope includes its children).
    pub(super) fn counts(from: &str, to: &str) -> bool {
        from != to && !ComponentHelpers::is_inside(to, from)
    }

    /// Keeps the first edge per (from, to). SCIP edges come first, so code evidence
    /// wins over the manifest.
    fn first_per_pair(edges: Vec<Edge>) -> Vec<Edge> {
        let mut by_pair: BTreeMap<(String, String), Edge> = BTreeMap::new();
        for edge in edges {
            by_pair
                .entry((edge.from.clone(), edge.to.clone()))
                .or_insert(edge);
        }
        by_pair.into_values().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scope::ConnorFolderMeta;

    const FOLDERS: [&str; 4] = [".", "a", "a/inner", "b"];

    fn scip_ref(from_file: &str, to_file: &str, name: &str, callable: bool) -> ScipRef {
        ScipRef {
            from_id: None,
            to_id: name.to_string(),
            from_file: from_file.to_string(),
            to_file: to_file.to_string(),
            line: 7,
            callee_name: name.to_string(),
            callee_signature: String::new(),
            callee_kind: if callable { "Function" } else { "Struct" }.to_string(),
            callee_callable: callable,
            from_test: false,
        }
    }

    fn component(folder: &str, deps: &[&str]) -> Component {
        Component {
            folder: folder.to_string(),
            meta: Some(ConnorFolderMeta {
                title: Some("T".to_string()),
                one_liner: Some("O".to_string()),
                declared_deps: deps.iter().map(ToString::to_string).collect(),
                ..ConnorFolderMeta::default()
            }),
            spec: None,
        }
    }

    fn edge(from: &str, to: &str) -> Edge {
        Edge {
            from: from.to_string(),
            to: to.to_string(),
            file: format!("{from}/src/lib.rs"),
            line: Some(1),
            via: "calls `f()`".to_string(),
            to_id: "f".to_string(),
            to_name: "f".to_string(),
        }
    }

    fn codes(diagnostics: &[Diagnostic]) -> Vec<(Code, String)> {
        diagnostics
            .iter()
            .map(|d| (d.code, d.message.clone()))
            .collect()
    }

    #[test]
    fn owner_is_deepest_component() {
        assert_eq!(
            DependencyHelpers::owner(&FOLDERS, "a/inner/x.rs"),
            Some("a/inner")
        );
        assert_eq!(DependencyHelpers::owner(&FOLDERS, "a/x.rs"), Some("a"));
        assert_eq!(DependencyHelpers::owner(&FOLDERS, "ab/x.rs"), Some("."));
        assert_eq!(DependencyHelpers::owner(&["a"], "c/x.rs"), None);
    }

    #[test]
    fn scip_edges_skip_internal_and_parent_to_child() {
        let graph = ScipGraph {
            refs: vec![
                scip_ref("a/x.rs", "b/y.rs", "hello", true),
                scip_ref("a/x.rs", "a/z.rs", "same", true),
                scip_ref("a/x.rs", "a/inner/z.rs", "child", true),
                scip_ref("a/inner/z.rs", "a/x.rs", "parent", false),
                scip_ref("x.rs", "b/y.rs", "root_to_child", true),
            ],
            ..ScipGraph::default()
        };
        let edges = DependencyHelpers::scip_edges(&FOLDERS, &graph);
        let pairs: Vec<(&str, &str, &str)> = edges
            .iter()
            .map(|e| (e.from.as_str(), e.to.as_str(), e.via.as_str()))
            .collect();
        assert_eq!(
            pairs,
            [
                ("a/inner", "a", "uses type `parent`"),
                ("a", "b", "calls `hello()`"),
            ]
        );
    }

    #[test]
    fn scip_edges_count_constants_statics_and_enum_variants() {
        let with_kind = |to_file: &str, name: &str, kind: &str| ScipRef {
            callee_kind: kind.to_string(),
            ..scip_ref("a/x.rs", to_file, name, false)
        };
        let graph = ScipGraph {
            refs: vec![
                with_kind("b/y.rs", "META_FILE", "Constant"),
                with_kind("c/y.rs", "NEXT", "StaticVariable"),
                with_kind("y.rs", "C0004", "EnumMember"),
                with_kind("b/y.rs", "title", "Field"),
                with_kind("b/y.rs", "b", "Module"),
            ],
            ..ScipGraph::default()
        };
        let edges = DependencyHelpers::scip_edges(&[".", "a", "b", "c"], &graph);
        let pairs: Vec<(&str, &str)> = edges
            .iter()
            .map(|e| (e.to.as_str(), e.via.as_str()))
            .collect();
        assert_eq!(
            pairs,
            [
                ("b", "uses constant `META_FILE`"),
                ("c", "uses static `NEXT`"),
                (".", "uses enum variant `C0004`"),
            ]
        );
    }

    #[test]
    fn the_smallest_reference_is_the_evidence_of_a_pair() {
        let at = |file: &str, line: u32, name: &str| ScipRef {
            line,
            ..scip_ref(file, "b/y.rs", name, true)
        };
        let graph = ScipGraph {
            refs: vec![
                at("a/z.rs", 1, "late"),
                at("a/x.rs", 9, "second"),
                at("a/x.rs", 4, "first"),
            ],
            ..ScipGraph::default()
        };
        let edges =
            DependencyHelpers::first_per_pair(DependencyHelpers::scip_edges(&FOLDERS, &graph));
        assert_eq!(edges.len(), 1);
        assert_eq!((edges[0].file.as_str(), edges[0].line), ("a/x.rs", Some(4)));
        assert_eq!(edges[0].to_name, "first");
    }

    #[test]
    fn first_evidence_per_pair_wins() {
        let mut later = edge("a", "b");
        later.file = "a/Cargo.toml".to_string();
        let edges = DependencyHelpers::first_per_pair(vec![edge("a", "b"), later]);
        assert_eq!(edges, [edge("a", "b")]);
    }

    #[test]
    fn undeclared_dependency_is_c0004() {
        let components = [component("a", &[]), component("b", &[])];
        let diagnostics = DependencyHelpers::check(&components, &[edge("a", "b")]);
        assert_eq!(
            codes(&diagnostics),
            [(
                Code::C0004,
                "undeclared dependency: `a` uses `b` (calls `f()`)".to_string()
            )]
        );
        assert_eq!(diagnostics[0].file, "a/src/lib.rs");
        assert_eq!(
            diagnostics[0].help.as_deref(),
            Some("add `b` to `declaredDeps` in `a/.connor.jsonc`")
        );
    }

    #[test]
    fn declared_dependency_is_clean() {
        let components = [component("a", &["b/"]), component("b", &[])];
        assert!(DependencyHelpers::check(&components, &[edge("a", "b")]).is_empty());
    }

    #[test]
    fn unused_declared_dependency_is_c0005() {
        let components = [component("a", &["b"]), component("b", &[])];
        assert_eq!(
            codes(&DependencyHelpers::check(&components, &[])),
            [(
                Code::C0005,
                "declared dependency `b` is not used by `a`".to_string()
            )]
        );
    }

    #[test]
    fn invalid_targets_are_c0003() {
        let components = [
            component("a", &["a", "missing", "a/inner"]),
            component("a/inner", &[]),
        ];
        let found: Vec<(Code, Stage)> = DependencyHelpers::targets(&components)
            .iter()
            .map(|d| (d.code, d.stage))
            .collect();
        assert_eq!(found, [(Code::C0003, Stage::Intent); 3]);
        // The dependency stage skips them: no C0005 for an invalid entry.
        assert!(DependencyHelpers::check(&components, &[]).is_empty());
    }

    #[test]
    fn unparsed_component_is_skipped() {
        let components = [
            Component {
                folder: "a".to_string(),
                meta: None,
                spec: None,
            },
            component("b", &[]),
        ];
        assert!(DependencyHelpers::check(&components, &[edge("a", "b")]).is_empty());
    }

    #[test]
    fn manifest_line_finds_dependency() {
        let text = "[package]\nname = \"a\"\n\n[dependencies]\nb-core = { path = \"../b\" }\nb = \"1\"\nalias = { package = \"zed\" }\n";
        assert_eq!(DependencyHelpers::manifest_line(text, "b"), Some(6));
        assert_eq!(DependencyHelpers::manifest_line(text, "b-core"), Some(5));
        assert_eq!(DependencyHelpers::manifest_line(text, "zed"), Some(7));
        assert_eq!(DependencyHelpers::manifest_line(text, "nope"), None);
    }
}
