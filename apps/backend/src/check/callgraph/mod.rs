//! The non-test call graph of the SCIP index in `petgraph`: strongly connected components,
//! bottom-up propagation of a per-function fact, and shortest call chains that may avoid a
//! set of functions. Transitive effects (#687) and guards (#686) read it.

use std::collections::{HashMap, VecDeque};

use petgraph::Direction;
use petgraph::algo::tarjan_scc;
use petgraph::graph::{DiGraph, NodeIndex};
use petgraph::visit::EdgeRef;

use crate::scip::{ScipGraph, ScipRef};

mod effects;

pub(super) use effects::{EffectChain, TransitiveEffects};

/// One function of the graph.
pub(in crate::check) type FnNode = NodeIndex;

/// Non-test calls between functions. A node is a function id; an edge is the first call
/// (in index order) from one function to another, as an index into `ScipGraph::refs`.
pub(in crate::check) struct FnGraph {
    graph: DiGraph<String, usize>,
    ids: HashMap<String, FnNode>,
    /// Strongly connected components, callees before callers (Tarjan's order).
    sccs: Vec<Vec<FnNode>>,
}

impl FnGraph {
    pub(in crate::check) fn new(scip: &ScipGraph) -> Self {
        let mut graph: DiGraph<String, usize> = DiGraph::new();
        let mut ids: HashMap<String, FnNode> = HashMap::new();
        let mut node = |graph: &mut DiGraph<String, usize>, id: &str| -> FnNode {
            if let Some(&n) = ids.get(id) {
                return n;
            }
            let n = graph.add_node(id.to_string());
            ids.insert(id.to_string(), n);
            n
        };
        let mut seen: std::collections::HashSet<(FnNode, FnNode)> =
            std::collections::HashSet::new();
        for (index, r) in scip.refs.iter().enumerate() {
            let Some(from) = r.from_id.as_deref() else {
                continue;
            };
            if r.from_test || !r.callee_callable || from == r.to_id {
                continue;
            }
            let (a, b) = (node(&mut graph, from), node(&mut graph, &r.to_id));
            if seen.insert((a, b)) {
                graph.add_edge(a, b, index);
            }
        }
        let sccs = tarjan_scc(&graph);
        Self { graph, ids, sccs }
    }

    /// The node of a function id; `None` when it makes and receives no non-test call.
    pub(in crate::check) fn node(&self, id: &str) -> Option<FnNode> {
        self.ids.get(id).copied()
    }

    pub(in crate::check) fn id(&self, node: FnNode) -> &str {
        &self.graph[node]
    }

    /// Every node, in index order.
    pub(in crate::check) fn nodes(&self) -> impl Iterator<Item = FnNode> + '_ {
        self.graph.node_indices()
    }

    /// Every node, in id order (stable across runs).
    pub(in crate::check) fn sorted_nodes(&self) -> Vec<FnNode> {
        let mut out: Vec<FnNode> = self.graph.node_indices().collect();
        out.sort_by(|a, b| self.graph[*a].cmp(&self.graph[*b]));
        out
    }

    /// For each node: true when it, or a function it reaches through calls, is `marked`.
    /// One bottom-up pass over the strongly connected components (callees first), so a
    /// recursive cycle shares one answer.
    pub(in crate::check) fn reaches(&self, marked: impl Fn(FnNode) -> bool) -> Vec<bool> {
        let mut out = vec![false; self.graph.node_count()];
        for scc in &self.sccs {
            let hit = scc.iter().any(|&n| {
                marked(n)
                    || self
                        .graph
                        .neighbors_directed(n, Direction::Outgoing)
                        .any(|m| out[m.index()])
            });
            if hit {
                for &n in scc {
                    out[n.index()] = true;
                }
            }
        }
        out
    }

    /// The shortest chain of calls from one of `starts` to a function `is_end` accepts,
    /// never through a function `avoid` accepts (a start that `avoid` accepts is skipped).
    /// Breadth first; ties go to the first start and the first call in index order. A
    /// start that is an end gives `(start, [])`.
    pub(in crate::check) fn shortest<'g>(
        &self,
        scip: &'g ScipGraph,
        starts: &[FnNode],
        is_end: impl Fn(FnNode) -> bool,
        avoid: impl Fn(FnNode) -> bool,
    ) -> Option<(FnNode, Vec<&'g ScipRef>)> {
        let mut entered: Vec<Option<usize>> = vec![None; self.graph.node_count()];
        let mut seen = vec![false; self.graph.node_count()];
        let mut queue: VecDeque<FnNode> = VecDeque::new();
        for &start in starts {
            if avoid(start) || seen[start.index()] {
                continue;
            }
            if is_end(start) {
                return Some((start, Vec::new()));
            }
            seen[start.index()] = true;
            queue.push_back(start);
        }
        while let Some(at) = queue.pop_front() {
            let mut edges: Vec<_> = self.graph.edges(at).collect();
            edges.sort_by_key(|e| *e.weight());
            for edge in edges {
                let next = edge.target();
                if seen[next.index()] || avoid(next) {
                    continue;
                }
                seen[next.index()] = true;
                entered[next.index()] = Some(edge.id().index());
                if is_end(next) {
                    return Some((next, self.chain(scip, &entered, next)));
                }
                queue.push_back(next);
            }
        }
        None
    }

    /// The calls that led to `end`, first call first.
    fn chain<'g>(
        &self,
        scip: &'g ScipGraph,
        entered: &[Option<usize>],
        end: FnNode,
    ) -> Vec<&'g ScipRef> {
        let mut out = Vec::new();
        let mut at = end;
        while let Some(edge) = entered[at.index()] {
            let edge = petgraph::graph::EdgeIndex::new(edge);
            out.push(&scip.refs[self.graph[edge]]);
            let Some((from, _)) = self.graph.edge_endpoints(edge) else {
                break;
            };
            at = from;
        }
        out.reverse();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(from: &str, to: &str, test: bool) -> ScipRef {
        ScipRef {
            from_id: Some(from.to_string()),
            to_id: to.to_string(),
            from_file: format!("{from}.rs"),
            to_file: format!("{to}.rs"),
            line: 1,
            callee_name: to.to_string(),
            callee_signature: String::new(),
            callee_kind: "Function".to_string(),
            callee_callable: true,
            from_test: test,
        }
    }

    fn scip(calls: &[(&str, &str, bool)]) -> ScipGraph {
        ScipGraph {
            refs: calls.iter().map(|(a, b, t)| call(a, b, *t)).collect(),
            ..ScipGraph::default()
        }
    }

    fn hops(path: &[&ScipRef]) -> Vec<String> {
        path.iter()
            .map(|r| format!("{}>{}", r.from_id.as_deref().unwrap_or("?"), r.to_id))
            .collect()
    }

    #[test]
    fn a_fact_flows_up_to_every_caller_and_around_a_cycle() {
        let scip = scip(&[
            ("a", "b", false),
            ("b", "c", false),
            ("c", "b", false),
            ("c", "d", false),
            ("x", "d", true),
            ("x", "a", false),
            ("y", "a", false),
        ]);
        let g = FnGraph::new(&scip);
        let d = g.node("d").unwrap();
        let reaches = g.reaches(|n| n == d);
        let ids = |want: bool| {
            let mut out: Vec<&str> = g
                .sorted_nodes()
                .into_iter()
                .filter(|n| reaches[n.index()] == want)
                .map(|n| g.id(n))
                .collect();
            out.sort();
            out
        };
        assert_eq!(ids(true), ["a", "b", "c", "d", "x", "y"]);
        let only_b = g.reaches(|n| g.id(n) == "b");
        assert!(
            only_b[g.node("c").unwrap().index()],
            "c and b are one cycle"
        );
        assert!(!only_b[d.index()]);
    }

    #[test]
    fn the_shortest_chain_can_avoid_a_gate() {
        let scip = scip(&[
            ("a", "gate", false),
            ("gate", "sink", false),
            ("a", "b", false),
            ("b", "c", false),
            ("c", "sink", false),
            ("a", "sink", true),
        ]);
        let g = FnGraph::new(&scip);
        let (a, sink, gate) = (
            g.node("a").unwrap(),
            g.node("sink").unwrap(),
            g.node("gate").unwrap(),
        );
        let (_, open) = g.shortest(&scip, &[a], |n| n == sink, |_| false).unwrap();
        assert_eq!(
            hops(&open),
            ["a>gate", "gate>sink"],
            "test calls do not count"
        );
        let (_, bypass) = g
            .shortest(&scip, &[a], |n| n == sink, |n| n == gate)
            .unwrap();
        assert_eq!(hops(&bypass), ["a>b", "b>c", "c>sink"]);
        let c = g.node("c").unwrap();
        assert!(
            g.shortest(&scip, &[a], |n| n == sink, |n| n == gate || n == c)
                .is_none()
        );
        assert_eq!(
            g.shortest(&scip, &[sink], |n| n == sink, |_| false)
                .unwrap()
                .1
                .len(),
            0
        );
    }
}
