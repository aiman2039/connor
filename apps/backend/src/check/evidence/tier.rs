//! How strong the evidence of a `holds` statement is: `example` (a plain test), `property`
//! (a test that uses a property-testing package, from the SCIP external references) or
//! `proof` (a Kani harness, `by kani …`). A statement has the tier of its strongest test.

use serde::Serialize;

use crate::scip::ScipGraph;

/// The evidence tier of a `holds` claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum EvidenceTier {
    /// A plain `#[test]` or vitest test: one example.
    Example,
    /// A test that uses `proptest`, `quickcheck`, `bolero` or `fast-check`.
    Property,
    /// A Kani bounded model-checking harness (`#[kani::proof]`).
    Proof,
}

/// Rust crates (and their `_`/`-` companions, such as `quickcheck_macros`) and npm
/// packages whose use makes a test a property test.
const PROPERTY_CRATES: [&str; 3] = ["proptest", "quickcheck", "bolero"];
const PROPERTY_NPM: &str = "fast-check";

impl EvidenceTier {
    /// The tier's name, as written in the JSON and the text output.
    pub fn name(self) -> &'static str {
        match self {
            Self::Example => "example",
            Self::Property => "property",
            Self::Proof => "proof",
        }
    }

    /// `property` when test code of `file` on lines `start..=end` (1-based) references a
    /// property-testing package in the index; else `example`.
    pub(super) fn of_test(graph: &ScipGraph, file: &str, start: u32, end: u32) -> Self {
        let property = graph.externals.iter().any(|r| {
            r.from_test
                && r.from_file == file
                && (start..=end).contains(&r.line)
                && Self::is_property_package(&r.manager, &r.package)
        });
        if property {
            Self::Property
        } else {
            Self::Example
        }
    }

    fn is_property_package(manager: &str, package: &str) -> bool {
        match manager {
            "cargo" => PROPERTY_CRATES.iter().any(|name| {
                package
                    .strip_prefix(name)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with(['_', '-']))
            }),
            "npm" => package == PROPERTY_NPM || package.starts_with("@fast-check/"),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scip::ExternalRef;

    fn external(manager: &str, package: &str, line: u32, from_test: bool) -> ExternalRef {
        ExternalRef {
            from_file: "a/src/lib.rs".to_string(),
            manager: manager.to_string(),
            package: package.to_string(),
            path: Vec::new(),
            from_test,
            line,
        }
    }

    #[test]
    fn a_test_that_uses_a_property_package_is_property() {
        let graph = ScipGraph {
            externals: vec![
                external("cargo", "std", 3, true),
                external("cargo", "proptest", 12, true),
                external("cargo", "quickcheck_macros", 30, true),
                external("cargo", "proptester", 40, true),
                external("cargo", "bolero", 50, false),
                external("npm", "@fast-check/vitest", 60, true),
            ],
            ..ScipGraph::default()
        };
        let tier = |start, end| EvidenceTier::of_test(&graph, "a/src/lib.rs", start, end);
        assert_eq!(tier(1, 5), EvidenceTier::Example);
        assert_eq!(tier(10, 20), EvidenceTier::Property);
        assert_eq!(tier(29, 35), EvidenceTier::Property);
        assert_eq!(tier(38, 42), EvidenceTier::Example, "not a property crate");
        assert_eq!(tier(48, 52), EvidenceTier::Example, "not test code");
        assert_eq!(tier(60, 60), EvidenceTier::Property);
        assert_eq!(
            EvidenceTier::of_test(&graph, "b/src/lib.rs", 10, 20),
            EvidenceTier::Example
        );
        assert!(EvidenceTier::Proof > EvidenceTier::Property);
        assert!(EvidenceTier::Property > EvidenceTier::Example);
    }
}
