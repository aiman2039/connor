use std::path::Path;

use super::*;
use crate::check::{CheckHelpers, CheckMode, Stage};

const META: &str = "{ \"title\": \"T\", \"oneLiner\": \"O\" }";

fn fixture(files: &[(&str, &str)]) -> crate::scope::TestRepo {
    let dir = crate::scope::TestRepo::new("fix-test");
    for (path, content) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    dir
}

fn check(dir: &Path) -> CheckReport {
    CheckHelpers::run(dir, &ScipIndex::new(), CheckMode::AllStages).unwrap()
}

fn plan(dir: &Path, report: &CheckReport, add_uses: bool) -> FixPlan {
    FixHelpers::plan(dir, &ScipIndex::new(), report, FixOptions { add_uses }).unwrap()
}

fn codes(diagnostics: &[Diagnostic]) -> Vec<Code> {
    diagnostics.iter().map(|d| d.code).collect()
}

fn read(dir: &Path, file: &str) -> String {
    std::fs::read_to_string(dir.join(file)).unwrap()
}

const SPEC: &str = "# A\n\nuses b in prose stays.\n\n```connor\n# Component a\ncomponent a\npurpose \"A\"  # why\n\n# deps\nuses b\nallow C0004 b reason \"later\"  # temp\n# end\n```\n\nTail.\n";

/// A minimal `.connor.md` around `dsl`.
fn md(dsl: &str) -> String {
    format!("```connor\n{dsl}```\n")
}

/// `a` declares `b` and allows a C0004 on `b`, but has no code: C0005 and C0007.
fn stale() -> crate::scope::TestRepo {
    fixture(&[
        (".connor.jsonc", META),
        ("a/.connor.jsonc", "{ \"title\": \"A\" }"),
        ("a/.connor.md", SPEC),
        ("b/.connor.jsonc", META),
    ])
}

#[test]
fn stale_uses_and_allow_are_removed_keeping_comments() {
    let dir = stale();
    let report = check(&dir);
    assert_eq!(codes(&report.diagnostics), [Code::C0005, Code::C0007]);
    let plan = plan(&dir, &report, false);
    assert_eq!(
        plan.fixed,
        [
            Fixed {
                code: Code::C0005,
                file: "a/.connor.md".to_string(),
                change: "removed `b` from `uses`".to_string(),
            },
            Fixed {
                code: Code::C0007,
                file: "a/.connor.md".to_string(),
                change: "removed `allow C0004 b`".to_string(),
            },
        ]
    );
    assert!(FixHelpers::unresolved(&report, &plan).is_empty());
    FixHelpers::write(&dir, &plan).unwrap();
    assert_eq!(
        read(&dir, "a/.connor.md"),
        "# A\n\nuses b in prose stays.\n\n```connor\n# Component a\ncomponent a\npurpose \"A\"  # why\n\n# deps\n# end\n```\n\nTail.\n"
    );
    let again = check(&dir);
    assert!(again.diagnostics.is_empty(), "{:?}", again.diagnostics);
    let second = self::plan(&dir, &again, true);
    assert!(second.fixed.is_empty() && second.changes.is_empty());
}

#[test]
fn dry_run_diff_writes_nothing() {
    let dir = fixture(&[
        (".connor.jsonc", META),
        ("a/.connor.jsonc", META),
        ("a/.connor.md", SPEC),
        ("b/.connor.jsonc", META),
        ("web/package.json", "{ \"description\": \"The web app\" }"),
    ]);
    let report = check(&dir);
    let plan = plan(&dir, &report, false);
    let diff = FixHelpers::diff(&plan);
    assert!(
        diff.contains("--- a/a/.connor.md\n+++ b/a/.connor.md\n"),
        "{diff}"
    );
    assert!(diff.contains("\n-uses b\n"), "{diff}");
    assert!(
        diff.contains("--- /dev/null\n+++ b/web/.connor.md\n"),
        "{diff}"
    );
    assert!(diff.contains("+component web\n"), "{diff}");
    assert_eq!(read(&dir, "a/.connor.md"), SPEC);
    assert!(!dir.join("web/.connor.jsonc").exists());
    assert!(!dir.join("web/.connor.md").exists());
}

#[test]
fn c0001_creates_draft_metadata_with_init() {
    let dir = fixture(&[
        (".connor.jsonc", META),
        ("web/package.json", "{ \"description\": \"The web app\" }"),
        ("tool/package.json", "{}"),
    ]);
    let report = check(&dir);
    let plan = plan(&dir, &report, false);
    let paths: Vec<&str> = plan.changes.iter().map(|c| c.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "tool/.connor.jsonc",
            "tool/.connor.md",
            "web/.connor.jsonc",
            "web/.connor.md"
        ]
    );
    assert_eq!(
        plan.todo,
        ["replace the placeholder `purpose` in `tool/.connor.md`"]
    );
    assert_eq!(
        plan.fixed[1].change,
        "created draft `web/.connor.jsonc`, `web/.connor.md`"
    );
    FixHelpers::write(&dir, &plan).unwrap();
    assert_eq!(
        read(&dir, "web/.connor.md"),
        "# web\n\nThe web app\n\n```connor\ncomponent web\npurpose \"The web app\"\n```\n"
    );
    assert!(!dir.join("AGENTS.md").exists());
    let again = check(&dir);
    assert!(again.diagnostics.is_empty(), "{:?}", again.diagnostics);
}

#[test]
fn unparseable_spec_is_never_touched() {
    let broken = &md("component a\nuses b\nflwo f\n");
    let dir = fixture(&[
        (".connor.jsonc", META),
        ("a/.connor.jsonc", META),
        ("a/.connor.md", broken),
        ("b/.connor.jsonc", META),
    ]);
    let mut report = check(&dir);
    assert_eq!(codes(&report.diagnostics), [Code::C0008]);
    // Even a finding that names the broken spec gets no edit.
    report.diagnostics.push(Diagnostic {
        file: "a/.connor.md".to_string(),
        line: Some(2),
        code: Code::C0005,
        message: "declared dependency `b` is not used by `a`".to_string(),
        help: None,
        component: Some("a".to_string()),
        target: Some("b".to_string()),
        stage: Stage::Dependencies,
    });
    let plan = plan(&dir, &report, true);
    assert!(plan.changes.is_empty() && plan.fixed.is_empty());
    assert_eq!(&read(&dir, "a/.connor.md"), broken);
}

fn undeclared(target: &str) -> Diagnostic {
    Diagnostic {
        file: "a/src/lib.rs".to_string(),
        line: Some(2),
        code: Code::C0004,
        message: format!("undeclared dependency: `a` uses `{target}`"),
        help: None,
        component: Some("a".to_string()),
        target: Some(target.to_string()),
        stage: Stage::Dependencies,
    }
}

#[test]
fn undeclared_uses_are_added_only_when_asked_and_never_for_never() {
    let spec = &md("component a\n# no deps yet\nnever c\n");
    let dir = fixture(&[
        (".connor.jsonc", META),
        ("a/.connor.jsonc", META),
        ("a/.connor.md", spec),
        ("b/.connor.jsonc", META),
        ("c/.connor.jsonc", META),
    ]);
    let mut report = check(&dir);
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    report.diagnostics = vec![undeclared("b"), undeclared("c")];
    assert!(plan(&dir, &report, false).changes.is_empty());
    let plan = plan(&dir, &report, true);
    assert_eq!(
        plan.changes[0].after,
        md("component a\nuses b\n# no deps yet\nnever c\n")
    );
    assert_eq!(
        codes(&FixHelpers::unresolved(&report, &plan)),
        [Code::C0004]
    );
    assert_eq!(plan.fixed[0].change, "added `b` to `uses`");
}

fn rust_analyzer_available() -> bool {
    std::process::Command::new("rust-analyzer")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

#[test]
fn real_index_fix_uses_declares_the_dependency() {
    if !rust_analyzer_available() {
        crate::scope::test_skip::skipped("rust-analyzer not installed");
        return;
    }
    let dir = fixture(&[
        (".connor.jsonc", META),
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"2\"\n",
        ),
        ("a/.connor.jsonc", META),
        ("a/.connor.md", &md("component a\n")),
        (
            "a/Cargo.toml",
            "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nb = { path = \"../b\" }\n",
        ),
        ("a/src/lib.rs", "pub fn run() -> u8 {\n    b::hello()\n}\n"),
        ("b/.connor.jsonc", META),
        (
            "b/Cargo.toml",
            "[package]\nname = \"b\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        ("b/src/lib.rs", "pub fn hello() -> u8 {\n    1\n}\n"),
    ]);
    let report = check(&dir);
    assert_eq!(codes(&report.diagnostics), [Code::C0004]);
    let plan = plan(&dir, &report, true);
    FixHelpers::write(&dir, &plan).unwrap();
    assert_eq!(read(&dir, "a/.connor.md"), md("component a\nuses b\n"));
    assert!(check(&dir).diagnostics.is_empty());
}

#[test]
fn a_one_liner_that_differs_from_purpose_is_removed() {
    let dir = fixture(&[
        (".connor.jsonc", META),
        (
            "a/.connor.jsonc",
            "// keep\n{\n  \"title\": \"A\",\n  \"oneLiner\": \"old\",\n  \"status\": \"draft\"\n}\n",
        ),
        ("a/.connor.md", &md("component a\npurpose \"new\"\n")),
    ]);
    let report = check(&dir);
    assert_eq!(codes(&report.diagnostics), [Code::C0026]);
    let plan = plan(&dir, &report, false);
    assert_eq!(plan.fixed[0].code, Code::C0026);
    FixHelpers::write(&dir, &plan).unwrap();
    assert_eq!(
        read(&dir, "a/.connor.jsonc"),
        "// keep\n{\n  \"title\": \"A\",\n  \"status\": \"draft\"\n}\n"
    );
    assert!(check(&dir).diagnostics.is_empty());
}
