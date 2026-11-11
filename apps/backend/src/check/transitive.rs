//! Transitive C0010: a component reaches a `never` folder through other components.
//!
//! `never <folder>` also forbids a chain of real dependencies that ends in the folder.
//! `never direct <folder>` forbids only a direct dependency.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use super::components::{Component, ComponentHelpers};
use super::deps::Edge;
use super::diagnostic::{Code, Diagnostic, Stage};

pub(super) struct TransitiveHelpers;

/// Input for [`TransitiveHelpers::finding`].
struct FindingInput<'a> {
    from: &'a str,
    forbidden: &'a str,
    /// The spec file that holds the `never` entry.
    spec: &'a str,
    chain: &'a [&'a Edge],
}

impl TransitiveHelpers {
    /// One C0010 per `never` entry that the component reaches only through a chain.
    /// A folder with a direct dependency already has a C0010 from the direct check.
    pub(super) fn check(components: &[Component], edges: &[Edge]) -> Vec<Diagnostic> {
        let mut adjacent: BTreeMap<&str, Vec<&Edge>> = BTreeMap::new();
        for edge in edges {
            adjacent.entry(edge.from.as_str()).or_default().push(edge);
        }
        let mut out = Vec::new();
        for component in components {
            let Some(intent) = component.intent() else {
                continue;
            };
            let start = component.folder.as_str();
            for never in intent.never.iter().filter(|n| !n.direct) {
                let forbidden = never.folder.as_str();
                let is_direct = adjacent
                    .get(start)
                    .is_some_and(|out| out.iter().any(|e| Self::hits(&e.to, forbidden)));
                if is_direct {
                    continue;
                }
                if let Some(chain) = Self::shortest_chain(&adjacent, start, forbidden) {
                    out.extend(Self::finding(FindingInput {
                        from: start,
                        forbidden,
                        spec: &intent.file,
                        chain: &chain,
                    }));
                }
            }
        }
        out
    }

    /// True when `folder` is the forbidden folder or inside it.
    fn hits(folder: &str, forbidden: &str) -> bool {
        folder == forbidden || ComponentHelpers::is_inside(folder, forbidden)
    }

    /// Breadth-first search over the real edges. Edges are sorted by pair, so the same
    /// chain is found on every run.
    fn shortest_chain<'a>(
        adjacent: &BTreeMap<&str, Vec<&'a Edge>>,
        start: &str,
        forbidden: &str,
    ) -> Option<Vec<&'a Edge>> {
        let mut seen: BTreeSet<&str> = BTreeSet::from([start]);
        let mut queue: VecDeque<&str> = VecDeque::from([start]);
        let mut came_by: BTreeMap<&str, &'a Edge> = BTreeMap::new();
        while let Some(here) = queue.pop_front() {
            let from_child = came_by
                .get(here)
                .is_some_and(|e| ComponentHelpers::is_inside(&e.from, here));
            for &edge in adjacent.get(here).map(Vec::as_slice).unwrap_or_default() {
                let next = edge.to.as_str();
                if (from_child && Self::is_manifest(edge)) || !seen.insert(next) {
                    continue;
                }
                came_by.insert(next, edge);
                if Self::hits(next, forbidden) {
                    return Some(Self::rebuild(&came_by, start, next));
                }
                queue.push_back(next);
            }
        }
        None
    }

    /// A Cargo dependency of a whole package. A child component that uses its parent
    /// package does not reach everything the package depends on.
    fn is_manifest(edge: &Edge) -> bool {
        edge.file.ends_with("Cargo.toml")
    }

    fn rebuild<'a>(came_by: &BTreeMap<&str, &'a Edge>, start: &str, end: &str) -> Vec<&'a Edge> {
        let mut chain = Vec::new();
        let mut here = end;
        while here != start {
            let Some(edge) = came_by.get(here) else {
                break;
            };
            chain.push(*edge);
            here = edge.from.as_str();
        }
        chain.reverse();
        chain
    }

    fn finding(input: FindingInput<'_>) -> Option<Diagnostic> {
        let FindingInput {
            from,
            forbidden,
            spec,
            chain,
        } = input;
        let first = chain.first()?;
        let reached = &chain.last()?.to;
        let hops = chain
            .iter()
            .map(|e| match e.line {
                Some(line) => format!("`{}` -> `{}` ({}, {}:{line})", e.from, e.to, e.via, e.file),
                None => format!("`{}` -> `{}` ({}, {})", e.from, e.to, e.via, e.file),
            })
            .collect::<Vec<_>>()
            .join("; ");
        // `a` → `b` → `c`: the path at a glance, before the hops with file and line.
        let path = std::iter::once(first.from.as_str())
            .chain(chain.iter().map(|e| e.to.as_str()))
            .map(|folder| format!("`{folder}`"))
            .collect::<Vec<_>>()
            .join(" → ");
        Some(Diagnostic {
            file: first.file.clone(),
            line: first.line,
            code: Code::C0010,
            message: format!(
                "forbidden dependency: `{from}` reaches `{reached}` through other components ({path}); the spec says `never {forbidden}`: {hops}"
            ),
            help: Some(format!(
                "remove a link in this chain, or write `never direct {forbidden}` in `{spec}` to forbid only direct dependencies"
            )),
            component: Some(from.to_string()),
            target: Some(reached.clone()),
            stage: Stage::Dependencies,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::SpecParser;

    fn component(folder: &str, dsl: &str) -> Component {
        Component {
            folder: folder.to_string(),
            meta: None,
            spec: Some(
                SpecParser::parse_dsl(&format!("component {folder}\n{dsl}"), folder).unwrap(),
            ),
        }
    }

    fn edge(from: &str, to: &str) -> Edge {
        Edge {
            from: from.to_string(),
            to: to.to_string(),
            file: format!("{from}/lib.rs"),
            line: Some(2),
            via: "calls `f()`".to_string(),
            to_id: "f".to_string(),
            to_name: "f".to_string(),
            test: false,
        }
    }

    #[test]
    fn a_chain_to_a_never_folder_is_c0010_with_the_shortest_path() {
        let components = [component("a", "never d\n")];
        let edges = [
            edge("a", "b"),
            edge("a", "x"),
            edge("b", "c"),
            edge("c", "d"),
            edge("x", "d"),
        ];
        let found = TransitiveHelpers::check(&components, &edges);
        assert_eq!(found.len(), 1);
        let finding = &found[0];
        assert_eq!(finding.code, Code::C0010);
        assert_eq!(finding.component.as_deref(), Some("a"));
        assert_eq!(finding.target.as_deref(), Some("d"));
        assert_eq!((finding.file.as_str(), finding.line), ("a/lib.rs", Some(2)));
        assert_eq!(
            finding.message,
            "forbidden dependency: `a` reaches `d` through other components (`a` → `x` → `d`); the spec says `never d`: `a` -> `x` (calls `f()`, a/lib.rs:2); `x` -> `d` (calls `f()`, x/lib.rs:2)"
        );
    }

    #[test]
    fn a_direct_dependency_is_left_to_the_direct_check() {
        let components = [component("a", "never d\n")];
        let edges = [edge("a", "d"), edge("a", "b"), edge("b", "d")];
        assert!(TransitiveHelpers::check(&components, &edges).is_empty());
    }

    #[test]
    fn never_direct_ignores_chains() {
        let components = [component("a", "never direct d\n")];
        let edges = [edge("a", "b"), edge("b", "d")];
        assert!(TransitiveHelpers::check(&components, &edges).is_empty());
    }

    #[test]
    fn a_folder_inside_the_never_folder_counts() {
        let components = [component("a", "never d\n")];
        let edges = [edge("a", "b"), edge("b", "d/inner")];
        let found = TransitiveHelpers::check(&components, &edges);
        assert_eq!(found[0].target.as_deref(), Some("d/inner"));
    }

    #[test]
    fn a_child_does_not_reach_through_its_parent_packages_cargo_edge() {
        let components = [component("pkg/child", "never creds\n")];
        let mut manifest = edge("pkg", "creds");
        manifest.file = "pkg/Cargo.toml".to_string();
        let edges = [edge("pkg/child", "pkg"), manifest];
        assert!(TransitiveHelpers::check(&components, &edges).is_empty());
        // A code edge from the parent is a real chain.
        let edges = [edge("pkg/child", "pkg"), edge("pkg", "creds")];
        assert_eq!(TransitiveHelpers::check(&components, &edges).len(), 1);
    }

    #[test]
    fn a_cycle_does_not_loop_forever() {
        let components = [component("a", "never z\n")];
        let edges = [
            edge("a", "b"),
            edge("b", "a"),
            edge("b", "c"),
            edge("c", "b"),
        ];
        assert!(TransitiveHelpers::check(&components, &edges).is_empty());
    }
}
