//! Tests: a three-package Cargo workspace with specs, and hooks into per-package indexing
//! (#645), shared by the `scip` and `check` equivalence tests.

use super::NoBuild;
use super::rust_crates::RustCrates;

const SPEC: &str = "{ \"title\": \"T\", \"oneLiner\": \"O\" }\n";

fn md(dsl: &str) -> String {
    format!("# T\n\n```connor\n{dsl}```\n")
}

fn manifest(name: &str, deps: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{deps}")
}

/// `app` (lib, bin, integration test) -> `mid` -> `base`; `app` dev-depends on `base`;
/// `base` has a build script (never run).
pub(crate) fn workspace(tag: &str) -> crate::scope::TestRepo {
    let dir = crate::scope::TestRepo::new(&format!("scip-crates-{tag}"));
    let files = [
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"base\", \"mid\", \"app\"]\nresolver = \"2\"\n".to_string(),
        ),
        (".connor.jsonc", SPEC.to_string()),
        ("base/Cargo.toml", manifest("base", "")),
        ("base/build.rs", "fn main() {}\n".to_string()),
        (
            "base/src/lib.rs",
            "pub fn value() -> u8 {\n    1\n}\npub struct Item;\nimpl Item {\n    pub fn get(&self) -> u8 {\n        value()\n    }\n}\n"
                .to_string(),
        ),
        (
            "mid/Cargo.toml",
            manifest("mid", "[dependencies]\nbase = { path = \"../base\" }\n"),
        ),
        (
            "mid/src/lib.rs",
            "pub fn double() -> u8 {\n    base::value() * 2\n}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() {\n        assert_eq!(super::double(), 2);\n    }\n}\n"
                .to_string(),
        ),
        (
            "app/Cargo.toml",
            manifest(
                "app",
                "[dependencies]\nmid = { path = \"../mid\" }\n[dev-dependencies]\nbase = { path = \"../base\" }\n",
            ),
        ),
        ("app/src/lib.rs", "pub fn run() -> u8 {\n    mid::double()\n}\n".to_string()),
        ("app/src/main.rs", "fn main() {\n    let _ = app::run();\n}\n".to_string()),
        ("app/tests/t.rs", "#[test]\nfn t() {\n    assert_eq!(base::value(), 1);\n}\n".to_string()),
    ];
    for (path, body) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }
    for (folder, dsl) in [
        ("base", "component base\n"),
        ("mid", "component mid\nuses base\n"),
        (
            "app",
            "component app\nuses mid\nflow f\n  app.run -> mid.double\n  app.run ~> base.value\n  mid.double -> app.run\n",
        ),
    ] {
        std::fs::write(dir.join(folder).join(".connor.jsonc"), SPEC).unwrap();
        std::fs::write(dir.join(folder).join(".connor.md"), md(dsl)).unwrap();
    }
    // As in a real repo: the first `cargo metadata` would write it and change every key.
    let lock = std::process::Command::new("cargo")
        .args(["generate-lockfile", "--offline"])
        .current_dir(&dir)
        .envs(NoBuild::ENV)
        .output()
        .unwrap();
    assert!(lock.status.success(), "{lock:?}");
    dir
}

/// A leaf edit: `app` now calls `base` directly (an undeclared dependency).
pub(crate) const APP_EDIT: &str = "pub fn run() -> u8 {\n    mid::double()\n}\npub fn direct() -> u8 {\n    base::Item.get()\n}\n";

pub(crate) fn rust_analyzer_available() -> bool {
    std::process::Command::new("rust-analyzer")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// A body-only dependency edit: every package depends on `base`.
pub(crate) const BASE_EDIT: &str = "pub fn value() -> u8 {\n    2\n}\npub struct Item;\nimpl Item {\n    pub fn get(&self) -> u8 {\n        value()\n    }\n}\n";

/// `true` makes this thread's Rust index one `rust-analyzer scip .` run.
pub(crate) fn workspace_only(on: bool) {
    RustCrates::workspace_only_for_test(on);
}

/// The packages the last per-package rust-analyzer run of this thread indexed, sorted.
pub(crate) fn take_last_members() -> Vec<String> {
    let mut members = RustCrates::take_last_members_for_test();
    members.sort();
    members
}

/// A dependency edit that adds a public item to `base`.
pub(crate) const BASE_SURFACE_EDIT: &str = "pub fn value() -> u8 {\n    2\n}\npub fn extra() {}\npub struct Item;\nimpl Item {\n    pub fn get(&self) -> u8 {\n        value()\n    }\n}\n";
