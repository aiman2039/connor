//! `connor check` on a per-package Rust index equals the check on a whole-workspace one (#645).

use crate::check::{CheckHelpers, CheckMode, CheckReport, Code};
use crate::scip::ScipIndex;
use crate::scip::rust_crates_fixture::{
    APP_EDIT, BASE_EDIT, rust_analyzer_available, take_last_members, workspace, workspace_only,
};

fn check(dir: &std::path::Path) -> CheckReport {
    CheckHelpers::run(dir, &ScipIndex::new(), CheckMode::AllStages).unwrap()
}

/// A leaf edit after a cold check re-indexes the leaf only, and a body-only edit of a
/// dependency re-indexes that dependency only; each time the findings and claims equal
/// those of a check whose Rust index is one `rust-analyzer scip .` run of the same sources.
#[test]
fn per_package_index_gives_the_same_check_as_a_full_workspace_index() {
    if !rust_analyzer_available() {
        crate::scope::test_skip::skipped("rust-analyzer not installed");
        return;
    }
    let inc = workspace("check-inc");
    check(&inc);
    assert_eq!(take_last_members(), ["app", "base", "mid"]);
    std::fs::write(inc.join("app/src/lib.rs"), APP_EDIT).unwrap();
    let incremental = check(&inc);
    assert_eq!(
        take_last_members(),
        ["app"],
        "a leaf edit re-indexes the leaf only"
    );

    let full = workspace("check-full");
    std::fs::write(full.join("app/src/lib.rs"), APP_EDIT).unwrap();
    workspace_only(true);
    let whole = check(&full);
    workspace_only(false);

    assert!(
        incremental
            .diagnostics
            .iter()
            .any(|d| d.code == Code::C0004),
        "{:?}",
        incremental.diagnostics
    );
    assert!(!incremental.claims.is_empty());
    assert_eq!(incremental.diagnostics, whole.diagnostics);
    assert_eq!(incremental.claims, whole.claims);

    // A body-only edit of `base`, which every package depends on, re-indexes `base` only.
    std::fs::write(inc.join("base/src/lib.rs"), BASE_EDIT).unwrap();
    let incremental = check(&inc);
    assert_eq!(take_last_members(), ["base"], "the dependents are reused");
    std::fs::write(full.join("base/src/lib.rs"), BASE_EDIT).unwrap();
    workspace_only(true);
    let whole = check(&full);
    workspace_only(false);
    assert_eq!(incremental.diagnostics, whole.diagnostics);
    assert_eq!(incremental.claims, whole.claims);
}
