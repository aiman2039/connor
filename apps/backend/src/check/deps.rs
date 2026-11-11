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
    /// Every evidence of the pair is test code (a test, a dev-dependency): no `uses`
    /// entry is needed for it (no C0004), but it still makes an entry used (no C0005).
    pub test: bool,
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

    /// The components whose spec says `shared`: any component may use them without a
    /// `uses` entry.
    pub(super) fn shared(components: &[Component]) -> BTreeSet<&str> {
        components
            .iter()
            .filter(|c| c.spec.as_ref().is_some_and(|s| s.shared.is_some()))
            .map(|c| c.folder.as_str())
            .collect()
    }

    /// True when `edge` must be in its source's `uses` list (C0004): non-test code, and
    /// a target that is not `shared`.
    pub(super) fn needs_uses(edge: &Edge, shared: &BTreeSet<&str>) -> bool {
        !edge.test && !shared.contains(edge.to.as_str())
    }

    /// C0004, C0005, C0010 from each component's intent (`.connor.md` or `.connor.jsonc`)
    /// and the real edges. Every component with an intent needs a `uses` entry for each
    /// non-test dependency on a component that is not `shared` (C0004), also when it has
    /// no `uses` line. Entries that are C0003 are skipped here.
    pub(super) fn check(components: &[Component], edges: &[Edge]) -> Vec<Diagnostic> {
        let folders = Self::folders(components);
        let shared = Self::shared(components);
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
            } else if !allowed.contains(&edge.to) && Self::needs_uses(edge, &shared) {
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

    /// The full graph: fails when any index is missing or failed. For what writes a
    /// baseline from the code (`connor approve`, `connor api`).
    pub(super) fn load_scip(
        workspace_root: &Path,
        scip: &ScipIndex,
    ) -> Result<std::sync::Arc<ScipGraph>, BackendError> {
        Self::load_graph(workspace_root, scip, false)
    }

    /// The graph without the indexes whose indexer is not installed (`graph.not_indexed`
    /// lists them; `connor check` reports their code as not indexed). Fails when an
    /// installed indexer fails.
    pub(super) fn load_scip_partial(
        workspace_root: &Path,
        scip: &ScipIndex,
    ) -> Result<std::sync::Arc<ScipGraph>, BackendError> {
        Self::load_graph(workspace_root, scip, true)
    }

    fn load_graph(
        workspace_root: &Path,
        scip: &ScipIndex,
        allow_missing: bool,
    ) -> Result<std::sync::Arc<ScipGraph>, BackendError> {
        let graph = scip
            .load(workspace_root)
            .map_err(|err| BackendError::Index {
                reason: err.to_string(),
            })?;
        // Each problem with its own fix, one per line: a missing indexer names the
        // commands that install it, nothing about the indexers that are there.
        let failed: Vec<String> = graph
            .warnings
            .iter()
            .filter_map(
                |w| match graph.not_indexed.iter().find(|m| &m.reason == w) {
                    Some(_) if allow_missing => None,
                    Some(missing) => {
                        let mut text = missing.reason.clone();
                        for line in &missing.fix.install {
                            text.push_str(&format!("\n  install: {line}"));
                        }
                        Some(text)
                    }
                    None => Some(w.clone()),
                },
            )
            .collect();
        if !failed.is_empty() {
            return Err(BackendError::Index {
                reason: failed.join("\n"),
            });
        }
        Ok(graph)
    }

    /// Calls, type references, and constant / static / enum variant references that
    /// cross a component boundary, sorted by `(file, line)`: the evidence kept per pair
    /// (and the witness of a proven `uses`) is the smallest one, the same on every run.
    pub(super) fn scip_edges(folders: &[&str], graph: &ScipGraph) -> Vec<Edge> {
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
                    test: r.from_test,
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
        let output = crate::scope::ChildEnv::scrub(&mut Command::new("cargo"))
            .args(["metadata", "--no-deps", "--format-version", "1"])
            .current_dir(&root)
            // Never a `rustc` or wrapper named in the repo's `.cargo/config.toml` (#619).
            .envs(crate::scip::NoBuild::ENV)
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
                    let dev = dep.get("kind").and_then(Value::as_str) == Some("dev");
                    edges.push(Edge {
                        from: from.to_string(),
                        to: to.to_string(),
                        file: manifest.clone(),
                        line: Self::manifest_line(&manifest_text, dep_name),
                        via: format!("Cargo dependency `{dep_name}`"),
                        to_id: dep_name.to_string(),
                        to_name: dep_name.to_string(),
                        test: dev,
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

    /// Keeps the first edge per (from, to), and the first non-test one when the pair
    /// has one (so `test` is true only when all of the pair's evidence is test code).
    /// SCIP edges come first, so code evidence wins over the manifest.
    fn first_per_pair(edges: Vec<Edge>) -> Vec<Edge> {
        let mut by_pair: BTreeMap<(String, String), Edge> = BTreeMap::new();
        for edge in edges {
            match by_pair.entry((edge.from.clone(), edge.to.clone())) {
                std::collections::btree_map::Entry::Vacant(slot) => {
                    slot.insert(edge);
                }
                std::collections::btree_map::Entry::Occupied(mut slot) => {
                    if slot.get().test && !edge.test {
                        slot.insert(edge);
                    }
                }
            }
        }
        by_pair.into_values().collect()
    }
}

#[cfg(test)]
#[path = "deps_test.rs"]
mod tests;
