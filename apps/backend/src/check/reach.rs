//! Shortest chains of non-test calls, for `~>` flow steps and their witness paths.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::scip::ScipRef;

/// Non-test calls between functions, by caller id.
pub(super) struct CallGraph<'a> {
    calls: BTreeMap<&'a str, Vec<&'a ScipRef>>,
}

impl<'a> CallGraph<'a> {
    pub(super) fn new(refs: &'a [ScipRef]) -> Self {
        let mut calls: BTreeMap<&str, Vec<&ScipRef>> = BTreeMap::new();
        for r in refs.iter().filter(|r| !r.from_test && r.callee_callable) {
            if let Some(from) = r.from_id.as_deref()
                && from != r.to_id
            {
                calls.entry(from).or_default().push(r);
            }
        }
        Self { calls }
    }

    /// Every caller id; the start set of a component-level `from`.
    pub(super) fn callers(&self) -> impl Iterator<Item = &'a str> + '_ {
        self.calls.keys().copied()
    }

    /// The shortest chain of at most `max_hops` calls from one of `starts` to a call that
    /// `is_end` accepts. Breadth first, so the chain is a shortest one; ties go to the
    /// first start and the first call in index order.
    pub(super) fn shortest(
        &self,
        starts: &[&'a str],
        max_hops: usize,
        is_end: impl Fn(&ScipRef) -> bool,
    ) -> Option<Vec<&'a ScipRef>> {
        let mut seen: BTreeSet<&str> = starts.iter().copied().collect();
        // How each reached function was entered: the call into it.
        let mut entered: BTreeMap<&str, &ScipRef> = BTreeMap::new();
        let mut queue: VecDeque<(&str, usize)> = starts.iter().map(|s| (*s, 0)).collect();
        while let Some((at, depth)) = queue.pop_front() {
            if depth == max_hops {
                continue;
            }
            for call in self.calls.get(at).into_iter().flatten() {
                if is_end(call) {
                    return Some(Self::path(&entered, call));
                }
                if seen.insert(call.to_id.as_str()) {
                    entered.insert(call.to_id.as_str(), call);
                    queue.push_back((call.to_id.as_str(), depth + 1));
                }
            }
        }
        None
    }

    fn path(entered: &BTreeMap<&str, &'a ScipRef>, last: &'a ScipRef) -> Vec<&'a ScipRef> {
        let mut path = vec![last];
        let mut at = last.from_id.as_deref();
        while let Some(call) = at.and_then(|id| entered.get(id)) {
            path.push(call);
            at = call.from_id.as_deref();
        }
        path.reverse();
        path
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

    fn ids(path: &[&ScipRef]) -> Vec<String> {
        path.iter()
            .map(|r| format!("{}>{}", r.from_id.as_deref().unwrap_or("?"), r.to_id))
            .collect()
    }

    #[test]
    fn finds_the_shortest_chain_within_the_limit() {
        let refs = [
            call("a", "b", false),
            call("b", "c", false),
            call("c", "d", false),
            call("a", "x", false),
            call("x", "d", false),
            call("a", "d", true),
        ];
        let graph = CallGraph::new(&refs);
        let path = graph.shortest(&["a"], 4, |r| r.to_id == "d").unwrap();
        assert_eq!(ids(&path), ["a>x", "x>d"], "test calls do not count");
        assert!(graph.shortest(&["a"], 1, |r| r.to_id == "d").is_none());
        assert_eq!(
            ids(&graph.shortest(&["b"], 2, |r| r.to_id == "d").unwrap()),
            ["b>c", "c>d"]
        );
    }

    #[test]
    fn cycles_end() {
        let refs = [call("a", "b", false), call("b", "a", false)];
        let graph = CallGraph::new(&refs);
        assert!(graph.shortest(&["a"], 8, |r| r.to_id == "z").is_none());
    }
}
