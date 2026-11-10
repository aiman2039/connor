//! Code that was not indexed because its indexer is not installed (#633). The check still
//! runs: the findings that only the missing code could disprove (a declared use not seen,
//! a flow step not found, an unused `allow`) are left out, and the claims of those
//! components are unchecked, never proven. A run with code not indexed never passes as
//! verified: `connor check` exits 2 and the turn gate pauses.

use std::collections::BTreeSet;

use serde::Serialize;

use super::claims::{Claim, ClaimKind, Verdict};
use super::components::ComponentHelpers;
use super::diagnostic::{Code, Diagnostic, Stage};
use crate::scip::{MissingFix, ScipGraph};

/// One index that was not built, and the components whose code it covers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotIndexed {
    /// `rust` or `ts <project>`.
    pub indexer: String,
    /// What is missing, on one line.
    pub reason: String,
    /// How to install it, or that it was skipped.
    pub fix: MissingFix,
    /// Component folders that own code this index would cover, sorted.
    pub components: Vec<String>,
}

impl NotIndexed {
    /// The reason and the install commands, on one line (the turn gate, `connor_check`).
    pub fn describe(&self) -> String {
        let mut text = self.reason.clone();
        if !self.fix.install.is_empty() {
            text.push_str(&format!("; install: {}", self.fix.install.join(" | ")));
        }
        text
    }
}

/// Findings that say something is absent from the code. Without the code they are not
/// known; the findings a missing index can only hide (an undeclared or forbidden use) stay.
const ABSENCE: &[Code] = &[
    Code::C0005,
    Code::C0011,
    Code::C0012,
    Code::C0013,
    Code::C0016,
    Code::C0017,
    Code::C0018,
    Code::C0019,
    Code::C0020,
    Code::C0022,
    Code::C0027,
    Code::C0028,
    Code::C0029,
    Code::C0033,
];

pub(super) struct UnindexedHelpers;

impl UnindexedHelpers {
    /// The missing indexes of `graph` and the components (of `folders`) they cover.
    pub(super) fn of(graph: &ScipGraph, folders: &[&str]) -> Vec<NotIndexed> {
        graph
            .not_indexed
            .iter()
            .map(|missing| {
                let components: BTreeSet<String> = missing
                    .folders
                    .iter()
                    .filter_map(|dir| Self::owner(folders, dir))
                    .map(str::to_string)
                    .collect();
                NotIndexed {
                    indexer: missing.indexer.clone(),
                    reason: missing.reason.clone(),
                    fix: missing.fix.clone(),
                    components: components.into_iter().collect(),
                }
            })
            .collect()
    }

    /// Every component some missing index covers.
    pub(super) fn components(list: &[NotIndexed]) -> BTreeSet<String> {
        list.iter()
            .flat_map(|n| n.components.iter().cloned())
            .collect()
    }

    /// True for a code-stage finding about a not-indexed component that the missing code
    /// could have answered: an absence, or an `allow` that matched nothing.
    pub(super) fn unverifiable(finding: &Diagnostic, affected: &BTreeSet<String>) -> bool {
        let about = |name: &Option<String>| name.as_ref().is_some_and(|n| affected.contains(n));
        matches!(finding.stage, Stage::Dependencies | Stage::Flows)
            && (finding.code == Code::C0007 || ABSENCE.contains(&finding.code))
            && (about(&finding.component) || about(&finding.target))
    }

    /// Claims about a not-indexed component that the code did not back: unchecked
    /// instead of proven or open. A claim with a witness (a reference that was indexed)
    /// keeps its verdict, and so do violated and excepted ones.
    pub(super) fn mark_claims(claims: &mut [Claim], list: &[NotIndexed]) {
        for claim in claims.iter_mut() {
            // `forbid` reads the source with tree-sitter: it does not rest on the index.
            if matches!(
                claim.kind,
                ClaimKind::Holds | ClaimKind::Unverified | ClaimKind::Forbid
            ) {
                continue;
            }
            let Some(missing) = list.iter().find(|n| {
                [&claim.component, &claim.from, &claim.to]
                    .iter()
                    .any(|folder| n.components.contains(folder))
            }) else {
                continue;
            };
            let unbacked = match claim.verdict {
                Verdict::Proven => claim.witness.is_empty(),
                Verdict::Open => true,
                _ => false,
            };
            if unbacked {
                claim.verdict = Verdict::Unchecked {
                    why: format!(
                        "not indexed: the {} index was not built ({})",
                        missing.indexer,
                        missing.describe()
                    ),
                };
            }
        }
    }

    /// The deepest component of `folders` that holds the folder `dir`.
    fn owner<'a>(folders: &[&'a str], dir: &str) -> Option<&'a str> {
        folders
            .iter()
            .copied()
            .filter(|f| *f == "." || *f == dir || ComponentHelpers::is_inside(dir, f))
            .max_by_key(|f| if *f == "." { 0 } else { f.len() })
    }
}

#[cfg(test)]
mod tests;
