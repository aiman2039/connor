#![allow(clippy::unwrap_used, reason = "test assertions may panic")]
//! A Rust toolchain without the `rust-src` component (#895): `connor check` and
//! `connor doctor` with a `rustc` that names a sysroot without `std` sources.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

use connor_backend::scope::TestRepo;

const FIX: &str = "rustup component add rust-src";

fn repo() -> TestRepo {
    let dir = TestRepo::new("rust-src-repo");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    for (path, content) in [
        (".connor.jsonc", "{ \"title\": \"T\", \"oneLiner\": \"O\" }"),
        (
            "Cargo.toml",
            "[package]\nname = \"fx\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        ("src/lib.rs", "pub fn a() -> u8 {\n    1\n}\n"),
    ] {
        std::fs::write(dir.join(path), content).unwrap();
    }
    dir
}

/// A folder with a `rustc` whose sysroot is empty; every other call is the real one's.
fn no_sources() -> TestRepo {
    let dir = TestRepo::new("rust-src-bin");
    let path = std::env::var("PATH").unwrap();
    let script = format!(
        "#!/bin/sh\ncase \"$*\" in\n*sysroot*) echo '{}/sysroot' ;;\n*) PATH='{path}' exec rustc \"$@\" ;;\nesac\n",
        dir.display()
    );
    let rustc = dir.join("rustc");
    std::fs::write(&rustc, script).unwrap();
    std::fs::set_permissions(&rustc, std::fs::Permissions::from_mode(0o755)).unwrap();
    dir
}

/// `connor <command>` on the trusted `repo`, with `first` first on `PATH`.
fn connor(command: &str, repo: &Path, first: Option<&Path>) -> Output {
    let path = std::env::var_os("PATH").unwrap();
    let dirs = first
        .map(Path::to_path_buf)
        .into_iter()
        .chain(std::env::split_paths(&path));
    Command::new(env!("CARGO_BIN_EXE_connor"))
        .args([command, "--root"])
        .arg(repo)
        .env("CONNOR_TRUST_REPO", "1")
        .env("PATH", std::env::join_paths(dirs).unwrap())
        .output()
        .unwrap()
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn has_rust_analyzer() -> bool {
    let run = Command::new("rust-analyzer").arg("--version").output();
    run.is_ok_and(|out| out.status.success())
}

#[test]
fn an_index_made_with_the_sources_is_not_used_without_them() {
    if !has_rust_analyzer() {
        return;
    }
    let (repo, bin) = (repo(), no_sources());
    let with = connor("check", &repo, None);
    assert_eq!(with.status.code(), Some(0), "{}", text(&with));

    let without = connor("check", &repo, Some(&bin));
    let out = text(&without);
    assert_eq!(without.status.code(), Some(2), "{out}");
    assert!(out.contains("the Rust toolchain has no rust-src"), "{out}");
    assert!(out.contains(FIX), "{out}");
    assert!(out.contains("unverified: "), "{out}");

    let again = connor("check", &repo, None);
    assert_eq!(again.status.code(), Some(0), "{}", text(&again));
}

#[test]
fn doctor_names_the_missing_sources_and_the_fix() {
    if !has_rust_analyzer() {
        return;
    }
    let (repo, bin) = (repo(), no_sources());
    let without = connor("doctor", &repo, Some(&bin));
    let out = text(&without);
    assert_eq!(without.status.code(), Some(1), "{out}");
    assert!(
        out.contains("FAIL  indexer rust: the Rust toolchain has no rust-src"),
        "{out}"
    );
    assert!(out.contains(&format!("fix: {FIX}\n")), "{out}");

    let with = text(&connor("doctor", &repo, None));
    assert!(with.contains("ok    indexer rust: "), "{with}");
}
