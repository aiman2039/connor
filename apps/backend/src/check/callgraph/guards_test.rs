//! Guards against a real index (a `_test` file: not counted as owned code by C0014).
//! `b.spawn` is reached through the gate `b.sandboxed` and around it through `b.run_fast`.

use crate::check::{CheckHelpers, CheckMode, CheckReport, Code, Verdict};
use crate::scip::ScipIndex;

const META: &str = "{ \"title\": \"T\", \"oneLiner\": \"O\" }";

/// A `.connor.md` with two prose lines before the block: DSL line `n` is file line `n + 3`.
fn md(dsl: &str) -> String {
    format!("# T\n\n```connor\n{dsl}```\n")
}

const A_SPEC: &str = "component a
uses b
guard a.handle -> b.spawn via b.sandboxed
guard a.safe -> b.spawn via b.sandboxed
guard a.handle -> b.nothing via b.sandboxed
guard a.safe -> b.unused via b
";

const A_LIB: &str = "pub fn handle() {
    b::sandboxed();
    b::run_fast();
}
pub fn safe() {
    b::sandboxed();
}
#[cfg(test)]
mod tests {
    #[test]
    fn t() {
        b::spawn();
    }
}
";

const B_LIB: &str = "pub fn sandboxed() {
    if allowed() {
        spawn();
    }
}
pub fn run_fast() {
    spawn();
}
fn allowed() -> bool {
    true
}
pub fn spawn() {}
pub fn unused() {}
";

fn workspace() -> crate::scope::TestRepo {
    let dir = crate::scope::TestRepo::new("guards-test");
    for (path, content) in [
        (".connor.jsonc", META.to_string()),
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"2\"\n".to_string(),
        ),
        ("a/.connor.jsonc", META.to_string()),
        ("a/.connor.md", md(A_SPEC)),
        (
            "a/Cargo.toml",
            "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nb = { path = \"../b\" }\n".to_string(),
        ),
        ("a/src/lib.rs", A_LIB.to_string()),
        ("b/.connor.jsonc", META.to_string()),
        (
            "b/Cargo.toml",
            "[package]\nname = \"b\"\nversion = \"0.1.0\"\nedition = \"2021\"\n".to_string(),
        ),
        ("b/src/lib.rs", B_LIB.to_string()),
    ] {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    dir
}

fn rust_analyzer_available() -> bool {
    std::process::Command::new("rust-analyzer")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn claim<'a>(report: &'a CheckReport, label: &str) -> &'a crate::check::Claim {
    report
        .claims
        .iter()
        .find(|c| c.label == label)
        .unwrap_or_else(|| panic!("no claim `{label}`: {:?}", report.claims))
}

#[test]
fn real_index_a_guard_reports_the_shortest_bypass_or_is_proven() {
    if !rust_analyzer_available() {
        crate::scope::test_skip::skipped("rust-analyzer not installed");
        return;
    }
    let dir = workspace();
    let report = CheckHelpers::run(&dir, &ScipIndex::new(), CheckMode::AllStages).unwrap();
    let found: Vec<(Code, &str, Option<usize>, &str)> = report
        .diagnostics
        .iter()
        .map(|d| (d.code, d.file.as_str(), d.line, d.message.as_str()))
        .collect();
    assert_eq!(
        found,
        [
            (
                Code::C0036,
                "a/.connor.md",
                Some(6),
                "guard `a.handle -> b.spawn via b.sandboxed`: `a.handle` reaches `b.spawn` without `b.sandboxed`: a/src/lib.rs:3 calls `run_fast` -> b/src/lib.rs:7 calls `spawn`"
            ),
            (
                Code::C0012,
                "a/.connor.md",
                Some(8),
                "guard `a.handle -> b.nothing via b.sandboxed`: unknown symbol `nothing` in `b`"
            ),
        ],
        "test calls do not count"
    );
    let bypassed = claim(&report, "guard a.handle -> b.spawn via b.sandboxed");
    assert_eq!(bypassed.verdict, Verdict::Violated);
    assert_eq!((bypassed.from.as_str(), bypassed.to.as_str()), ("a", "b"));
    let proven = claim(&report, "guard a.safe -> b.spawn via b.sandboxed");
    assert_eq!(proven.verdict, Verdict::Proven);
    let hops: Vec<(&str, u32)> = proven
        .witness
        .iter()
        .map(|h| (h.file.as_str(), h.line))
        .collect();
    assert_eq!(
        hops,
        [("a/src/lib.rs", 6), ("b/src/lib.rs", 3)],
        "the witness is the path through the gate"
    );
    let vacuous = claim(&report, "guard a.safe -> b.unused via b");
    assert_eq!(vacuous.verdict, Verdict::Proven);
    assert_eq!(
        vacuous.detail.as_deref(),
        Some("no non-test call path from `a.safe` reaches `b.unused`")
    );
}
