//! Facts fingerprint of a component: a stable hash of the deterministic facts its
//! description depends on (code edges, files, defined symbols, manifest dependencies).
//! A component whose `.connor.jsonc` `factsHash` differs from the current fingerprint is
//! stale: its description may no longer match the code.
//!
//! Format: `edges:<count>:<hash> files:<count>:<hash> items:<count>:<hash> deps:<count>:<hash>`.
//! Each hash is the first 12 hex digits of SHA-256 over the sorted lines of that part. A
//! part that could not be read (no SCIP index) is `<name>:?` and is not compared.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::Value;

use super::GraphHelpers;
use crate::scip::ScipGraph;
use crate::scope::{FlowEdge, FlowNode, Freshness, GraphScanHelpers, META_FILE, ScopeHelpers};

/// Files listed per component at most; more are counted as one marker line.
const MAX_FACT_FILES: usize = 5000;
/// Edge kinds that are not code facts: containment and unreviewed model proposals.
const NON_FACT_KINDS: &[&str] = &["contains", "proposed"];

pub struct FactsInput<'a> {
    pub workspace_root: &'a Path,
    pub nodes: &'a mut [FlowNode],
    pub edges: &'a [FlowEdge],
    /// `None` when the code index is unavailable; symbols are then unknown.
    pub scip: Option<&'a ScipGraph>,
}

pub struct FactsHelpers;

impl FactsHelpers {
    /// Sets `freshness` on each component node and returns node id → current fingerprint.
    pub fn annotate(input: FactsInput<'_>) -> BTreeMap<String, String> {
        let FactsInput {
            workspace_root,
            nodes,
            edges,
            scip,
        } = input;
        let stored = Self::stored_hashes(workspace_root, nodes);
        let model_edges = Self::model_edges(workspace_root, nodes);
        let items = scip.map(|graph| Self::items_by_owner(nodes, graph));
        let mut facts = BTreeMap::new();
        for node in nodes.iter() {
            let fingerprint = Self::fingerprint(&[
                (
                    "edges",
                    Some(Self::edge_lines(&node.id, edges, &model_edges)),
                ),
                (
                    "files",
                    Some(Self::file_lines(workspace_root, &node.folder)),
                ),
                (
                    "items",
                    items
                        .as_ref()
                        .map(|by_owner| by_owner.get(&node.id).cloned().unwrap_or_default()),
                ),
                ("deps", Some(Self::dep_lines(workspace_root, &node.folder))),
            ]);
            facts.insert(node.id.clone(), fingerprint);
        }
        for node in nodes.iter_mut() {
            node.freshness = match (stored.get(&node.id), facts.get(&node.id)) {
                (Some(old), Some(new)) => Self::stale_reason(old, new)
                    .map_or(Freshness::Fresh, |reason| Freshness::Stale { reason }),
                _ => Freshness::Unreviewed,
            };
        }
        facts
    }

    /// Why `current` differs from `stored`, or `None` when they agree on every part both
    /// know. Example: "edges 3→4, files changed".
    pub fn stale_reason(stored: &str, current: &str) -> Option<String> {
        if stored == current {
            return None;
        }
        let old = Self::parts(stored);
        let new = Self::parts(current);
        if old.is_empty() || new.is_empty() {
            return Some("facts changed".to_string());
        }
        let mut changes = Vec::new();
        for (name, now) in &new {
            let Some(before) = old.get(name) else {
                continue;
            };
            let (Some((old_count, old_hash)), Some((new_count, new_hash))) = (before, now) else {
                continue;
            };
            if old_hash == new_hash {
                continue;
            }
            let label = Self::part_label(name);
            changes.push(if old_count == new_count {
                format!("{label} changed")
            } else {
                format!("{label} {old_count}→{new_count}")
            });
        }
        (!changes.is_empty()).then(|| changes.join(", "))
    }

    /// Code edges of `id` in a short text form, for prompts.
    pub fn describe_edges(id: &str, edges: &[FlowEdge]) -> Vec<String> {
        edges
            .iter()
            .filter(|e| !NON_FACT_KINDS.contains(&e.kind.as_str()))
            .filter_map(|e| {
                let label = e.label.as_deref().unwrap_or_default();
                if e.from == id {
                    Some(format!("→ {} ({}: {label})", e.to, e.kind))
                } else if e.to == id {
                    Some(format!("← {} ({}: {label})", e.from, e.kind))
                } else {
                    None
                }
            })
            .collect()
    }

    fn part_label(name: &str) -> &str {
        match name {
            "items" => "symbols",
            "deps" => "manifest deps",
            other => other,
        }
    }

    /// `name → Some((count, hash))`, or `None` for an unknown part.
    fn parts(fingerprint: &str) -> BTreeMap<String, Option<(String, String)>> {
        fingerprint
            .split_whitespace()
            .filter_map(|part| {
                let mut fields = part.splitn(3, ':');
                let name = fields.next()?.to_string();
                match (fields.next()?, fields.next()) {
                    ("?", None) => Some((name, None)),
                    (count, Some(hash)) => {
                        Some((name, Some((count.to_string(), hash.to_string()))))
                    }
                    _ => None,
                }
            })
            .collect()
    }

    fn fingerprint(parts: &[(&str, Option<BTreeSet<String>>)]) -> String {
        parts
            .iter()
            .map(|(name, lines)| match lines {
                Some(lines) => {
                    let joined = lines.iter().cloned().collect::<Vec<_>>().join("\n");
                    let hash = ScopeHelpers::sha256_hex(&joined);
                    format!("{name}:{}:{}", lines.len(), &hash[..12])
                }
                None => format!("{name}:?"),
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn stored_hashes(workspace_root: &Path, nodes: &[FlowNode]) -> BTreeMap<String, String> {
        nodes
            .iter()
            .filter_map(|n| {
                let meta = ScopeHelpers::read_connor_meta(workspace_root, &n.folder)
                    .ok()
                    .flatten()?;
                Some((n.id.clone(), meta.facts_hash?))
            })
            .collect()
    }

    /// Approved model-proposed edges `(from, to, label, evidence)`. They come from
    /// `.connor.jsonc`, not from the code, so they are not facts.
    fn model_edges(
        workspace_root: &Path,
        nodes: &[FlowNode],
    ) -> BTreeSet<(String, String, String, String)> {
        let mut out = BTreeSet::new();
        for node in nodes {
            let Some(meta) = ScopeHelpers::read_connor_meta(workspace_root, &node.folder)
                .ok()
                .flatten()
            else {
                continue;
            };
            for edge in meta.inferred_edges {
                out.insert((
                    node.id.clone(),
                    GraphScanHelpers::slug_for(&edge.to),
                    edge.label,
                    edge.evidence,
                ));
            }
        }
        out
    }

    fn edge_lines(
        id: &str,
        edges: &[FlowEdge],
        model_edges: &BTreeSet<(String, String, String, String)>,
    ) -> BTreeSet<String> {
        edges
            .iter()
            .filter(|e| !NON_FACT_KINDS.contains(&e.kind.as_str()))
            .filter(|e| {
                !model_edges.contains(&(
                    e.from.clone(),
                    e.to.clone(),
                    e.label.clone().unwrap_or_default(),
                    e.evidence.clone().unwrap_or_default(),
                ))
            })
            .filter_map(|e| {
                let label = e.label.as_deref().unwrap_or_default();
                if e.from == id {
                    Some(format!("out|{}|{}|{label}", e.to, e.kind))
                } else if e.to == id {
                    Some(format!("in|{}|{}|{label}", e.from, e.kind))
                } else {
                    None
                }
            })
            .collect()
    }

    /// Repo-relative paths of the files the component owns: below its folder, not in a
    /// nested component, not hidden or build output.
    fn file_lines(workspace_root: &Path, folder: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let dir = if folder == "." {
            workspace_root.to_path_buf()
        } else {
            workspace_root.join(folder)
        };
        Self::walk_owned(workspace_root, &dir, 0, &mut out);
        out
    }

    fn walk_owned(workspace_root: &Path, dir: &Path, depth: usize, out: &mut BTreeSet<String>) {
        if depth > 8 || out.len() >= MAX_FACT_FILES {
            return;
        }
        let Ok(read) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in read.flatten() {
            if GraphHelpers::is_skipped(&entry.file_name().to_string_lossy()) {
                continue;
            }
            let path = entry.path();
            if path.is_dir() {
                // A nested component owns its own files.
                if !path.join(META_FILE).is_file() {
                    Self::walk_owned(workspace_root, &path, depth + 1, out);
                }
            } else if out.len() < MAX_FACT_FILES {
                out.insert(GraphHelpers::rel_path(workspace_root, &path));
            } else {
                out.insert(format!("(more than {MAX_FACT_FILES} files)"));
                return;
            }
        }
    }

    /// `kind|name` of each SCIP symbol, grouped by the component that owns its file.
    fn items_by_owner(nodes: &[FlowNode], scip: &ScipGraph) -> BTreeMap<String, BTreeSet<String>> {
        let mut by_file: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for symbol in &scip.symbols {
            by_file
                .entry(symbol.file.as_str())
                .or_default()
                .push(format!("{}|{}", symbol.kind, symbol.name));
        }
        let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (file, items) in by_file {
            if let Some(owner) = GraphHelpers::owner_of(nodes, file) {
                out.entry(owner).or_default().extend(items);
            }
        }
        out
    }

    /// Dependency names from the component's own `Cargo.toml` and `package.json`.
    fn dep_lines(workspace_root: &Path, folder: &str) -> BTreeSet<String> {
        let dir = workspace_root.join(folder);
        let mut out = BTreeSet::new();
        if let Ok(text) = std::fs::read_to_string(dir.join("Cargo.toml"))
            && let Ok(table) = toml::from_str::<toml::Table>(&text)
        {
            for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
                if let Some(deps) = table.get(section).and_then(toml::Value::as_table) {
                    out.extend(deps.keys().map(|name| format!("cargo|{section}|{name}")));
                }
            }
        }
        if let Ok(text) = std::fs::read_to_string(dir.join("package.json"))
            && let Ok(value) = serde_json::from_str::<Value>(&text)
        {
            for section in ["dependencies", "devDependencies", "peerDependencies"] {
                if let Some(deps) = value.get(section).and_then(Value::as_object) {
                    out.extend(deps.keys().map(|name| format!("npm|{section}|{name}")));
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scip::ScipSymbol;

    fn temp_root(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("connor-facts-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn node(folder: &str, one_liner: &str) -> FlowNode {
        let mut n = GraphHelpers::folder_node(folder, folder, None, 0);
        n.one_liner = one_liner.to_string();
        n
    }

    fn edge(from: &str, to: &str, label: &str) -> FlowEdge {
        FlowEdge {
            from: from.to_string(),
            to: to.to_string(),
            kind: "data-flow".to_string(),
            label: Some(label.to_string()),
            evidence: None,
            inferred: false,
            data_type: None,
        }
    }

    fn facts(root: &Path, nodes: &mut [FlowNode], edges: &[FlowEdge]) -> BTreeMap<String, String> {
        FactsHelpers::annotate(FactsInput {
            workspace_root: root,
            nodes,
            edges,
            scip: None,
        })
    }

    fn fixture(tag: &str) -> std::path::PathBuf {
        let root = temp_root(tag);
        write(&root, "a/.connor.jsonc", r#"{ "title": "A" }"#);
        write(&root, "a/notes.md", "a");
        write(
            &root,
            "a/Cargo.toml",
            "[package]\nname = \"a\"\n[dependencies]\nserde = \"1\"\n",
        );
        write(&root, "b/.connor.jsonc", r#"{ "title": "B" }"#);
        write(&root, "b/readme.txt", "b");
        root
    }

    #[test]
    fn hash_is_stable_and_ignores_description_text() {
        let root = fixture("stable");
        let edges = vec![edge("a", "b", "load()")];
        let first = facts(&root, &mut [node("a", "one"), node("b", "x")], &edges);
        let second = facts(
            &root,
            &mut [node("a", "other text"), node("b", "y")],
            &edges,
        );
        assert_eq!(first, second);
        // Editing the description in `.connor.jsonc` does not change the facts either.
        write(
            &root,
            "a/.connor.jsonc",
            r#"{ "title": "A2", "oneLiner": "new" }"#,
        );
        let third = facts(&root, &mut [node("a", "one"), node("b", "x")], &edges);
        assert_eq!(first, third);
        assert!(first["a"].starts_with("edges:1:"), "{}", first["a"]);
        assert!(first["a"].contains("items:?"), "{}", first["a"]);
        assert!(first["a"].contains(" deps:1:"), "{}", first["a"]);
    }

    #[test]
    fn hash_changes_with_edges_files_and_symbols() {
        let root = fixture("changes");
        let mut nodes = [node("a", ""), node("b", "")];
        let base = facts(&root, &mut nodes, &[edge("a", "b", "load()")]);
        let relabeled = facts(&root, &mut nodes, &[edge("a", "b", "save()")]);
        assert_ne!(base["a"], relabeled["a"]);
        assert_ne!(base["b"], relabeled["b"], "incoming edges count too");
        // Containment is not a code fact.
        let mut with_contains = vec![edge("a", "b", "load()")];
        with_contains.push(GraphHelpers::contains_edge("a", "b"));
        assert_eq!(base, facts(&root, &mut nodes, &with_contains));

        write(&root, "a/src/new.rs", "");
        let more_files = facts(&root, &mut nodes, &[edge("a", "b", "load()")]);
        assert_ne!(base["a"], more_files["a"]);
        assert_eq!(base["b"], more_files["b"]);
        assert_eq!(
            FactsHelpers::stale_reason(&base["a"], &more_files["a"]).as_deref(),
            Some("files 2→3")
        );

        let scip = ScipGraph {
            symbols: vec![ScipSymbol {
                symbol: "s".to_string(),
                id: "a::f".to_string(),
                file: "a/src/new.rs".to_string(),
                line: 1,
                name: "parse".to_string(),
                signature: String::new(),
                kind: "Function".to_string(),
                callable: true,
                test: false,
            }],
            ..ScipGraph::default()
        };
        let with_items = FactsHelpers::annotate(FactsInput {
            workspace_root: &root,
            nodes: &mut nodes,
            edges: &[edge("a", "b", "load()")],
            scip: Some(&scip),
        });
        assert!(with_items["a"].contains("items:1:"), "{}", with_items["a"]);
        assert!(with_items["b"].contains("items:0:"), "{}", with_items["b"]);
        // Unknown symbols (no index) are not compared.
        assert_eq!(
            FactsHelpers::stale_reason(&more_files["a"], &with_items["a"]),
            None
        );
    }

    #[test]
    fn stale_needs_a_stored_hash_that_differs() {
        let root = fixture("stale");
        let edges = vec![edge("a", "b", "load()")];
        let mut nodes = [node("a", ""), node("b", "")];
        let current = facts(&root, &mut nodes, &edges);
        assert!(
            nodes.iter().all(|n| n.freshness == Freshness::Unreviewed),
            "no hash = never reviewed"
        );

        write(
            &root,
            "a/.connor.jsonc",
            &format!(r#"{{ "title": "A", "factsHash": "{}" }}"#, current["a"]),
        );
        facts(&root, &mut nodes, &edges);
        assert_eq!(nodes[0].freshness, Freshness::Fresh);

        facts(
            &root,
            &mut nodes,
            &[edge("a", "b", "load()"), edge("b", "a", "x")],
        );
        assert_eq!(
            nodes[0].freshness,
            Freshness::Stale {
                reason: "edges 1→2".to_string()
            }
        );
        assert_eq!(nodes[1].freshness, Freshness::Unreviewed);
    }

    #[test]
    fn approved_model_edges_are_not_facts() {
        let root = fixture("model");
        write(
            &root,
            "a/.connor.jsonc",
            r#"{ "inferredEdges": [{ "to": "b", "label": "queue", "dataType": null, "evidence": "a/notes.md:1", "approved": true }] }"#,
        );
        let mut nodes = [node("a", ""), node("b", "")];
        let base = facts(&root, &mut nodes, &[]);
        let mut model = edge("a", "b", "queue");
        model.evidence = Some("a/notes.md:1".to_string());
        assert_eq!(base, facts(&root, &mut nodes, &[model]));
    }

    #[test]
    fn unreadable_hashes_report_facts_changed() {
        assert_eq!(
            FactsHelpers::stale_reason("old", "edges:1:abc").as_deref(),
            Some("facts changed")
        );
        assert_eq!(FactsHelpers::stale_reason("x", "x"), None);
    }
}
