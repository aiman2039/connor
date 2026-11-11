//! `generated` names against a real index (a `_test` file: not counted as owned code by
//! C0014). `b` declares the symbols its build script makes; the build script never runs.

use crate::check::{CheckHelpers, CheckMode, CheckReport, Code, Verdict};
use crate::scip::ScipIndex;

const META: &str = "{ \"title\": \"T\", \"oneLiner\": \"O\" }";

/// A `.connor.md` with two prose lines before the block: DSL line `n` is file line `n + 3`.
fn md(dsl: &str) -> String {
    format!("# T\n\n```connor\n{dsl}```\n")
}

const B_SPEC: &str = "component b
generated Greeter, make_greeter by \"build.rs (prost)\"
generated hello by \"stale\"
expose hello, Greeter
expose make_greeter, missing
entry b.make_greeter
";

const A_SPEC: &str = "component a
uses b
never c
flow greet
  a.run -> b.make_greeter
  b.make_greeter -> b.Greeter::say_hello
  branch a.run -> b.hello
  branch a.run -> b.unknown
  branch a.run -> c.Thing
  emits b.Greeter
flow shape
  a.run -> b.Greeter
  a.run -> b.hello
";

fn workspace() -> crate::scope::TestRepo {
    let dir = crate::scope::TestRepo::new("generated-test");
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
        ("a/src/lib.rs", "pub fn run() -> u8 {\n    b::hello()\n}\n".to_string()),
        ("b/.connor.jsonc", META.to_string()),
        ("b/.connor.md", md(B_SPEC)),
        (
            "b/Cargo.toml",
            "[package]\nname = \"b\"\nversion = \"0.1.0\"\nedition = \"2021\"\n".to_string(),
        ),
        (
            "b/build.rs",
            "fn main() {\n    panic!(\"connor never runs a build script\");\n}\n".to_string(),
        ),
        (
            "b/src/lib.rs",
            "include!(concat!(env!(\"OUT_DIR\"), \"/greeter.rs\"));\npub fn hello() -> u8 {\n    1\n}\n".to_string(),
        ),
        ("c/.connor.jsonc", META.to_string()),
        ("c/.connor.md", md("component c\ngenerated Thing by \"a macro\"\n")),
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

fn verdict<'a>(report: &'a CheckReport, label: &str) -> &'a Verdict {
    &report
        .claims
        .iter()
        .find(|c| c.label == label)
        .unwrap_or_else(|| panic!("no claim `{label}`: {:?}", report.claims))
        .verdict
}

fn unchecked(name: &str) -> Verdict {
    Verdict::Unchecked {
        why: format!(
            "`{name}` is declared `generated` (by \"build.rs (prost)\"): not in the index, so this is not verified against code"
        ),
    }
}

#[test]
fn real_index_generated_names_are_claims_not_proof() {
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
                Code::C0012,
                "a/.connor.md",
                Some(11),
                "flow `greet` step `a.run -> b.unknown`: unknown symbol `unknown` in `b`"
            ),
            (
                Code::C0012,
                "a/.connor.md",
                Some(12),
                "flow `greet` step `a.run -> c.Thing`: `c` is under `never c` of `a`"
            ),
            (
                Code::C0018,
                "a/.connor.md",
                Some(16),
                "flow `shape` step `a.run -> b.hello` does not continue from `b.Greeter`; start the line with `branch` to leave an earlier point"
            ),
            (
                Code::C0012,
                "b/.connor.md",
                Some(6),
                "`hello` is in the index; remove it from `generated`"
            ),
            (
                Code::C0019,
                "b/.connor.md",
                Some(8),
                "`expose missing` names no symbol of `b` (outside tests)"
            ),
            (
                Code::C0012,
                "b/.connor.md",
                Some(9),
                "entry `b.make_greeter`: `b.make_greeter` is declared `generated`; an entry point needs a function in the index"
            ),
        ],
        "no C0011 for a declared end, no C0011 for `emits b.Greeter`, no C0019 for `expose Greeter`"
    );
    assert_eq!(
        verdict(&report, "greet: a.run -> b.make_greeter"),
        &unchecked("make_greeter")
    );
    assert_eq!(
        verdict(&report, "greet: b.make_greeter -> b.Greeter::say_hello"),
        &unchecked("make_greeter"),
        "a type covers its members"
    );
    assert_eq!(
        verdict(&report, "greet: a.run -> b.hello"),
        &Verdict::Proven
    );
    assert_eq!(
        verdict(&report, "expose hello, Greeter"),
        &unchecked("Greeter")
    );
    assert_eq!(
        verdict(&report, "expose make_greeter, missing").name(),
        "violated",
        "a real finding on the line wins"
    );
}
