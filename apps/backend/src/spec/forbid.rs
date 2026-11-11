//! `forbid <rule>, <rule>`: code constructs a component's non-test Rust and TypeScript code
//! must not have (#693). `connor check` reports each one as C0035.

use serde::Serialize;

/// One rule of a `forbid` line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecForbidRule"))]
#[serde(rename_all = "snake_case")]
pub enum ForbidRule {
    /// An `unsafe` block, `unsafe fn`, `unsafe impl` or `unsafe trait`.
    Unsafe,
    /// `.unwrap()`, `.expect(…)`, `panic!`, `todo!`, `unimplemented!`, `unreachable!`.
    Panic,
    /// Direct indexing and slicing (`v[i]`, `&s[1..]`): opt-in, as it is common.
    Index,
    /// Inside an `async fn` or `async` block: a `std::sync` lock guard held across
    /// `.await`, or a blocking `std::fs` / `std::thread::sleep` call.
    BlockingInAsync,
}

impl ForbidRule {
    pub const ALL: [Self; 4] = [
        Self::Unsafe,
        Self::Panic,
        Self::Index,
        Self::BlockingInAsync,
    ];

    /// The rule as written after `forbid`.
    pub fn text(self) -> &'static str {
        match self {
            Self::Unsafe => "unsafe",
            Self::Panic => "panic",
            Self::Index => "index",
            Self::BlockingInAsync => "blocking_in_async",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.text() == text)
    }

    /// The rule of an `allow C0035 <rule>:<file>` target.
    pub fn of_target(target: &str) -> Option<Self> {
        Self::parse(target.split_once(':')?.0)
    }
}

/// One rule of a `forbid` line, with its line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "SpecForbid"))]
pub struct Forbid {
    pub rule: ForbidRule,
    pub line: usize,
}

impl Forbid {
    /// `forbid unsafe, panic`: the rules of one line; `Err` is the message.
    pub(super) fn parse_line(rest: &str, line: usize) -> Result<Vec<Self>, String> {
        let names: Vec<&str> = rest
            .split([',', ' '])
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .collect();
        let rules: Option<Vec<Self>> = names
            .iter()
            .map(|n| ForbidRule::parse(n).map(|rule| Self { rule, line }))
            .collect();
        match rules {
            Some(rules) if !rules.is_empty() => Ok(rules),
            _ => Err(
                "expected `forbid <rule>, <rule>` with the rules unsafe, panic, index, blocking_in_async"
                    .to_string(),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{SpecDiff, SpecParser};
    use super::*;

    #[test]
    fn forbid_lists_rules_and_an_allow_names_one_rule_and_file() {
        let spec = SpecParser::parse_dsl(
            "component a\nforbid unsafe, panic\nforbid blocking_in_async\nallow C0035 panic:a/src/lib.rs reason \"x\" until 2027-01-31\n",
            "a",
        )
        .unwrap();
        let rules: Vec<(ForbidRule, usize)> =
            spec.forbids.iter().map(|f| (f.rule, f.line)).collect();
        assert_eq!(
            rules,
            [
                (ForbidRule::Unsafe, 2),
                (ForbidRule::Panic, 2),
                (ForbidRule::BlockingInAsync, 3)
            ]
        );
        assert_eq!(spec.allows[0].target, "panic:a/src/lib.rs");
        for bad in ["forbid", "forbid unwrap", "forbid panic, x"] {
            let errors = SpecParser::parse_dsl(&format!("component a\n{bad}\n"), "a").unwrap_err();
            assert!(
                errors[0].message.starts_with("expected `forbid"),
                "{bad}: {errors:?}"
            );
        }
        let errors =
            SpecParser::parse_dsl("component a\nforbid panic\nforbid panic\n", "a").unwrap_err();
        assert_eq!(errors[0].message, "`forbid panic` appears twice");
        assert!(
            SpecParser::parse_dsl(
                "component a\nallow C0035 panic:../x.rs reason \"x\" until 2027-01-31\n",
                "a"
            )
            .is_err()
        );
    }

    #[test]
    fn adding_a_forbid_rule_tightens_and_removing_one_weakens() {
        let spec = |dsl: &str| SpecParser::parse_dsl(&format!("component a\n{dsl}"), "a").unwrap();
        let diff = SpecDiff::between(Some(&spec("forbid unsafe\n")), &spec("forbid panic\n"));
        assert_eq!(diff.tightens, ["adds `forbid panic`"]);
        assert_eq!(diff.weakens, ["removes `forbid unsafe`"]);
    }
}
