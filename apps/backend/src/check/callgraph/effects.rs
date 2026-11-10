//! Transitive effects (#687): `never transitive effect net` and `effects transitive …` also
//! forbid an effect that the component's code reaches through a chain of non-test calls
//! into other components. One bottom-up pass over the call graph's strongly connected
//! components per effect set says which functions reach the effect; a breadth-first search
//! gives the shortest chain for the finding.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};

use super::{FnGraph, FnNode};
use crate::check::deps::DependencyHelpers;
use crate::scip::{ExternalCall, ScipGraph};
use crate::spec::{EffectSet, PackageManager};

/// The shortest call chain from a component's code to an effect.
pub(in crate::check) struct EffectChain {
    /// The effect set member the last function uses (`crate:reqwest`).
    pub(in crate::check) member: String,
    /// `file:line calls `name`` per call, then `file:line uses `path`` for the effect.
    pub(in crate::check) hops: Vec<String>,
}

impl EffectChain {
    pub(in crate::check) fn text(&self) -> String {
        self.hops.join(" -> ")
    }
}

/// What the transitive effect rules read, built once per check.
pub(in crate::check) struct TransitiveEffects<'a> {
    scip: &'a ScipGraph,
    calls: &'a FnGraph,
    /// Third-party references per function, first line first.
    uses: HashMap<FnNode, Vec<&'a ExternalCall>>,
    /// The component that owns each function (non-test code only).
    owner: Vec<Option<&'a str>>,
    /// Which functions reach each effect set, by set name.
    reach: RefCell<BTreeMap<String, Vec<bool>>>,
}

impl<'a> TransitiveEffects<'a> {
    pub(in crate::check) fn new(
        scip: &'a ScipGraph,
        calls: &'a FnGraph,
        folders: &[&'a str],
    ) -> Self {
        let mut uses: HashMap<FnNode, Vec<&ExternalCall>> = HashMap::new();
        for call in &scip.external_calls {
            if let Some(node) = calls.node(&call.from_id) {
                uses.entry(node).or_default().push(call);
            }
        }
        for list in uses.values_mut() {
            list.sort_by_key(|c| (c.line, &c.from_file));
        }
        let files: HashMap<&str, &str> = scip
            .symbols
            .iter()
            .filter(|s| !s.test)
            .map(|s| (s.id.as_str(), s.file.as_str()))
            .collect();
        let owner = calls
            .nodes()
            .map(|node| {
                files
                    .get(calls.id(node))
                    .and_then(|file| DependencyHelpers::owner(folders, file))
            })
            .collect();
        Self {
            scip,
            calls,
            uses,
            owner,
            reach: RefCell::new(BTreeMap::new()),
        }
    }

    /// The external reference of `node` that is a member of `set`, with that member.
    fn hit(&self, node: FnNode, set: &EffectSet) -> Option<(&'a ExternalCall, String)> {
        self.uses.get(&node)?.iter().find_map(|call| {
            let manager = PackageManager::of_scip(&call.manager)?;
            set.members
                .iter()
                .find(|m| m.same_package(manager, &call.package) && call.path.starts_with(&m.path))
                .map(|m| (*call, m.text()))
        })
    }

    /// The shortest chain of non-test calls from a function of `component` (its own code,
    /// not its sub-components) to a function that uses a member of `set`.
    pub(in crate::check) fn chain(&self, component: &str, set: &EffectSet) -> Option<EffectChain> {
        let mut cache = self.reach.borrow_mut();
        let reach = cache
            .entry(set.name.clone())
            .or_insert_with(|| self.calls.reaches(|n| self.hit(n, set).is_some()));
        let starts: Vec<FnNode> = self
            .calls
            .sorted_nodes()
            .into_iter()
            .filter(|n| self.owner[n.index()] == Some(component) && reach[n.index()])
            .collect();
        if starts.is_empty() {
            return None;
        }
        let (end, path) = self.calls.shortest(
            self.scip,
            &starts,
            |n| self.hit(n, set).is_some(),
            |_| false,
        )?;
        let (effect, member) = self.hit(end, set)?;
        let mut hops: Vec<String> = path
            .iter()
            .map(|r| format!("{}:{} calls `{}`", r.from_file, r.line, r.callee_name))
            .collect();
        hops.push(format!(
            "{}:{} uses `{}`",
            effect.from_file,
            effect.line,
            std::iter::once(effect.package.as_str())
                .chain(effect.path.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join("::")
        ));
        Some(EffectChain { member, hops })
    }
}

#[cfg(test)]
#[path = "effects_test.rs"]
mod tests;
