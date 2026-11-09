mod cache;
mod compare;
mod facts;
mod heat;
mod inferred;

pub use cache::GraphCache;
pub use compare::{CompareHelpers, GraphDiff};
pub use facts::{FactsHelpers, FactsInput};
pub use heat::{HeatHelpers, HeatReport};
pub use inferred::InferredHelpers;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::check::CheckHelpers;
use crate::error::BackendError;
use crate::scip::{ScipGraph, ScipHelpers, ScipIndex, TYPE_KINDS, VALUE_KINDS};
use crate::scope::{AtomicFile, FlowEdge, FlowNode, GraphScanHelpers, ScopeHelpers};
use crate::spec::{SPEC_FILE, SpecParser};

pub const GRAPH_VERSION: u32 = 1;
const MAX_FILE_NODES: usize = 2000;
/// Files larger than this are listed but not read for line counts or literals.
const MAX_READ_BYTES: u64 = 1024 * 1024;
const SKIP_NAMES: &[&str] = &[
    "target",
    "node_modules",
    "dist",
    "build",
    ".git",
    ".next",
    "vendor",
    "__pycache__",
];
const RUST_EXTS: &[&str] = &["rs"];
const TS_EXTS: &[&str] = &["ts", "tsx", "mts", "cts", "js", "jsx"];
/// Axum method routers that take a handler as their first argument.
const ROUTE_METHODS: &[&str] = &[
    "get", "post", "put", "delete", "patch", "head", "options", "trace", "any",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GraphMode {
    Files,
    Functions,
    Components,
}

impl GraphMode {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw {
            Some("functions") => Self::Functions,
            Some("files") => Self::Files,
            _ => Self::Components,
        }
    }
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Files => "files",
            Self::Functions => "functions",
            Self::Components => "components",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionedGraph {
    pub version: u32,
    pub mode: String,
    pub commit: String,
    pub workspace_root: String,
    pub nodes: Vec<FlowNode>,
    pub edges: Vec<FlowEdge>,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    /// Components mode: each spec's declared `uses`, as `uses` edges between component
    /// ids. Intent, not code facts, so it stays out of `edges` (trace, compare, facts).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub declared: Vec<FlowEdge>,
    /// Components mode: node id -> current facts fingerprint (see `FactsHelpers`).
    #[serde(skip)]
    pub facts: BTreeMap<String, String>,
    /// Components mode: HEAD, uncommitted changes, specs and index keys of this graph.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<crate::check::Snapshot>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceResult {
    pub from: String,
    /// Node ids in deterministic breadth-first visit order.
    pub order: Vec<String>,
    pub nodes: Vec<FlowNode>,
    pub edges: Vec<FlowEdge>,
}

/// One HTTP route registration, found with tree-sitter.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct RouteDef {
    /// Workspace-relative file of the `.route(...)` call.
    pub file: String,
    pub line: u32,
    pub path: String,
    /// Upper-case HTTP method (`GET`, `POST`, ...).
    pub method: String,
    pub handler: String,
}

pub struct LayoutSaveRequest<'a> {
    pub workspace_root: &'a Path,
    pub mode: GraphMode,
    pub positions: &'a BTreeMap<String, (f64, f64)>,
    /// Node ids of the current graph. Saved positions for other ids are dropped.
    pub valid_ids: &'a BTreeSet<String>,
    /// Drop the mode's earlier positions first.
    pub replace: bool,
}

type BuiltGraph = (Vec<FlowNode>, Vec<FlowEdge>, String, Option<String>);

pub struct GraphHelpers;

impl GraphHelpers {
    /// Blocking: runs git, cargo, and SCIP indexers. Call from `spawn_blocking`.
    pub fn build(
        workspace_root: &Path,
        mode: GraphMode,
        scip: &ScipIndex,
    ) -> Result<VersionedGraph, BackendError> {
        let mut facts = BTreeMap::new();
        let (mut nodes, mut edges, source, warning) = match mode {
            GraphMode::Files => {
                let (n, e) = Self::build_files(workspace_root)?;
                (n, e, "repo-static".to_string(), None)
            }
            GraphMode::Components => {
                let (built, component_facts) = Self::build_components(workspace_root, scip)?;
                facts = component_facts;
                built
            }
            GraphMode::Functions => Self::build_functions(workspace_root, scip),
        };
        Self::normalize(&mut nodes, &mut edges);
        let declared = if mode == GraphMode::Components {
            Self::declared_edges(workspace_root, &nodes)
        } else {
            Vec::new()
        };
        if nodes.iter().all(|n| n.x == 0.0 && n.y == 0.0) {
            GraphScanHelpers::assign_layout(&mut nodes);
        }
        let snapshot = (mode == GraphMode::Components).then(|| {
            let fingerprint = scip
                .load(workspace_root)
                .map(|graph| graph.fingerprint.clone())
                .unwrap_or_default();
            CheckHelpers::snapshot(workspace_root, &fingerprint)
        });
        Ok(VersionedGraph {
            version: GRAPH_VERSION,
            mode: mode.as_str().to_string(),
            commit: Self::commit(workspace_root),
            workspace_root: workspace_root.display().to_string(),
            nodes,
            edges,
            source,
            warning,
            declared,
            facts,
            snapshot,
        })
    }

    /// The `uses` of each component's `.connor.md`, as `uses` edges to other components.
    /// Specs that do not parse and targets that are not components are skipped.
    fn declared_edges(workspace_root: &Path, nodes: &[FlowNode]) -> Vec<FlowEdge> {
        let by_folder: BTreeMap<&str, &str> = nodes
            .iter()
            .map(|n| (n.folder.as_str(), n.id.as_str()))
            .collect();
        let mut edges = Vec::new();
        for node in nodes {
            let rel = if node.folder == "." {
                SPEC_FILE.to_string()
            } else {
                format!("{}/{SPEC_FILE}", node.folder)
            };
            let Ok(text) = std::fs::read_to_string(workspace_root.join(&rel)) else {
                continue;
            };
            let Ok(spec) = SpecParser::parse(&text, &node.folder) else {
                continue;
            };
            for target in &spec.uses {
                let Some(to) = by_folder.get(target.folder.as_str()) else {
                    continue;
                };
                if *to == node.id {
                    continue;
                }
                edges.push(FlowEdge {
                    from: node.id.clone(),
                    to: (*to).to_string(),
                    kind: "uses".to_string(),
                    label: Some("uses (declared)".to_string()),
                    evidence: Some(format!("{rel}:{}", target.line)),
                    inferred: false,
                    data_type: None,
                });
            }
        }
        edges.sort_by(|a, b| (&a.from, &a.to).cmp(&(&b.from, &b.to)));
        edges.dedup_by(|a, b| a.from == b.from && a.to == b.to);
        edges
    }

    pub fn commit(workspace_root: &Path) -> String {
        crate::scope::GitHelpers::command(workspace_root)
            .args(["rev-parse", "HEAD"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "unknown".to_string())
    }

    /// Sorts and dedups. Same input always gives byte-identical JSON.
    fn normalize(nodes: &mut Vec<FlowNode>, edges: &mut Vec<FlowEdge>) {
        nodes.sort_by(|a, b| a.id.cmp(&b.id));
        nodes.dedup_by(|a, b| a.id == b.id);
        let ids: BTreeSet<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
        edges.retain(|e| {
            ids.contains(e.from.as_str()) && ids.contains(e.to.as_str()) && e.from != e.to
        });
        edges.sort_by(|a, b| {
            (&a.from, &a.to, &a.kind, &a.label, &a.data_type, &a.evidence).cmp(&(
                &b.from,
                &b.to,
                &b.kind,
                &b.label,
                &b.data_type,
                &b.evidence,
            ))
        });
        edges.dedup_by(|a, b| {
            a.from == b.from
                && a.to == b.to
                && a.kind == b.kind
                && a.label == b.label
                && a.data_type == b.data_type
        });
    }

    /// Line count, or 0 for files too large or not UTF-8.
    fn line_count(path: &Path) -> usize {
        if std::fs::metadata(path).map_or(true, |m| m.len() > MAX_READ_BYTES) {
            return 0;
        }
        std::fs::read_to_string(path).map_or(0, |text| text.lines().count())
    }

    fn is_skipped(name: &str) -> bool {
        name.starts_with('.') || SKIP_NAMES.contains(&name)
    }

    fn collect_files(dir: &Path, exts: &[&str], depth: usize, out: &mut Vec<PathBuf>) {
        if depth > 8 {
            return;
        }
        let Ok(read) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in read.flatten() {
            if Self::is_skipped(&entry.file_name().to_string_lossy()) {
                continue;
            }
            let path = entry.path();
            if path.is_dir() {
                Self::collect_files(&path, exts, depth + 1, out);
            } else if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| exts.contains(&e))
            {
                out.push(path);
            }
        }
    }

    fn rel_path(workspace_root: &Path, path: &Path) -> String {
        path.strip_prefix(workspace_root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/")
    }

    // --- Mode 1: files -------------------------------------------------

    fn build_files(workspace_root: &Path) -> Result<(Vec<FlowNode>, Vec<FlowEdge>), BackendError> {
        let mut nodes = Vec::new();
        let mut edges = Vec::new();
        Self::walk_files(workspace_root, ".", &mut nodes, &mut edges, 0)?;
        // Folder loc = sum of file loc below it.
        let file_loc: Vec<(String, usize)> = nodes
            .iter()
            .filter(|n| n.kind == "file")
            .map(|n| (n.folder.clone(), n.loc))
            .collect();
        for node in &mut nodes {
            if node.kind == "folder" {
                let prefix = format!("{}/", node.folder);
                node.loc = file_loc
                    .iter()
                    .filter(|(f, _)| f.starts_with(&prefix))
                    .map(|(_, l)| l)
                    .sum();
            }
        }
        Ok((nodes, edges))
    }

    fn walk_files(
        dir: &Path,
        rel: &str,
        nodes: &mut Vec<FlowNode>,
        edges: &mut Vec<FlowEdge>,
        depth: usize,
    ) -> Result<(), BackendError> {
        if nodes.len() >= MAX_FILE_NODES || depth > 8 {
            return Ok(());
        }
        let mut entries: Vec<(String, bool)> = Vec::new();
        let read = std::fs::read_dir(dir).map_err(|source| BackendError::Io {
            path: dir.display().to_string(),
            source,
        })?;
        for entry in read.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if Self::is_skipped(&name) {
                continue;
            }
            let is_dir = entry.path().is_dir();
            entries.push((name, is_dir));
        }
        entries.sort();
        let parent_slug = GraphScanHelpers::slug_for(rel);
        for (name, is_dir) in entries {
            if nodes.len() >= MAX_FILE_NODES {
                break;
            }
            let child_rel = if rel == "." {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            let child_path = dir.join(&name);
            let id = GraphScanHelpers::slug_for(&child_rel);
            if is_dir {
                let child_count = match std::fs::read_dir(&child_path) {
                    Ok(r) => r.flatten().count(),
                    Err(_) => 0,
                };
                nodes.push(Self::folder_node(
                    &child_rel,
                    &name,
                    Some(parent_slug.clone()),
                    child_count,
                ));
                edges.push(Self::contains_edge(&parent_slug, &id));
                Self::walk_files(&child_path, &child_rel, nodes, edges, depth + 1)?;
            } else {
                let loc = Self::line_count(&child_path);
                let mut node = Self::folder_node(&child_rel, &name, Some(parent_slug.clone()), 0);
                node.kind = "file".to_string();
                node.loc = loc;
                node.language = Self::language_for(&name);
                node.one_liner = format!(
                    "{} · {loc} lines",
                    node.language.as_deref().unwrap_or("file")
                );
                nodes.push(node);
                edges.push(Self::contains_edge(&parent_slug, &id));
            }
        }
        Ok(())
    }

    fn folder_node(rel: &str, title: &str, parent: Option<String>, child_count: usize) -> FlowNode {
        FlowNode {
            id: GraphScanHelpers::slug_for(rel),
            slug: GraphScanHelpers::slug_for(rel),
            folder: rel.to_string(),
            parent,
            title: title.to_string(),
            one_liner: format!("{child_count} item(s)"),
            paragraph: format!("Folder '{rel}'."),
            spec: Vec::new(),
            has_agents_md: false,
            has_connor_file: false,
            status: Default::default(),
            freshness: Default::default(),
            x: 0.0,
            y: 0.0,
            kind: "folder".to_string(),
            line: None,
            language: None,
            child_count,
            loc: 0,
            signature: None,
            entry: false,
            role: None,
        }
    }

    fn contains_edge(from: &str, to: &str) -> FlowEdge {
        FlowEdge {
            from: from.to_string(),
            to: to.to_string(),
            kind: "contains".to_string(),
            label: Some("contains".to_string()),
            evidence: None,
            inferred: false,
            data_type: None,
        }
    }

    fn language_for(name: &str) -> Option<String> {
        let ext = name.rsplit_once('.').map(|(_, e)| e)?;
        let lang = match ext {
            "rs" => "Rust",
            "ts" | "tsx" | "mts" | "cts" => "TypeScript",
            "js" | "jsx" | "mjs" | "cjs" => "JavaScript",
            "json" | "jsonc" => "JSON",
            "md" | "mdx" => "Markdown",
            "toml" => "TOML",
            "css" => "CSS",
            "html" => "HTML",
            _ => return None,
        };
        Some(lang.to_string())
    }

    // --- Mode 3: components / data flow --------------------------------

    /// The component graph and each component's facts fingerprint (stale flags set).
    fn build_components(
        workspace_root: &Path,
        scip: &ScipIndex,
    ) -> Result<(BuiltGraph, BTreeMap<String, String>), BackendError> {
        let snapshot = GraphScanHelpers::scan_workspace(workspace_root)?;
        let mut nodes = snapshot.nodes;
        let mut edges = snapshot.edges;
        // Replace text-matched Cargo.toml edges with `cargo metadata` truth.
        let cargo_edges = Self::cargo_metadata_edges(workspace_root, &nodes);
        if !cargo_edges.is_empty() {
            edges.retain(|e| e.kind != "dependency");
            edges.extend(cargo_edges);
        }
        // Cross-boundary calls and types. Always built, so the result does not depend on
        // which view was opened first.
        let loaded = scip.load(workspace_root);
        let (source, warning) = match &loaded {
            Ok(graph) => {
                let scip_edges = Self::component_type_edges(&nodes, graph);
                // SCIP-resolved edges replace text-matched imports for the same pair.
                let covered: BTreeSet<(String, String)> = scip_edges
                    .iter()
                    .map(|e| (e.from.clone(), e.to.clone()))
                    .collect();
                edges.retain(|e| {
                    e.kind != "call-import" || !covered.contains(&(e.from.clone(), e.to.clone()))
                });
                edges.extend(scip_edges);
                let warning = (!graph.warnings.is_empty()).then(|| graph.warnings.join("; "));
                ("repo-static+scip".to_string(), warning)
            }
            Err(err) => (
                "repo-static".to_string(),
                Some(format!(
                    "SCIP unavailable ({err}); cross-boundary call and type edges are missing."
                )),
            ),
        };
        edges.extend(Self::http_edges(workspace_root, &nodes));
        Self::keep_dependency_edges(&nodes, &mut edges);
        for node in &mut nodes {
            node.loc = Self::count_loc(&workspace_root.join(&node.folder), 0);
        }
        // Facts are read from the final, sorted edge list.
        Self::normalize(&mut nodes, &mut edges);
        let facts = FactsHelpers::annotate(FactsInput {
            workspace_root,
            nodes: &mut nodes,
            edges: &edges,
            scip: loaded.as_deref().ok(),
        });
        Ok(((nodes, edges, source, warning), facts))
    }

    /// A parent's references into its own children are not dependencies for `connor
    /// check`, so the chart does not draw them either. Containment edges stay.
    fn keep_dependency_edges(nodes: &[FlowNode], edges: &mut Vec<FlowEdge>) {
        let folder: BTreeMap<&str, &str> = nodes
            .iter()
            .map(|n| (n.id.as_str(), n.folder.as_str()))
            .collect();
        edges.retain(|e| {
            e.kind == "contains"
                || match (folder.get(e.from.as_str()), folder.get(e.to.as_str())) {
                    (Some(from), Some(to)) => CheckHelpers::counts_as_dependency(from, to),
                    _ => true,
                }
        });
    }

    fn count_loc(dir: &Path, depth: usize) -> usize {
        if depth > 6 {
            return 0;
        }
        let Ok(read) = std::fs::read_dir(dir) else {
            return 0;
        };
        let mut total = 0;
        for entry in read.flatten() {
            if Self::is_skipped(&entry.file_name().to_string_lossy()) {
                continue;
            }
            let path = entry.path();
            if path.is_dir() {
                total += Self::count_loc(&path, depth + 1);
            } else {
                total += Self::line_count(&path);
            }
        }
        total
    }

    /// Deepest non-root component folder that contains `file`, else the root component.
    fn owner_of(nodes: &[FlowNode], file: &str) -> Option<String> {
        nodes
            .iter()
            .filter(|n| {
                n.folder != "." && (file == n.folder || file.starts_with(&format!("{}/", n.folder)))
            })
            .max_by_key(|n| n.folder.len())
            .or_else(|| nodes.iter().find(|n| n.folder == "."))
            .map(|n| n.id.clone())
    }

    fn cargo_metadata_edges(workspace_root: &Path, nodes: &[FlowNode]) -> Vec<FlowEdge> {
        if !crate::scope::RepoTrust::is_trusted(workspace_root) {
            return Vec::new();
        }
        let Ok(output) = Command::new("cargo")
            .args(["metadata", "--no-deps", "--format-version", "1"])
            .current_dir(workspace_root)
            .output()
        else {
            return Vec::new();
        };
        let Ok(value) = serde_json::from_slice::<Value>(&output.stdout) else {
            return Vec::new();
        };
        // Package name -> component node id (folder that holds its manifest).
        let mut by_name: BTreeMap<String, (String, String)> = BTreeMap::new();
        if let Some(packages) = value.get("packages").and_then(Value::as_array) {
            for pkg in packages {
                let (Some(name), Some(manifest)) = (
                    pkg.get("name").and_then(Value::as_str),
                    pkg.get("manifest_path").and_then(Value::as_str),
                ) else {
                    continue;
                };
                let folder = match Path::new(manifest)
                    .parent()
                    .and_then(|p| p.strip_prefix(workspace_root).ok())
                {
                    Some(p) => ScopeHelpers::normalize_rel_folder(&p.to_string_lossy()),
                    None => ".".to_string(),
                };
                by_name.insert(
                    name.to_string(),
                    (GraphScanHelpers::slug_for(&folder), folder),
                );
            }
        }
        let node_ids: BTreeSet<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
        let mut edges = Vec::new();
        if let Some(packages) = value.get("packages").and_then(Value::as_array) {
            for pkg in packages {
                let Some(name) = pkg.get("name").and_then(Value::as_str) else {
                    continue;
                };
                let Some((from_id, from_folder)) = by_name.get(name) else {
                    continue;
                };
                if !node_ids.contains(from_id.as_str()) {
                    continue;
                }
                let Some(deps) = pkg.get("dependencies").and_then(Value::as_array) else {
                    continue;
                };
                for dep in deps {
                    let Some(dep_name) = dep.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    if let Some((to_id, _)) = by_name.get(dep_name)
                        && to_id != from_id
                        && node_ids.contains(to_id.as_str())
                    {
                        edges.push(FlowEdge {
                            from: from_id.clone(),
                            to: to_id.clone(),
                            kind: "dependency".to_string(),
                            label: Some(format!("cargo: {dep_name}")),
                            evidence: Some(format!("{from_folder}/Cargo.toml:1")),
                            inferred: false,
                            data_type: None,
                        });
                    }
                }
            }
        }
        edges
    }

    /// Up to `max` names, then `+N`.
    fn summarize(names: &BTreeSet<String>, max: usize) -> Option<String> {
        if names.is_empty() {
            return None;
        }
        let mut out: Vec<&str> = names.iter().take(max).map(String::as_str).collect();
        let more = names.len().saturating_sub(max);
        let more_text = format!("+{more}");
        if more > 0 {
            out.push(&more_text);
        }
        Some(out.join(", "))
    }

    /// One edge per component pair. Label = functions called across the boundary;
    /// data type = types referenced across it. Module paths and crate roots are skipped.
    fn component_type_edges(nodes: &[FlowNode], scip: &ScipGraph) -> Vec<FlowEdge> {
        #[derive(Default)]
        struct Crossing {
            calls: BTreeSet<String>,
            types: BTreeSet<String>,
            evidence: Option<String>,
        }
        let mut grouped: BTreeMap<(String, String), Crossing> = BTreeMap::new();
        for r in &scip.refs {
            // The same references `connor check` counts as dependencies.
            let kind = r.callee_kind.as_str();
            let is_value = VALUE_KINDS.iter().any(|(k, _)| *k == kind);
            if !(r.callee_callable || TYPE_KINDS.contains(&kind) || is_value) {
                continue;
            }
            let (Some(from), Some(to)) = (
                Self::owner_of(nodes, &r.from_file),
                Self::owner_of(nodes, &r.to_file),
            ) else {
                continue;
            };
            if from == to {
                continue;
            }
            let crossing = grouped.entry((from, to)).or_default();
            if r.callee_callable {
                crossing.calls.insert(format!("{}()", r.callee_name));
            } else {
                crossing.types.insert(r.callee_name.clone());
            }
            // Refs are sorted, so the first one seen is stable.
            crossing
                .evidence
                .get_or_insert_with(|| format!("{}:{}", r.from_file, r.line));
        }
        grouped
            .into_iter()
            .map(|((from, to), c)| FlowEdge {
                from,
                to,
                kind: "data-flow".to_string(),
                label: Self::summarize(&c.calls, 3).or_else(|| Self::summarize(&c.types, 3)),
                evidence: c.evidence,
                inferred: false,
                data_type: Self::summarize(&c.types, 4),
            })
            .collect()
    }

    /// Client -> server edges where a TS string literal matches a Rust route path.
    /// Marked inferred: the match is textual, the HTTP hop is not resolved.
    fn http_edges(workspace_root: &Path, nodes: &[FlowNode]) -> Vec<FlowEdge> {
        let routes = Self::extract_routes(workspace_root);
        if routes.is_empty() {
            return Vec::new();
        }
        let mut files = Vec::new();
        Self::collect_files(workspace_root, TS_EXTS, 0, &mut files);
        files.sort();
        let mut grouped: BTreeMap<(String, String), (BTreeSet<String>, String)> = BTreeMap::new();
        for file in files {
            let rel = Self::rel_path(workspace_root, &file);
            for (line, literal) in Self::path_literals(&file) {
                for route in &routes {
                    if !Self::path_matches(&literal, &route.path) {
                        continue;
                    }
                    let (Some(from), Some(to)) = (
                        Self::owner_of(nodes, &rel),
                        Self::owner_of(nodes, &route.file),
                    ) else {
                        continue;
                    };
                    if from == to {
                        continue;
                    }
                    let entry = grouped
                        .entry((from, to))
                        .or_insert_with(|| (BTreeSet::new(), format!("{rel}:{line}")));
                    entry.0.insert(format!("{} {}", route.method, route.path));
                }
            }
        }
        grouped
            .into_iter()
            .map(|((from, to), (matched, evidence))| FlowEdge {
                from,
                to,
                kind: "data-flow".to_string(),
                label: Self::summarize(&matched, 3),
                evidence: Some(evidence),
                inferred: true,
                data_type: Some("HTTP JSON".to_string()),
            })
            .collect()
    }

    /// Quoted literals that start with `/`, as `(1-based line, path with `*` for params)`.
    fn path_literals(path: &Path) -> Vec<(u32, String)> {
        if std::fs::metadata(path).map_or(true, |m| m.len() > MAX_READ_BYTES) {
            return Vec::new();
        }
        let Ok(text) = std::fs::read_to_string(path) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (idx, line) in text.lines().enumerate() {
            let mut rest = line;
            while let Some(start) = rest.find(['\'', '"', '`']) {
                let quote = rest[start..].chars().next().unwrap_or('"');
                let body = &rest[start + 1..];
                let Some(end) = body.find(quote) else { break };
                let literal = &body[..end];
                if literal.starts_with('/') && !literal.contains(' ') {
                    out.push((idx as u32 + 1, Self::normalize_path(literal)));
                }
                rest = &body[end + 1..];
            }
        }
        out
    }

    /// Drops query and fragment; replaces `${..}`, `{..}`, and `:param` segments with `*`.
    fn normalize_path(raw: &str) -> String {
        let path = raw.split(['?', '#']).next().unwrap_or(raw);
        path.split('/')
            .map(|seg| {
                if seg.contains("${") || seg.starts_with('{') || seg.starts_with(':') {
                    "*"
                } else {
                    seg
                }
            })
            .collect::<Vec<_>>()
            .join("/")
    }

    /// True when the route's segments match the tail of the literal's segments.
    fn path_matches(literal: &str, route: &str) -> bool {
        let route = Self::normalize_path(route);
        let lit: Vec<&str> = literal.split('/').filter(|s| !s.is_empty()).collect();
        let rt: Vec<&str> = route.split('/').filter(|s| !s.is_empty()).collect();
        if rt.is_empty() || rt.len() > lit.len() {
            return false;
        }
        lit[lit.len() - rt.len()..]
            .iter()
            .zip(&rt)
            .all(|(l, r)| l == r || *l == "*" || *r == "*")
    }

    // --- Mode 2: functions ----------------------------------------------

    fn build_functions(workspace_root: &Path, scip: &ScipIndex) -> BuiltGraph {
        let scip = match scip.load(workspace_root) {
            Ok(graph) => graph,
            Err(err) => {
                return (
                    Vec::new(),
                    Vec::new(),
                    "scip-unavailable".to_string(),
                    Some(format!(
                        "SCIP unavailable ({err}). Install rust-analyzer and run `npm install` in the frontend, then retry. No facts were guessed."
                    )),
                );
            }
        };
        let mut nodes: Vec<FlowNode> = scip
            .symbols
            .iter()
            .filter(|s| s.callable)
            .map(|s| {
                let entry = (s.name == "main" && s.file.ends_with(".rs"))
                    || ScipHelpers::source_line(workspace_root, &s.file, s.line)
                        .starts_with("export default");
                FlowNode {
                    id: s.id.clone(),
                    slug: s.id.clone(),
                    folder: s.file.clone(),
                    parent: Some(GraphScanHelpers::slug_for(&s.file)),
                    title: s.name.clone(),
                    one_liner: if s.signature.is_empty() {
                        format!("{} at {}:{}", s.kind, s.file, s.line)
                    } else {
                        s.signature.clone()
                    },
                    paragraph: format!("{} at {}:{}", s.kind, s.file, s.line),
                    spec: Vec::new(),
                    has_agents_md: false,
                    has_connor_file: false,
                    status: Default::default(),
                    freshness: Default::default(),
                    x: 0.0,
                    y: 0.0,
                    kind: s.kind.clone(),
                    line: Some(s.line),
                    language: Self::language_for(&s.file),
                    child_count: 0,
                    loc: 0,
                    signature: (!s.signature.is_empty()).then(|| s.signature.clone()),
                    entry,
                    role: None,
                }
            })
            .collect();
        let mut edges: Vec<FlowEdge> = scip
            .calls()
            .filter_map(|c| {
                Some(FlowEdge {
                    from: c.from_id.clone()?,
                    to: c.to_id.clone(),
                    kind: "call".to_string(),
                    label: Some(c.callee_name.clone()),
                    evidence: Some(format!("{}:{}", c.from_file, c.line)),
                    inferred: false,
                    data_type: (!c.callee_signature.is_empty()).then(|| c.callee_signature.clone()),
                })
            })
            .collect();
        // HTTP routes are the entry points; each links to its handler in the same file.
        let handler_ids: BTreeMap<(&str, &str), &str> = scip
            .symbols
            .iter()
            .filter(|s| s.callable)
            .map(|s| ((s.file.as_str(), s.name.as_str()), s.id.as_str()))
            .collect();
        for route in Self::extract_routes(workspace_root) {
            let id = format!("route::{} {}", route.method, route.path);
            let handler = handler_ids
                .get(&(route.file.as_str(), route.handler.as_str()))
                .copied();
            nodes.push(FlowNode {
                id: id.clone(),
                slug: id.clone(),
                folder: route.file.clone(),
                parent: None,
                title: format!("{} {}", route.method, route.path),
                one_liner: format!("HTTP route -> {}", route.handler),
                paragraph: format!(
                    "HTTP route {} {} handled by {} ({}:{}).",
                    route.method, route.path, route.handler, route.file, route.line
                ),
                spec: Vec::new(),
                has_agents_md: false,
                has_connor_file: false,
                status: Default::default(),
                freshness: Default::default(),
                x: 0.0,
                y: 0.0,
                kind: "route".to_string(),
                line: Some(route.line),
                language: Some("Rust".to_string()),
                child_count: 0,
                loc: 0,
                signature: Some(format!(
                    "{} {} -> {}",
                    route.method, route.path, route.handler
                )),
                entry: true,
                role: None,
            });
            if let Some(handler) = handler {
                edges.push(FlowEdge {
                    from: id,
                    to: handler.to_string(),
                    kind: "call".to_string(),
                    label: Some(route.handler.clone()),
                    evidence: Some(format!("{}:{}", route.file, route.line)),
                    inferred: false,
                    data_type: None,
                });
            }
        }
        let warning = (!scip.warnings.is_empty()).then(|| scip.warnings.join("; "));
        (nodes, edges, "scip".to_string(), warning)
    }

    /// Finds Axum `.route("/path", get(handler).post(handler))` calls with tree-sitter,
    /// one entry per method. Sorted.
    pub fn extract_routes(workspace_root: &Path) -> Vec<RouteDef> {
        let mut files = Vec::new();
        Self::collect_files(workspace_root, RUST_EXTS, 0, &mut files);
        let mut parser = tree_sitter::Parser::new();
        if parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
            .is_err()
        {
            return Vec::new();
        }
        let mut routes = Vec::new();
        for file in files {
            let Ok(source) = std::fs::read_to_string(&file) else {
                continue;
            };
            if !source.contains(".route(") {
                continue;
            }
            let Some(tree) = parser.parse(&source, None) else {
                continue;
            };
            let rel = Self::rel_path(workspace_root, &file);
            let mut scan = RouteScan {
                source: &source,
                file: &rel,
                routes: Vec::new(),
                nests: Vec::new(),
            };
            scan.walk(tree.root_node(), None);
            routes.extend(scan.prefixed());
        }
        routes.sort();
        routes.dedup();
        routes
    }

    fn walk_method_handlers(
        node: tree_sitter::Node<'_>,
        source: &str,
        out: &mut Vec<(String, String)>,
    ) {
        let text = |n: tree_sitter::Node<'_>| n.utf8_text(source.as_bytes()).unwrap_or("");
        if node.kind() == "call_expression"
            && let Some(function) = node.child_by_field_name("function")
        {
            let method = match function.kind() {
                "identifier" => Some(text(function)),
                "field_expression" => function.child_by_field_name("field").map(text),
                "scoped_identifier" => function.child_by_field_name("name").map(text),
                _ => None,
            };
            let handler = node.child_by_field_name("arguments").and_then(|args| {
                let mut cursor = args.walk();
                let first = args.named_children(&mut cursor).next()?;
                match first.kind() {
                    "identifier" => Some(text(first)),
                    "scoped_identifier" => first.child_by_field_name("name").map(text),
                    _ => None,
                }
            });
            if let (Some(method), Some(handler)) = (method, handler)
                && ROUTE_METHODS.contains(&method)
            {
                out.push((method.to_uppercase(), handler.to_string()));
            }
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            Self::walk_method_handlers(child, source, out);
        }
    }

    // --- Trace -----------------------------------------------------------

    pub fn trace(graph: &VersionedGraph, from: &str) -> Result<TraceResult, BackendError> {
        let node_by_id: BTreeMap<&str, &FlowNode> =
            graph.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
        if !node_by_id.contains_key(from) {
            return Err(BackendError::NotFound {
                item: format!("node {from}"),
            });
        }
        let mut adjacency: BTreeMap<&str, Vec<&FlowEdge>> = BTreeMap::new();
        for edge in &graph.edges {
            if edge.kind == "call" || edge.kind == "data-flow" || edge.kind == "dependency" {
                adjacency.entry(edge.from.as_str()).or_default().push(edge);
            }
        }
        for neighbours in adjacency.values_mut() {
            neighbours.sort_by(|a, b| (&a.to, &a.kind, &a.label).cmp(&(&b.to, &b.kind, &b.label)));
        }
        let mut visited: BTreeSet<String> = BTreeSet::new();
        let mut order = Vec::new();
        let mut used_edges: Vec<FlowEdge> = Vec::new();
        let mut queue = VecDeque::from([from.to_string()]);
        visited.insert(from.to_string());
        while let Some(current) = queue.pop_front() {
            order.push(current.clone());
            if let Some(next_edges) = adjacency.get(current.as_str()) {
                for edge in next_edges {
                    if visited.insert(edge.to.clone()) {
                        used_edges.push((*edge).clone());
                        queue.push_back(edge.to.clone());
                    }
                }
            }
        }
        let nodes = order
            .iter()
            .filter_map(|id| node_by_id.get(id.as_str()).map(|n| (*n).clone()))
            .collect();
        Ok(TraceResult {
            from: from.to_string(),
            order,
            nodes,
            edges: used_edges,
        })
    }

    // --- Layout persistence ----------------------------------------------

    /// Per-user chart positions; local state under the git-ignored `.connor-state/`.
    pub fn layout_path(workspace_root: &Path) -> PathBuf {
        workspace_root.join(".connor-state/layout.json")
    }

    pub fn load_layout(workspace_root: &Path, mode: GraphMode) -> BTreeMap<String, (f64, f64)> {
        let Ok(text) = std::fs::read_to_string(Self::layout_path(workspace_root)) else {
            return BTreeMap::new();
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            return BTreeMap::new();
        };
        let mut out = BTreeMap::new();
        if let Some(map) = value.get(mode.as_str()).and_then(Value::as_object) {
            for (id, pos) in map {
                if let (Some(x), Some(y)) = (
                    pos.get("x").and_then(Value::as_f64),
                    pos.get("y").and_then(Value::as_f64),
                ) {
                    out.insert(id.clone(), (x, y));
                }
            }
        }
        out
    }

    /// Merges positions into the mode's saved layout and drops ids no longer in the graph.
    /// Callers serialize writes.
    pub fn save_layout(request: &LayoutSaveRequest<'_>) -> Result<(), BackendError> {
        let LayoutSaveRequest {
            workspace_root,
            mode,
            positions,
            valid_ids,
            replace,
        } = *request;
        let path = Self::layout_path(workspace_root);
        let mut root_value: Value = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_else(|| json!({}));
        let mut merged = if replace {
            BTreeMap::new()
        } else {
            Self::load_layout(workspace_root, mode)
        };
        merged.extend(positions.clone());
        merged.retain(|id, _| valid_ids.contains(id));
        let map: Value = merged
            .iter()
            .map(|(id, (x, y))| (id.clone(), json!({ "x": x, "y": y })))
            .collect::<serde_json::Map<_, _>>()
            .into();
        if let Some(obj) = root_value.as_object_mut() {
            obj.insert(mode.as_str().to_string(), map);
        }
        let text =
            serde_json::to_string_pretty(&root_value).map_err(|err| BackendError::Jsonc {
                path: path.display().to_string(),
                reason: err.to_string(),
            })?;
        AtomicFile::write(&path, format!("{text}\n").as_bytes()).map_err(|source| {
            BackendError::Io {
                path: path.display().to_string(),
                source,
            }
        })
    }

    // --- Archify export ----------------------------------------------------

    /// Archify JSON for the shared standalone HTML renderer.
    /// `files` maps to architecture; `components` and `functions` map to
    /// dataflow. The functions graph is rolled up to file level so the
    /// export stays legible.
    pub fn archify_json(graph: &VersionedGraph) -> Value {
        if graph.mode == "files" {
            Self::archify_architecture(graph)
        } else {
            Self::archify_dataflow(graph)
        }
    }

    fn archify_truncate(text: &str, max_chars: usize) -> String {
        if text.chars().count() <= max_chars {
            return text.to_string();
        }
        let mut out: String = text.chars().take(max_chars).collect();
        out.push_str("...");
        out
    }

    /// Area name: the first two folder segments (`apps/backend`, `crates/foo`).
    fn archify_area(folder: &str) -> String {
        let segments: Vec<&str> = folder
            .split('/')
            .filter(|s| !s.is_empty() && *s != ".")
            .take(2)
            .collect();
        if segments.is_empty() {
            "Root".to_string()
        } else {
            segments.join("/")
        }
    }

    /// `frontend` for TS/JS files and folders with a `package.json`, else `backend`.
    fn archify_type(graph: &VersionedGraph, folder: &str) -> &'static str {
        let is_web_file = Path::new(folder)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| TS_EXTS.contains(&e));
        let has_package = Path::new(&graph.workspace_root)
            .join(folder)
            .join("package.json")
            .exists();
        if is_web_file || has_package {
            "frontend"
        } else {
            "backend"
        }
    }

    fn archify_id(raw: &str, used: &mut BTreeSet<String>) -> String {
        let mut id: String = raw
            .to_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        id = id.trim_matches('-').to_string();
        if id.is_empty() || id.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            id = format!("n-{id}");
        }
        while id.len() > 1 && id.ends_with('-') {
            id.pop();
        }
        let mut candidate = id.clone();
        let mut n = 2;
        while !used.insert(candidate.clone()) {
            candidate = format!("{id}-{n}");
            n += 1;
        }
        candidate
    }

    fn archify_architecture(graph: &VersionedGraph) -> Value {
        let cols = (graph.nodes.len() as f64).sqrt().ceil().clamp(1.0, 12.0) as usize;
        let mut used = BTreeSet::new();
        let mut id_map: BTreeMap<String, String> = BTreeMap::new();
        let mut components = Vec::new();
        for (i, node) in graph.nodes.iter().enumerate() {
            let aid = Self::archify_id(&node.id, &mut used);
            id_map.insert(node.id.clone(), aid.clone());
            components.push(json!({
                "id": aid,
                "type": Self::archify_type(graph, &node.folder),
                "label": Self::archify_truncate(&node.title, 32),
                "sublabel": Self::archify_truncate(&node.folder, 40),
                "row": i / cols,
                "col": i % cols,
                "size": [290, 100],
            }));
        }
        let mut seen = BTreeSet::new();
        let connections: Vec<Value> = graph
            .edges
            .iter()
            .filter(|e| e.kind != "contains")
            .filter_map(|e| {
                let from = id_map.get(&e.from)?;
                let to = id_map.get(&e.to)?;
                if from == to || !seen.insert((from.clone(), to.clone())) {
                    return None;
                }
                Some(json!({
                    "from": from,
                    "to": to,
                    "label": Self::archify_truncate(&e.label.clone().unwrap_or_default(), 32),
                    "variant": if e.inferred { "dashed" } else { "default" },
                }))
            })
            .collect();
        json!({
            "schema_version": 1,
            "diagram_type": "architecture",
            "meta": {
                "title": format!("Connor {} graph", graph.mode),
                "quality_profile": "standard",
            },
            "layout": { "mode": "grid", "cols": cols, "cellW": 310, "cellH": 120 },
            "components": components,
            "connections": connections,
            "cards": [{
                "dot": "cyan",
                "title": "Source",
                "items": [format!("Deterministic graph at commit {}", graph.commit), format!("Mode: {}", graph.mode)],
            }],
        })
    }

    fn archify_dataflow(graph: &VersionedGraph) -> Value {
        // Roll the functions graph up to one node per file; component
        // nodes are already coarse enough to use directly.
        let rollup = graph.mode == "functions";
        let mut file_of: BTreeMap<String, String> = BTreeMap::new();
        let mut units: Vec<(String, String, String)> = Vec::new();
        let mut unit_seen = BTreeSet::new();
        for node in &graph.nodes {
            let (unit_id, label, folder) = if rollup {
                (
                    GraphScanHelpers::slug_for(&node.folder),
                    node.folder.clone(),
                    node.folder.clone(),
                )
            } else {
                (node.id.clone(), node.title.clone(), node.folder.clone())
            };
            file_of.insert(node.id.clone(), unit_id.clone());
            if unit_seen.insert(unit_id.clone()) {
                units.push((unit_id, label, folder));
            }
        }
        units.sort();
        // The dataflow renderer supports at most 5 stages x 5 rows.
        // Keep the 25 units with the most edges (ties by id), in id order.
        if units.len() > 25 {
            let mut degree: BTreeMap<String, usize> = BTreeMap::new();
            for e in &graph.edges {
                if let (Some(f), Some(t)) = (file_of.get(&e.from), file_of.get(&e.to)) {
                    *degree.entry(f.clone()).or_insert(0) += 1;
                    *degree.entry(t.clone()).or_insert(0) += 1;
                }
            }
            let mut ranked: Vec<String> = units.iter().map(|(id, _, _)| id.clone()).collect();
            ranked.sort_by(|a, b| degree.get(b).cmp(&degree.get(a)).then_with(|| a.cmp(b)));
            ranked.truncate(25);
            let keep: BTreeSet<String> = ranked.into_iter().collect();
            units.retain(|(id, _, _)| keep.contains(id));
            units.sort();
        }
        let stage_count = if units.len() > 1 {
            units.len().div_ceil(5).clamp(2, 5)
        } else {
            1
        };
        let per_stage = units.len().div_ceil(stage_count).max(1);
        let stage_names: Vec<String> = (0..stage_count)
            .filter_map(|s| {
                let first = units.get((s * per_stage).min(units.len().saturating_sub(1)))?;
                Some(format!("{} {}", Self::archify_area(&first.2), s + 1))
            })
            .collect();
        let mut used = BTreeSet::new();
        let mut id_map: BTreeMap<String, String> = BTreeMap::new();
        let mut stage_of: BTreeMap<String, usize> = BTreeMap::new();
        let mut row_of: BTreeMap<String, usize> = BTreeMap::new();
        let mut nodes = Vec::new();
        for (i, (unit_id, label, folder)) in units.iter().enumerate() {
            let aid = Self::archify_id(unit_id, &mut used);
            id_map.insert(unit_id.clone(), aid.clone());
            stage_of.insert(unit_id.clone(), i / per_stage);
            row_of.insert(unit_id.clone(), i % per_stage);
            let short = label.rsplit('/').next().unwrap_or(label);
            nodes.push(json!({
                "id": aid,
                "type": Self::archify_type(graph, folder),
                "label": Self::archify_truncate(short, 20),
                "sublabel": Self::archify_truncate(folder, 24),
                "stage": i / per_stage,
                "row": i % per_stage,
                "width": 150,
            }));
        }
        let mut counts: BTreeMap<(String, String), (usize, bool)> = BTreeMap::new();
        for e in &graph.edges {
            if !rollup && e.kind == "contains" {
                continue;
            }
            let (Some(from), Some(to)) = (file_of.get(&e.from), file_of.get(&e.to)) else {
                continue;
            };
            if from == to {
                continue;
            }
            let entry = counts
                .entry((from.clone(), to.clone()))
                .or_insert((0, false));
            entry.0 += 1;
            entry.1 = entry.1 || e.inferred;
        }
        // Adjacent forward flows only: longer, same-stage, and backward
        // flows cross unrelated nodes in the renderer's fixed grid.
        // Short labels fit the inter-stage channel; full signatures stay in the graph JSON.
        const ROW_YS: [i64; 5] = [128, 242, 356, 470, 584];
        let mut label_ranks: BTreeMap<(usize, i64), usize> = BTreeMap::new();
        let flows: Vec<Value> = counts
            .iter()
            .filter_map(|((from, to), (count, inferred))| {
                let (sf, rf) = (*stage_of.get(from)?, *row_of.get(from)?);
                let (st, rt) = (*stage_of.get(to)?, *row_of.get(to)?);
                if st != sf + 1 {
                    return None;
                }
                let base_y = i64::midpoint(ROW_YS[rf.min(4)], ROW_YS[rt.min(4)]) + 29;
                let rank = label_ranks.entry((sf, base_y)).or_insert(0);
                let label_dy = [0, 36, -36, 72, -72, 108, -108][(*rank).min(6)];
                *rank += 1;
                let label_at = [100 + (sf as i64) * 215 + 107, base_y + label_dy];
                let text = match (rollup, *count) {
                    (true, _) => format!("{count} calls"),
                    (false, 1) => "link".to_string(),
                    (false, _) => format!("{count} links"),
                };
                Some(json!({
                    "from": id_map.get(from)?,
                    "to": id_map.get(to)?,
                    "label": text,
                    "variant": if *inferred { "dashed" } else { "default" },
                    "labelAt": label_at,
                }))
            })
            .collect();
        let stages: Vec<Value> = stage_names
            .iter()
            .map(|label| json!({ "label": label }))
            .collect();
        json!({
            "schema_version": 1,
            "diagram_type": "dataflow",
            "meta": {
                "title": format!("Connor {} graph", graph.mode),
                "quality_profile": "standard",
                "viewBox": [1250, 720],
            },
            "stages": stages,
            "nodes": nodes,
            "flows": flows,
            "cards": [{
                "dot": "cyan",
                "title": "Source",
                "items": [format!("Deterministic graph at commit {}", graph.commit), "Edge labels are crossing signatures".to_string()],
            }],
        })
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LayoutSaveInput {
    pub positions: BTreeMap<String, (f64, f64)>,
    /// Replace this mode's saved positions instead of merging (`{}` + replace = reset).
    #[serde(default)]
    pub replace: bool,
}

/// One file's route scan. Routes are tagged with the `let` binding that built them, and
/// `.nest("/prefix", binding)` calls are keyed by the same binding name.
struct RouteScan<'a> {
    source: &'a str,
    file: &'a str,
    routes: Vec<(Option<String>, RouteDef)>,
    nests: Vec<(String, String)>,
}

impl RouteScan<'_> {
    /// `owner` is the nearest enclosing `let <ident> = ...` binding, if any.
    fn walk(&mut self, node: tree_sitter::Node<'_>, owner: Option<&str>) {
        let source = self.source;
        let text = |n: tree_sitter::Node<'_>| n.utf8_text(source.as_bytes()).unwrap_or("");
        let binding = (node.kind() == "let_declaration")
            .then(|| node.child_by_field_name("pattern"))
            .flatten()
            .filter(|p| p.kind() == "identifier")
            .map(text);
        let owner = binding.or(owner);
        if node.kind() == "call_expression"
            && let Some(function) = node.child_by_field_name("function")
            && function.kind() == "field_expression"
            && let Some(args) = node.child_by_field_name("arguments")
        {
            let method = function.child_by_field_name("field").map(text);
            let mut cursor = args.walk();
            let named: Vec<_> = args.named_children(&mut cursor).collect();
            match (method, named.as_slice()) {
                (Some("route"), [path_node, handler_node, ..])
                    if path_node.kind() == "string_literal" =>
                {
                    let path = text(*path_node).trim_matches('"').to_string();
                    let mut handlers = Vec::new();
                    GraphHelpers::walk_method_handlers(*handler_node, source, &mut handlers);
                    for (method, handler) in handlers {
                        self.routes.push((
                            owner.map(str::to_string),
                            RouteDef {
                                file: self.file.to_string(),
                                line: path_node.start_position().row as u32 + 1,
                                path: path.clone(),
                                method,
                                handler,
                            },
                        ));
                    }
                }
                (Some("nest"), [path_node, router_node, ..])
                    if path_node.kind() == "string_literal"
                        && router_node.kind() == "identifier" =>
                {
                    self.nests.push((
                        text(*router_node).to_string(),
                        text(*path_node).trim_matches('"').to_string(),
                    ));
                }
                _ => {}
            }
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.walk(child, owner);
        }
    }

    /// Routes with the `.nest` prefix of their binding applied (same file, one level).
    fn prefixed(self) -> Vec<RouteDef> {
        let Self { routes, nests, .. } = self;
        routes
            .into_iter()
            .map(|(owner, mut route)| {
                if let Some((_, prefix)) = owner
                    .as_deref()
                    .and_then(|o| nests.iter().find(|(name, _)| name == o))
                {
                    route.path = Self::join_prefix(prefix, &route.path);
                }
                route
            })
            .collect()
    }

    /// Applies an Axum `.nest` prefix: `("/api", "/graph")` -> `/api/graph`.
    fn join_prefix(prefix: &str, path: &str) -> String {
        let base = prefix.trim_end_matches('/');
        if path == "/" && !base.is_empty() {
            base.to_string()
        } else {
            format!("{base}{path}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "connor-graph-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("crates/a/src")).unwrap();
        std::fs::create_dir_all(dir.join("crates/b/src")).unwrap();
        std::fs::create_dir_all(dir.join("web/src")).unwrap();
        std::fs::write(
            dir.join("crates/a/Cargo.toml"),
            "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\nb = { path = \"../b\" }\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("crates/b/Cargo.toml"),
            "[package]\nname = \"b\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        for folder in ["crates/a", "crates/b", "web"] {
            std::fs::write(
                dir.join(folder).join(".connor.jsonc"),
                "{ \"title\": \"T\", \"oneLiner\": \"O\" }",
            )
            .unwrap();
        }
        std::fs::write(dir.join("crates/a/src/lib.rs"), "pub fn a() { b::b(); }\n").unwrap();
        std::fs::write(dir.join("crates/b/src/lib.rs"), "pub fn b() {}\n").unwrap();
        // rustfmt splits long `.route(` calls; both forms must be found.
        std::fs::write(
            dir.join("crates/a/src/routes.rs"),
            "fn router() {\n    Router::new()\n        .route(\"/things\", get(Self::list_things))\n        .route(\n            \"/things/{id}\",\n            get(Self::get_thing).post(save_thing),\n        );\n}\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("web/src/api.ts"),
            "export const one = (id: string) => fetch(`/api/things/${id}?x=1`);\n",
        )
        .unwrap();
        dir
    }

    fn build(dir: &Path, mode: GraphMode) -> VersionedGraph {
        GraphHelpers::build(dir, mode, &ScipIndex::without_indexers()).unwrap()
    }

    #[test]
    fn components_are_connor_folders_only() {
        let dir = fixture();
        std::fs::create_dir_all(dir.join("tools/gen/src")).unwrap();
        std::fs::write(dir.join("tools/gen/Cargo.toml"), "[package]\n").unwrap();
        std::fs::create_dir_all(dir.join("crates/a/src/inner")).unwrap();
        std::fs::write(dir.join("crates/a/src/inner/mod.rs"), "").unwrap();
        let graph = build(&dir, GraphMode::Components);
        let mut folders: Vec<&str> = graph.nodes.iter().map(|n| n.folder.as_str()).collect();
        folders.sort_unstable();
        assert_eq!(folders, [".", "crates/a", "crates/b", "web"]);
        let role = |f: &str| {
            graph
                .nodes
                .iter()
                .find(|n| n.folder == f)
                .and_then(|n| n.role.clone())
        };
        assert_eq!(role(".").as_deref(), Some("root"));
        assert_eq!(role("crates/a").as_deref(), Some("rust-crate"));
        assert_eq!(role("web").as_deref(), Some("folder"));
    }

    #[test]
    fn components_carry_declared_uses_apart_from_code_edges() {
        let dir = fixture();
        std::fs::write(
            dir.join("crates/a/.connor.md"),
            "# a\n\n```connor\ncomponent crates/a\nuses crates/b, web, missing/folder\n```\n",
        )
        .unwrap();
        let graph = build(&dir, GraphMode::Components);
        let declared: Vec<(&str, &str, &str)> = graph
            .declared
            .iter()
            .map(|e| {
                (
                    e.from.as_str(),
                    e.to.as_str(),
                    e.evidence.as_deref().unwrap_or(""),
                )
            })
            .collect();
        assert_eq!(
            declared,
            [
                ("crates__a", "crates__b", "crates/a/.connor.md:5"),
                ("crates__a", "web", "crates/a/.connor.md:5"),
            ]
        );
        assert!(graph.edges.iter().all(|e| e.kind != "uses"));
        assert!(build(&dir, GraphMode::Files).declared.is_empty());
    }

    fn component(folder: &str) -> FlowNode {
        FlowNode {
            id: format!("id:{folder}"),
            slug: folder.replace('/', "-"),
            folder: folder.to_string(),
            parent: None,
            title: folder.to_string(),
            one_liner: String::new(),
            paragraph: String::new(),
            spec: Vec::new(),
            has_agents_md: false,
            has_connor_file: true,
            status: Default::default(),
            freshness: Default::default(),
            x: 0.0,
            y: 0.0,
            kind: "folder".to_string(),
            line: None,
            language: None,
            child_count: 0,
            loc: 0,
            signature: None,
            entry: false,
            role: None,
        }
    }

    fn reference(from_file: &str, to_file: &str, kind: &str) -> crate::scip::ScipRef {
        crate::scip::ScipRef {
            from_id: None,
            to_id: "s".to_string(),
            from_file: from_file.to_string(),
            to_file: to_file.to_string(),
            line: 1,
            callee_name: "LIMIT".to_string(),
            callee_signature: String::new(),
            callee_kind: kind.to_string(),
            callee_callable: false,
            from_test: false,
        }
    }

    #[test]
    fn a_constant_only_reference_draws_a_component_edge() {
        let nodes = [component("a"), component("b")];
        let graph = ScipGraph {
            refs: vec![reference("a/x.rs", "b/y.rs", "Constant")],
            ..ScipGraph::default()
        };
        let edges = GraphHelpers::component_type_edges(&nodes, &graph);
        assert_eq!(edges.len(), 1, "{edges:?}");
        assert_eq!(
            (edges[0].from.as_str(), edges[0].to.as_str()),
            ("id:a", "id:b")
        );
    }

    #[test]
    fn a_parent_into_its_child_is_not_a_dependency_edge() {
        let nodes = [component("a"), component("a/inner"), component("c")];
        let edge = |from: &str, to: &str, kind: &str| FlowEdge {
            from: format!("id:{from}"),
            to: format!("id:{to}"),
            kind: kind.to_string(),
            label: None,
            evidence: None,
            inferred: false,
            data_type: None,
        };
        let mut edges = vec![
            edge("a", "a/inner", "data-flow"),
            edge("a/inner", "a", "data-flow"),
            edge("a", "a/inner", "contains"),
            edge("a", "c", "dependency"),
        ];
        GraphHelpers::keep_dependency_edges(&nodes, &mut edges);
        let kept: Vec<(&str, &str, &str)> = edges
            .iter()
            .map(|e| (e.from.as_str(), e.to.as_str(), e.kind.as_str()))
            .collect();
        assert_eq!(
            kept,
            [
                ("id:a/inner", "id:a", "data-flow"),
                ("id:a", "id:a/inner", "contains"),
                ("id:a", "id:c", "dependency"),
            ]
        );
    }

    #[test]
    fn graph_is_deterministic() {
        let dir = fixture();
        for mode in [GraphMode::Files, GraphMode::Components] {
            let first = build(&dir, mode);
            let second = build(&dir, mode);
            assert_eq!(
                serde_json::to_string(&first).unwrap(),
                serde_json::to_string(&second).unwrap(),
                "mode {} must be byte-identical across runs",
                mode.as_str()
            );
            assert!(
                first.nodes.windows(2).all(|w| w[0].id <= w[1].id),
                "nodes must be sorted"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn routes_are_extracted() {
        let dir = fixture();
        let routes: Vec<(String, String, String)> = GraphHelpers::extract_routes(&dir)
            .into_iter()
            .map(|r| (r.method, r.path, r.handler))
            .collect();
        let expected = [
            ("GET", "/things", "list_things"),
            ("GET", "/things/{id}", "get_thing"),
            ("POST", "/things/{id}", "save_thing"),
        ];
        for (method, path, handler) in expected {
            assert!(
                routes.contains(&(method.to_string(), path.to_string(), handler.to_string())),
                "missing {method} {path} -> {handler} in {routes:?}"
            );
        }
        assert_eq!(routes.len(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn routes_get_nest_prefix() {
        let dir = std::env::temp_dir().join(format!("connor-nest-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("src/routes.rs"),
            "fn build() {\n    let api = Router::new().route(\"/graph\", get(Self::get_repo_graph));\n    let app = Router::new().nest(\"/api\", api).route(\"/root\", get(root));\n}\n",
        )
        .unwrap();
        let routes: Vec<(String, String)> = GraphHelpers::extract_routes(&dir)
            .into_iter()
            .map(|r| (r.method, r.path))
            .collect();
        assert!(
            routes.contains(&("GET".to_string(), "/api/graph".to_string())),
            "nested route must get /api prefix: {routes:?}"
        );
        assert!(
            routes.contains(&("GET".to_string(), "/root".to_string())),
            "unnested route must keep its path: {routes:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nest_prefix_joins_cleanly() {
        assert_eq!(RouteScan::join_prefix("/api", "/graph"), "/api/graph");
        assert_eq!(RouteScan::join_prefix("/api/", "/graph"), "/api/graph");
        assert_eq!(RouteScan::join_prefix("/api", "/"), "/api");
        assert_eq!(RouteScan::join_prefix("/", "/x"), "/x");
    }

    #[test]
    fn http_paths_match_routes() {
        assert!(GraphHelpers::path_matches(
            &GraphHelpers::normalize_path("/api/things/${id}?x=1"),
            "/things/{id}"
        ));
        assert!(GraphHelpers::path_matches("/api/graph", "/graph"));
        assert!(!GraphHelpers::path_matches("/api/graphs", "/graph"));
        assert!(!GraphHelpers::path_matches("/api/graph", "/"));
    }

    #[test]
    fn trace_is_breadth_first_and_sorted() {
        let node = |id: &str| FlowNode {
            id: id.to_string(),
            slug: id.to_string(),
            folder: ".".to_string(),
            parent: None,
            title: id.to_string(),
            one_liner: String::new(),
            paragraph: String::new(),
            spec: Vec::new(),
            has_agents_md: false,
            has_connor_file: false,
            status: Default::default(),
            freshness: Default::default(),
            x: 0.0,
            y: 0.0,
            kind: "fn".to_string(),
            line: None,
            language: None,
            child_count: 0,
            loc: 0,
            signature: None,
            entry: false,
            role: None,
        };
        let edge = |from: &str, to: &str| FlowEdge {
            from: from.to_string(),
            to: to.to_string(),
            kind: "call".to_string(),
            label: None,
            evidence: None,
            inferred: false,
            data_type: None,
        };
        let graph = VersionedGraph {
            version: 1,
            snapshot: None,
            mode: "functions".to_string(),
            commit: "test".to_string(),
            workspace_root: ".".to_string(),
            nodes: vec![node("a"), node("b"), node("c"), node("d")],
            edges: vec![
                edge("a", "c"),
                edge("a", "b"),
                edge("b", "d"),
                edge("c", "d"),
            ],
            source: "test".to_string(),
            warning: None,
            declared: Vec::new(),
            facts: BTreeMap::new(),
        };
        let trace = GraphHelpers::trace(&graph, "a").unwrap();
        assert_eq!(trace.order, vec!["a", "b", "c", "d"]);
        assert!(GraphHelpers::trace(&graph, "missing").is_err());
    }

    #[test]
    fn archify_exports_fit_renderer_limits() {
        let dir = fixture();
        for mode in [GraphMode::Files, GraphMode::Components] {
            let graph = build(&dir, mode);
            let value = GraphHelpers::archify_json(&graph);
            if mode == GraphMode::Files {
                assert_eq!(value["diagram_type"], "architecture");
                for c in value["components"].as_array().unwrap() {
                    assert!(c.get("row").is_some() && c.get("col").is_some());
                    assert!(c["label"].as_str().unwrap().chars().count() <= 39);
                }
            } else {
                assert_eq!(value["diagram_type"], "dataflow");
                let stages = value["stages"].as_array().unwrap();
                assert!((1..=5).contains(&stages.len()), "stages: {}", stages.len());
                let nodes = value["nodes"].as_array().unwrap();
                assert!(nodes.len() <= 25, "nodes: {}", nodes.len());
                assert!(nodes.iter().all(|n| n["row"].as_u64().unwrap() <= 4));
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn layout_round_trips_and_prunes() {
        let dir = fixture();
        let mut positions = BTreeMap::new();
        positions.insert("root".to_string(), (10.0, 20.0));
        positions.insert("gone".to_string(), (1.0, 2.0));
        let valid_ids = BTreeSet::from(["root".to_string()]);
        GraphHelpers::save_layout(&LayoutSaveRequest {
            workspace_root: &dir,
            mode: GraphMode::Components,
            positions: &positions,
            valid_ids: &valid_ids,
            replace: false,
        })
        .unwrap();
        let loaded = GraphHelpers::load_layout(&dir, GraphMode::Components);
        assert_eq!(loaded.get("root"), Some(&(10.0, 20.0)));
        assert!(!loaded.contains_key("gone"));
        GraphHelpers::save_layout(&LayoutSaveRequest {
            workspace_root: &dir,
            mode: GraphMode::Components,
            positions: &BTreeMap::new(),
            valid_ids: &valid_ids,
            replace: true,
        })
        .unwrap();
        assert!(
            GraphHelpers::load_layout(&dir, GraphMode::Components).is_empty(),
            "reset"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn layout_save_replaces_the_file_and_keeps_other_modes() {
        use std::io::Read;
        let dir = std::env::temp_dir().join(format!("connor-layout-atomic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = GraphHelpers::layout_path(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let old = r#"{"files":{"f":{"x":1.0,"y":2.0}}}"#;
        std::fs::write(&path, old).unwrap();
        let mut old_reader = std::fs::File::open(&path).unwrap();

        let positions = BTreeMap::from([("root".to_string(), (10.0, 20.0))]);
        let valid_ids = BTreeSet::from(["root".to_string()]);
        GraphHelpers::save_layout(&LayoutSaveRequest {
            workspace_root: &dir,
            mode: GraphMode::Components,
            positions: &positions,
            valid_ids: &valid_ids,
            replace: false,
        })
        .unwrap();

        let mut seen = String::new();
        old_reader.read_to_string(&mut seen).unwrap();
        assert_eq!(seen, old, "the old file is replaced, not truncated");
        assert_eq!(
            GraphHelpers::load_layout(&dir, GraphMode::Files).get("f"),
            Some(&(1.0, 2.0)),
            "other modes stay"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
