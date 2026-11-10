#![allow(clippy::unwrap_used, reason = "test assertions may panic")]
//! `connor api semver` (#689): never runs the tool in an untrusted repo, reports a
//! missing tool as not checked, and, when `cargo-semver-checks` is installed, finds a
//! removed `pub fn` since the baseline commit.

use std::path::Path;
use std::process::Command;

use connor_backend::api::SemverHelpers;
use connor_backend::scope::TestRepo;

fn fixture(name: &str) -> TestRepo {
    let dir = TestRepo::new(&format!("semver-{name}")).canonical();
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"semver-fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/lib.rs"),
        "pub fn kept() {}\npub fn gone() {}\n",
    )
    .unwrap();
    dir
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn connor(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_connor"));
    command
        .args(["api", "semver"])
        .args(args)
        .args(["--root", dir.to_str().unwrap()]);
    command
}

#[cfg(unix)]
#[test]
fn an_untrusted_repo_runs_no_semver_tool() {
    use std::os::unix::fs::PermissionsExt;
    let dir = fixture("untrusted");
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let tool = bin.join("cargo-semver-checks");
    std::fs::write(
        &tool,
        format!("#!/bin/sh\necho ran > '{}'\n", dir.join("ran").display()),
    )
    .unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = connor(&dir, &[])
        .env_remove("CONNOR_TRUST_REPO")
        .env("HOME", dir.join("home"))
        .env("PATH", &bin)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(2), "{text}");
    assert!(text.contains("is not trusted"), "{text}");
    assert!(!dir.join("ran").exists());
}

#[test]
fn a_missing_tool_is_not_checked() {
    let dir = fixture("missing");
    let empty = dir.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let out = connor(&dir, &["--format", "json"])
        .env("PATH", &empty)
        .env("CARGO_HOME", &empty)
        .output()
        .unwrap();
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(2), "{value}");
    assert_eq!(value["semver"]["status"], "not_checked");
    assert!(
        value["semver"]["reason"]
            .as_str()
            .unwrap()
            .contains("cargo install --locked cargo-semver-checks")
    );
}

/// Runs the real tool; skipped when it is not installed.
#[test]
fn a_removed_pub_fn_is_a_major_break_since_the_baseline() {
    if SemverHelpers::find_tool_from_env().is_none() {
        let _ = std::io::Write::write_all(
            &mut std::io::stderr(),
            b"skipped: cargo-semver-checks is not installed\n",
        );
        return;
    }
    let dir = fixture("real");
    git(&dir, &["init", "-q"]);
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "base"]);
    std::fs::write(dir.join("src/lib.rs"), "pub fn kept() {}\n").unwrap();
    let out = connor(&dir, &["--baseline", "HEAD"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("function_missing"), "{text}");
}
