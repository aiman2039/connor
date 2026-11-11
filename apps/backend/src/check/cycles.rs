//! C0015: dependency cycles between components (Tarjan SCC over the real edges).
//!
//! Every strongly connected component with more than one member is one cycle. A cycle's
//! id comes from its member list, so a new member gives a new id and a new finding, and
//! an `allow` cannot silently cover a cycle that grew.

use std::collections::BTreeMap;

use petgraph::algo::tarjan_scc;
use petgraph::graphmap::DiGraphMap;
use serde::Serialize;

use super::components::Component;
use super::deps::Edge;
use super::diagnostic::{Code, Diagnostic, Stage};
use crate::scope::ScopeHelpers;
use crate::spec::SPEC_FILE;

/// One real dependency inside a cycle, with its first evidence.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct CycleEdge {
    pub from: String,
    pub to: String,
    pub file: String,
    pub line: Option<usize>,
    pub via: String,
}

/// A set of components that depend on each other. `members` and `edges` are sorted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "CheckCycle"))]
pub struct Cycle {
    /// `cycle-<8 hex>`, stable while the members stay the same. The `allow` target.
    pub id: String,
    pub members: Vec<String>,
    pub edges: Vec<CycleEdge>,
}

pub(super) struct CycleHelpers;

impl CycleHelpers {
    /// False when the root spec says `acyclic off`.
    pub(super) fn enabled(components: &[Component]) -> bool {
        components
            .iter()
            .find(|c| c.folder == ".")
            .and_then(|c| c.spec.as_ref())
            .is_none_or(|spec| spec.acyclic)
    }

    /// Every cycle in `edges`, sorted by members.
    pub(super) fn find(edges: &[Edge]) -> Vec<Cycle> {
        let graph: DiGraphMap<&str, ()> =
            DiGraphMap::from_edges(edges.iter().map(|e| (e.from.as_str(), e.to.as_str())));
        let by_pair: BTreeMap<(&str, &str), &Edge> = edges
            .iter()
            .map(|e| ((e.from.as_str(), e.to.as_str()), e))
            .collect();
        let mut cycles: Vec<Cycle> = tarjan_scc(&graph)
            .into_iter()
            .filter(|scc| scc.len() > 1)
            .map(|scc| Self::cycle(scc, &by_pair))
            .collect();
        cycles.sort_by(|a, b| a.members.cmp(&b.members));
        cycles
    }

    fn cycle(mut scc: Vec<&str>, by_pair: &BTreeMap<(&str, &str), &Edge>) -> Cycle {
        scc.sort_unstable();
        let edges = by_pair
            .iter()
            .filter(|((from, to), _)| scc.contains(from) && scc.contains(to))
            .map(|(_, edge)| CycleEdge {
                from: edge.from.clone(),
                to: edge.to.clone(),
                file: edge.file.clone(),
                line: edge.line,
                via: edge.via.clone(),
            })
            .collect();
        let hash = ScopeHelpers::sha256_hex(&scc.join("\n"));
        Cycle {
            id: format!("cycle-{}", &hash[..8]),
            members: scc.into_iter().map(str::to_string).collect(),
            edges,
        }
    }

    /// One C0015 per cycle. It belongs to the first member and points at the first edge.
    pub(super) fn findings(cycles: &[Cycle]) -> Vec<Diagnostic> {
        cycles.iter().filter_map(Self::finding).collect()
    }

    fn finding(cycle: &Cycle) -> Option<Diagnostic> {
        let first = cycle.edges.first()?;
        let owner = cycle.members.first()?;
        let id = &cycle.id;
        let list = cycle
            .edges
            .iter()
            .map(Self::describe)
            .collect::<Vec<_>>()
            .join("; ");
        let spec = if owner == "." {
            SPEC_FILE.to_string()
        } else {
            format!("{owner}/{SPEC_FILE}")
        };
        Some(Diagnostic {
            file: first.file.clone(),
            line: first.line,
            code: Code::C0015,
            message: format!(
                "dependency cycle `{id}` between {} components: {list}",
                cycle.members.len()
            ),
            help: Some(format!(
                "remove one of these dependencies, or add `allow C0015 {id} reason \"<why>\"` to `{spec}`"
            )),
            component: Some(owner.clone()),
            target: Some(id.clone()),
            stage: Stage::Dependencies,
        })
    }

    fn describe(edge: &CycleEdge) -> String {
        let CycleEdge {
            from,
            to,
            file,
            line,
            via,
        } = edge;
        match line {
            Some(line) => format!("`{from}` -> `{to}` ({via}, {file}:{line})"),
            None => format!("`{from}` -> `{to}` ({via}, {file})"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edge(from: &str, to: &str) -> Edge {
        Edge {
            from: from.to_string(),
            to: to.to_string(),
            file: format!("{from}/lib.rs"),
            line: Some(3),
            via: "calls `f()`".to_string(),
            to_id: "f".to_string(),
            to_name: "f".to_string(),
            test: false,
        }
    }

    #[test]
    fn no_cycle_in_a_dag() {
        assert!(CycleHelpers::find(&[edge("a", "b"), edge("b", "c"), edge("a", "c")]).is_empty());
    }

    #[test]
    fn a_cycle_is_one_finding_that_lists_its_edges() {
        let edges = [
            edge("a", "b"),
            edge("b", "c"),
            edge("c", "a"),
            edge("c", "d"),
        ];
        let cycles = CycleHelpers::find(&edges);
        assert_eq!(cycles.len(), 1);
        assert_eq!(cycles[0].members, ["a", "b", "c"]);
        assert_eq!(
            cycles[0].edges.len(),
            3,
            "the edge out of the cycle stays out"
        );
        let findings = CycleHelpers::findings(&cycles);
        assert_eq!(findings.len(), 1);
        let finding = &findings[0];
        assert_eq!(finding.code, Code::C0015);
        assert_eq!(finding.component.as_deref(), Some("a"));
        assert_eq!(finding.target.as_deref(), Some(cycles[0].id.as_str()));
        assert_eq!(finding.file, "a/lib.rs");
        assert_eq!(finding.line, Some(3));
        assert!(
            finding
                .message
                .contains("`c` -> `a` (calls `f()`, c/lib.rs:3)"),
            "{}",
            finding.message
        );
    }

    #[test]
    fn two_cycles_are_two_findings_in_a_stable_order() {
        let edges = [
            edge("x", "y"),
            edge("y", "x"),
            edge("a", "b"),
            edge("b", "a"),
        ];
        let cycles = CycleHelpers::find(&edges);
        let members: Vec<&[String]> = cycles.iter().map(|c| c.members.as_slice()).collect();
        assert_eq!(members, [["a", "b"], ["x", "y"]]);
    }

    #[test]
    fn the_id_is_a_valid_allow_target_and_changes_with_the_members() {
        let two = CycleHelpers::find(&[edge("a", "b"), edge("b", "a")]);
        let again = CycleHelpers::find(&[edge("b", "a"), edge("a", "b")]);
        let three = CycleHelpers::find(&[edge("a", "b"), edge("b", "c"), edge("c", "a")]);
        assert_eq!(two[0].id, again[0].id);
        assert_ne!(two[0].id, three[0].id);
        assert!(crate::spec::SpecParser::folder_is_valid(&two[0].id));
    }
}
