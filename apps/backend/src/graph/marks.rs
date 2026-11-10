//! Edge marks (#626): where each component edge is known from. `declared` = a `uses` line
//! or a flow step in a `.connor.md`; `code` = a SCIP reference or an HTTP route to its
//! handler (set where those edges are built); `runtime` = an imported trace (added by the
//! client, which holds the trace).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::GraphHelpers;
use crate::scope::{EdgeMark, FlowEdge, FlowNode};
use crate::spec::{SPEC_FILE, SpecParser};

/// Edge kinds that are not a dependency between two components: no marks.
const UNMARKED_KINDS: [&str; 2] = ["contains", "proposed"];

pub(super) struct MarkHelpers;

impl MarkHelpers {
    /// The `uses` lines and flow steps of each component's `.connor.md`, as `uses` edges
    /// between component ids, marked `declared`. One edge per pair; a `uses` line wins
    /// over a flow step. Specs that do not parse and targets that are not components are
    /// skipped.
    pub(super) fn declared_edges(workspace_root: &Path, nodes: &[FlowNode]) -> Vec<FlowEdge> {
        let by_folder: BTreeMap<&str, &str> = nodes
            .iter()
            .map(|n| (n.folder.as_str(), n.id.as_str()))
            .collect();
        let mut uses = Vec::new();
        let mut steps = Vec::new();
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
                if let Some(to) = by_folder.get(target.folder.as_str()) {
                    uses.push(Self::declared(
                        (&node.id, to),
                        "uses (declared)".to_string(),
                        format!("{rel}:{}", target.line),
                    ));
                }
            }
            for flow in &spec.flows {
                for step in &flow.steps {
                    let (Some(from), Some(to)) = (
                        GraphHelpers::owner_of(nodes, &step.from.folder),
                        GraphHelpers::owner_of(nodes, &step.to.folder),
                    ) else {
                        continue;
                    };
                    steps.push(Self::declared(
                        (&from, &to),
                        format!("flow {} (declared)", flow.name),
                        format!("{rel}:{}", step.line),
                    ));
                }
            }
        }
        let mut edges: Vec<FlowEdge> = uses
            .into_iter()
            .chain(steps)
            .filter(|e| e.from != e.to)
            .collect();
        // Stable: for each pair the first edge, a `uses` line before a flow step, stays.
        edges.sort_by(|a, b| (&a.from, &a.to).cmp(&(&b.from, &b.to)));
        edges.dedup_by(|a, b| a.from == b.from && a.to == b.to);
        edges
    }

    fn declared((from, to): (&str, &str), label: String, evidence: String) -> FlowEdge {
        FlowEdge {
            from: from.to_string(),
            to: to.to_string(),
            kind: "uses".to_string(),
            label: Some(label),
            evidence: Some(evidence),
            inferred: false,
            data_type: None,
            marks: BTreeSet::from([EdgeMark::Declared]),
        }
    }

    /// Every dependency edge of a component pair, code or declared, gets the marks of all
    /// edges of that pair. Containment and model proposals get none.
    pub(super) fn merge(edges: &mut [FlowEdge], declared: &mut [FlowEdge]) {
        let mut by_pair: BTreeMap<(String, String), BTreeSet<EdgeMark>> = BTreeMap::new();
        for e in edges.iter().chain(declared.iter()) {
            if !UNMARKED_KINDS.contains(&e.kind.as_str()) {
                by_pair
                    .entry((e.from.clone(), e.to.clone()))
                    .or_default()
                    .extend(e.marks.iter().copied());
            }
        }
        for e in edges.iter_mut().chain(declared.iter_mut()) {
            if let Some(marks) = by_pair.get(&(e.from.clone(), e.to.clone()))
                && !UNMARKED_KINDS.contains(&e.kind.as_str())
            {
                e.marks.clone_from(marks);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scope::TestRepo;

    fn edge(from: &str, to: &str, kind: &str, marks: &[EdgeMark]) -> FlowEdge {
        FlowEdge {
            from: from.to_string(),
            to: to.to_string(),
            kind: kind.to_string(),
            label: None,
            evidence: None,
            inferred: false,
            data_type: None,
            marks: marks.iter().copied().collect(),
        }
    }

    fn marks_of(edges: &[FlowEdge], from: &str, to: &str) -> Vec<EdgeMark> {
        let found: Vec<&FlowEdge> = edges
            .iter()
            .filter(|e| e.from == from && e.to == to)
            .collect();
        assert!(!found.is_empty(), "no edge {from} → {to}");
        found[0].marks.iter().copied().collect()
    }

    use EdgeMark::{Code, Declared};

    #[test]
    fn each_source_marks_only_its_own_pairs() {
        let mut edges = vec![
            edge("a", "b", "data-flow", &[Code]),
            edge("a", "c", "dependency", &[]),
        ];
        let mut declared = vec![edge("b", "c", "uses", &[Declared])];
        MarkHelpers::merge(&mut edges, &mut declared);
        // In code, not declared.
        assert_eq!(marks_of(&edges, "a", "b"), [Code]);
        // A manifest line alone is neither a code reference nor a declaration.
        assert!(marks_of(&edges, "a", "c").is_empty());
        // Declared, never in code.
        assert_eq!(marks_of(&declared, "b", "c"), [Declared]);
    }

    #[test]
    fn a_pair_in_code_and_declared_carries_both_marks_on_every_edge() {
        let mut edges = vec![
            edge("a", "b", "data-flow", &[Code]),
            edge("a", "b", "dependency", &[]),
            edge("a", "b", "contains", &[]),
            edge("a", "b", "proposed", &[]),
        ];
        let mut declared = vec![edge("a", "b", "uses", &[Declared])];
        MarkHelpers::merge(&mut edges, &mut declared);
        assert_eq!(edges[0].marks, BTreeSet::from([Declared, Code]));
        assert_eq!(edges[1].marks, BTreeSet::from([Declared, Code]));
        assert!(edges[2].marks.is_empty(), "containment is not a dependency");
        assert!(edges[3].marks.is_empty(), "a proposal is not marked");
        assert_eq!(declared[0].marks, BTreeSet::from([Declared, Code]));
        // The direction counts: b → a is another pair.
        let mut back = vec![edge("b", "a", "data-flow", &[Code])];
        MarkHelpers::merge(&mut back, &mut declared);
        assert_eq!(marks_of(&back, "b", "a"), [Code]);
    }

    fn component(folder: &str) -> FlowNode {
        let mut node = GraphHelpers::folder_node(folder, folder, None, 0);
        node.id = format!("id:{folder}");
        node
    }

    #[test]
    fn uses_lines_and_flow_steps_are_declared_edges() {
        let dir = TestRepo::new("graph-marks");
        std::fs::create_dir_all(dir.join("a/inner")).unwrap();
        std::fs::write(
            dir.join("a/.connor.md"),
            "# a\n\n```connor\ncomponent a\nuses b\nflow serve\n  a.run -> b.handle\n  b.handle -> c/deep.store\n  a/inner.x -> a.y\n```\n",
        )
        .unwrap();
        let nodes = [component("a"), component("b"), component("c")];
        let declared = MarkHelpers::declared_edges(&dir, &nodes);
        let got: Vec<(&str, &str, &str, &str)> = declared
            .iter()
            .map(|e| {
                (
                    e.from.as_str(),
                    e.to.as_str(),
                    e.label.as_deref().unwrap_or(""),
                    e.evidence.as_deref().unwrap_or(""),
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                // The `uses` line wins over the flow step of the same pair.
                ("id:a", "id:b", "uses (declared)", "a/.connor.md:5"),
                // A step between two other components; `c/deep` is owned by `c`.
                ("id:b", "id:c", "flow serve (declared)", "a/.connor.md:8"),
            ]
        );
        assert!(declared.iter().all(|e| e.kind == "uses"));
        assert!(
            declared
                .iter()
                .all(|e| e.marks == BTreeSet::from([Declared]))
        );
    }
}
