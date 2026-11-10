//! Transitive effects against a real index (a `_test` file: not counted as owned code by
//! C0014). `b` opens a socket two calls down; `a`, `d`, `e` and `f` call into `b`.

use crate::check::{CheckHelpers, CheckMode, Code};
use crate::scip::ScipIndex;

const META: &str = "{ \"title\": \"T\", \"oneLiner\": \"O\" }";

/// A `.connor.md` with two prose lines before the block: DSL line `n` is file line `n + 3`.
fn md(dsl: &str) -> String {
    format!("# T\n\n```connor\n{dsl}```\n")
}

const B_LIB: &str = "pub fn outer() -> bool {
    connect()
}
fn connect() -> bool {
    std::net::TcpStream::connect(\"127.0.0.1:1\").is_ok()
}
pub fn pure() -> u8 {
    1
}
#[cfg(test)]
mod tests {
    #[test]
    fn t() {
        let _ = super::outer();
    }
}
";

fn workspace() -> crate::scope::TestRepo {
    let dir = crate::scope::TestRepo::new("effects-test");
    let crate_toml = |name: &str, dep: bool| {
        let deps = if dep {
            "\n[dependencies]\nb = { path = \"../b\" }\n"
        } else {
            ""
        };
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{deps}")
    };
    let mut files = vec![
        (".connor.jsonc".to_string(), META.to_string()),
        (
            ".connor.md".to_string(),
            md("component .\neffect net = crate:std::net\n"),
        ),
        (
            "Cargo.toml".to_string(),
            "[workspace]\nmembers = [\"a\", \"b\", \"d\", \"e\", \"f\"]\nresolver = \"2\"\n"
                .to_string(),
        ),
        ("b/.connor.jsonc".to_string(), META.to_string()),
        ("b/.connor.md".to_string(), md("component b\n")),
        ("b/Cargo.toml".to_string(), crate_toml("b", false)),
        ("b/src/lib.rs".to_string(), B_LIB.to_string()),
    ];
    for (name, rule, body) in [
        ("a", "never transitive effect net", "b::outer()"),
        ("d", "never effect net", "b::outer()"),
        ("e", "effects transitive none", "b::outer()"),
        ("f", "effects transitive none", "b::pure() == 1"),
    ] {
        files.push((format!("{name}/.connor.jsonc"), META.to_string()));
        files.push((
            format!("{name}/.connor.md"),
            md(&format!("component {name}\nuses b\n{rule}\n")),
        ));
        files.push((format!("{name}/Cargo.toml"), crate_toml(name, true)));
        files.push((
            format!("{name}/src/lib.rs"),
            format!("pub fn run() -> bool {{\n    {body}\n}}\n"),
        ));
    }
    for (path, content) in files {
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

#[test]
fn real_index_transitive_effects_print_the_shortest_chain() {
    if !rust_analyzer_available() {
        crate::scope::test_skip::skipped("rust-analyzer not installed");
        return;
    }
    let dir = workspace();
    let report = CheckHelpers::run(&dir, &ScipIndex::new(), CheckMode::AllStages).unwrap();
    let found: Vec<(Code, &str, Option<usize>, String)> = report
        .diagnostics
        .iter()
        .map(|d| (d.code, d.file.as_str(), d.line, d.message.clone()))
        .collect();
    let chain = |from: &str| {
        format!(
            "{from}/src/lib.rs:2 calls `outer` -> b/src/lib.rs:2 calls `connect` -> b/src/lib.rs:5 uses `std::net`"
        )
    };
    assert_eq!(
        found,
        [
            (
                Code::C0023,
                "a/.connor.md",
                Some(6),
                format!(
                    "`a` has effect `net` through `crate:std::net` by a chain of calls, but its spec forbids it: {}",
                    chain("a")
                )
            ),
            (
                Code::C0023,
                "e/.connor.md",
                Some(6),
                format!(
                    "`e` has effect `net` through `crate:std::net` by a chain of calls, but its `effects` list does not name it: {}",
                    chain("e")
                )
            ),
        ],
        "`never effect` (d) stays direct-only; `f` reaches no effect; test calls do not count"
    );
}
