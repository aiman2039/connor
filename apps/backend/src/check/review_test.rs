//! Tests of the review facts, C0027 / C0028 and `connor approve` (a `_test` file: not
//! counted as owned code by C0014).

use super::super::CheckHelpers;
use super::*;
use crate::scip::ScipIndex;

const SPEC_ROOT: &str = "{ \"title\": \"T\", \"oneLiner\": \"O\" }";

fn md(dsl: &str) -> String {
    format!("# T\n\n```connor\n{dsl}```\n")
}

fn fixture(files: &[(&str, &str)]) -> crate::scope::TestRepo {
    let dir = crate::scope::TestRepo::new("review-test");
    for (path, content) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    dir
}

fn run(dir: &std::path::Path) -> super::super::CheckReport {
    super::super::CheckHelpers::run(dir, &ScipIndex::new(), super::super::CheckMode::AllStages)
        .unwrap()
}

fn codes(report: &super::super::CheckReport) -> Vec<(Code, &str, Option<usize>)> {
    report
        .diagnostics
        .iter()
        .map(|d| (d.code, d.file.as_str(), d.line))
        .collect()
}

fn facts(uses: &[&str], items: &[&str]) -> ComponentFacts {
    let facts = ApprovedFacts {
        uses: uses.iter().map(|s| (*s).to_string()).collect(),
        items: items.iter().map(|s| (*s).to_string()).collect(),
        packages: Vec::new(),
    };
    ComponentFacts {
        fingerprint: ReviewHelpers::fingerprint(&facts),
        facts,
    }
}

#[test]
fn changes_name_what_is_new_and_removed() {
    let old = facts(&["a"], &["Struct X", "Function f"]);
    let now = facts(&["a", "b", "c"], &["Struct X", "Function g"]);
    assert_eq!(
        ReviewHelpers::changes(&old.fingerprint, Some(&old.facts), &now),
        "2 new dependencies (`b`, `c`), 1 new public item (`Function g`), 1 removed public item (`Function f`)"
    );
    // No stored list: the fingerprint parts say what changed.
    assert_eq!(
        ReviewHelpers::changes(&old.fingerprint, None, &now),
        "uses 1→3, items changed"
    );
    assert_eq!(ReviewHelpers::changes("old", None, &now), "facts changed");
    let many = facts(&["a", "b", "c", "d", "e"], &[]);
    let empty = facts(&[], &[]);
    assert_eq!(
        ReviewHelpers::changes(&empty.fingerprint, Some(&empty.facts), &many),
        "5 new dependencies (`a`, `b`, `c`, …)"
    );
}

#[test]
fn fingerprint_is_stable_and_counts_each_part() {
    let a = facts(&["x"], &["Struct S"]);
    assert_eq!(a, facts(&["x"], &["Struct S"]));
    assert!(a.fingerprint.starts_with("uses:1:"), "{}", a.fingerprint);
    assert!(a.fingerprint.contains(" items:1:"), "{}", a.fingerprint);
    assert!(a.fingerprint.contains(" packages:0:"), "{}", a.fingerprint);
}

#[test]
fn approval_is_tied_to_the_facts_fingerprint() {
    let dir = fixture(&[
        (".connor.jsonc", SPEC_ROOT),
        (
            "a/.connor.jsonc",
            "{ \"title\": \"A\", \"oneLiner\": \"O\", \"status\": \"approved\" }",
        ),
        (
            "a/package.json",
            "{ \"dependencies\": { \"left-pad\": \"1\" } }",
        ),
        ("b/.connor.jsonc", SPEC_ROOT),
        ("b/package.json", "{}"),
    ]);
    // Approved, but never reviewed against the facts.
    let report = run(&dir);
    assert_eq!(codes(&report), [(Code::C0027, "a/.connor.jsonc", None)]);
    assert!(!report.failed(), "a warning");
    let approved = CheckHelpers::approve(&dir, &ScipIndex::new(), &[]).unwrap();
    assert_eq!(approved.len(), 3, "--all approves every component");
    assert!(run(&dir).diagnostics.is_empty());

    std::fs::write(
        dir.join("a/package.json"),
        "{ \"dependencies\": { \"left-pad\": \"1\", \"zod\": \"3\" } }",
    )
    .unwrap();
    let report = run(&dir);
    assert_eq!(codes(&report), [(Code::C0027, "a/.connor.jsonc", None)]);
    assert_eq!(
        report.diagnostics[0].message,
        "approved, but the code facts changed since: 1 new package (`npm|dependencies|zod`)"
    );
    // `require reviewed` makes it an error.
    std::fs::write(
        dir.join(".connor.md"),
        md("component .\nrequire reviewed\n"),
    )
    .unwrap();
    let report = run(&dir);
    assert_eq!(codes(&report), [(Code::C0028, "a/.connor.jsonc", None)]);
    assert!(report.failed());

    let again = CheckHelpers::approve(&dir, &ScipIndex::new(), &["a".to_string()]).unwrap();
    assert_eq!(
        again[0].changes.as_deref(),
        Some("1 new package (`npm|dependencies|zod`)")
    );
    assert!(run(&dir).diagnostics.is_empty());
    assert!(CheckHelpers::approve(&dir, &ScipIndex::new(), &["nope".to_string()]).is_err());
}
