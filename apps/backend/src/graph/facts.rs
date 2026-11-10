//! Freshness of each component card: its description against the code facts that
//! `connor check` computes (dependencies, top-level public items, manifest packages). A
//! component whose `.connor.jsonc` `factsHash` differs from the current fingerprint is
//! stale: its description may no longer match the code.

use std::collections::BTreeMap;
use std::path::Path;

use crate::check::{CheckHelpers, ComponentFacts};
use crate::scip::ScipIndex;
use crate::scope::{FlowEdge, FlowNode, Freshness, ScopeHelpers};

/// Edge kinds that are not code facts: containment and unreviewed model proposals.
const NON_FACT_KINDS: &[&str] = &["contains", "proposed"];

pub struct FactsInput<'a> {
    pub workspace_root: &'a Path,
    pub nodes: &'a mut [FlowNode],
    pub scip: &'a ScipIndex,
}

pub struct FactsHelpers;

impl FactsHelpers {
    /// Sets `freshness` on each component node and returns node id → current fingerprint.
    /// When the facts cannot be computed (no code index), every node stays `unreviewed`
    /// and the map is empty.
    pub fn annotate(input: FactsInput<'_>) -> BTreeMap<String, String> {
        let FactsInput {
            workspace_root,
            nodes,
            scip,
        } = input;
        let current = CheckHelpers::component_facts(workspace_root, scip).unwrap_or_default();
        let mut out = BTreeMap::new();
        for node in nodes.iter_mut() {
            let Some(now) = current.get(&node.folder) else {
                continue;
            };
            node.freshness = Self::freshness(workspace_root, &node.folder, now);
            out.insert(node.id.clone(), now.fingerprint.clone());
        }
        out
    }

    fn freshness(workspace_root: &Path, folder: &str, now: &ComponentFacts) -> Freshness {
        let Some(meta) = ScopeHelpers::read_connor_meta(workspace_root, folder)
            .ok()
            .flatten()
        else {
            return Freshness::Unreviewed;
        };
        let Some(stored) = meta.facts_hash else {
            return Freshness::Unreviewed;
        };
        let reason = CheckHelpers::review_changes(&stored, meta.facts.as_ref(), now);
        if reason.is_empty() {
            Freshness::Fresh
        } else {
            Freshness::Stale { reason }
        }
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::GraphHelpers;

    fn write(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn annotate(root: &Path, nodes: &mut [FlowNode]) -> BTreeMap<String, String> {
        FactsHelpers::annotate(FactsInput {
            workspace_root: root,
            nodes,
            scip: &ScipIndex::new(),
        })
    }

    #[test]
    fn freshness_follows_the_approved_fingerprint() {
        let root = crate::scope::TestRepo::new("facts-test-fresh");
        write(&root, ".connor.jsonc", r#"{ "title": "R" }"#);
        write(&root, "a/.connor.jsonc", r#"{ "title": "A" }"#);
        write(
            &root,
            "a/package.json",
            r#"{ "dependencies": { "left-pad": "1" } }"#,
        );
        let mut nodes = [GraphHelpers::folder_node("a", "a", None, 0)];
        let current = annotate(&root, &mut nodes);
        assert_eq!(nodes[0].freshness, Freshness::Unreviewed, "no hash");
        let approved = CheckHelpers::approve(&root, &ScipIndex::new(), &["a".to_string()]).unwrap();
        assert_eq!(approved[0].changes, None, "first approval");
        assert_eq!(approved[0].fingerprint, current[&nodes[0].id]);
        annotate(&root, &mut nodes);
        assert_eq!(nodes[0].freshness, Freshness::Fresh);

        write(
            &root,
            "a/package.json",
            r#"{ "dependencies": { "left-pad": "1", "zod": "3" } }"#,
        );
        annotate(&root, &mut nodes);
        assert_eq!(
            nodes[0].freshness,
            Freshness::Stale {
                reason: "1 new package (`npm|dependencies|zod`)".to_string()
            }
        );
    }

    #[test]
    fn describe_edges_skips_containment() {
        let edges = [
            GraphHelpers::contains_edge("a", "b"),
            FlowEdge {
                from: "a".to_string(),
                to: "b".to_string(),
                kind: "data-flow".to_string(),
                label: Some("load()".to_string()),
                evidence: None,
                inferred: false,
                data_type: None,
                marks: Default::default(),
            },
        ];
        assert_eq!(
            FactsHelpers::describe_edges("a", &edges),
            ["→ b (data-flow: load())"]
        );
    }
}
