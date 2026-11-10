#![allow(clippy::unwrap_used, reason = "test assertions may panic")]
//! `connor doctor` on fixture repos, with a temp home folder.

use std::path::Path;
use std::process::{Command, Output};

use connor_backend::scope::TestRepo;

const API_KEY: &str = "sk-doctor-secret-key-value";
const GH_TOKEN: &str = "gho_doctorSecretTokenValue";

fn folder(tag: &str, files: &[(&str, &str)]) -> TestRepo {
    let dir = TestRepo::new(tag);
    for (path, content) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    dir
}

/// `connor doctor` with a home of its own, no trust and one API key.
fn doctor(home: &Path, repo: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_connor"));
    for name in [
        "CONNOR_TRUST_REPO",
        "CONNOR_PROVIDERS",
        "CONNOR_SANDBOX",
        "CONNOR_SKIP_INDEX",
        "CONNOR_FETCH_TOOLS",
        "OPENAI_API_KEY",
        "OPENROUTER_API_KEY",
    ] {
        command.env_remove(name);
    }
    command
        .env("HOME", home)
        .env("ANTHROPIC_API_KEY", API_KEY)
        .args(["doctor", "--root"])
        .arg(repo);
    command
}

/// Every file and folder under `dir`, sorted, with file sizes.
fn listing(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        for entry in std::fs::read_dir(&next).unwrap().flatten() {
            let path = entry.path();
            let meta = entry.metadata().unwrap();
            out.push(format!("{} {}", path.display(), meta.len()));
            if meta.is_dir() {
                stack.push(path);
            }
        }
    }
    out.sort();
    out
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[cfg(unix)]
#[test]
fn doctor_writes_nothing_and_prints_no_key() {
    use std::os::unix::fs::PermissionsExt;

    let repo = folder(
        "doctor-repo",
        &[
            ("Cargo.toml", "[workspace]\n"),
            ("web/tsconfig.json", "{}"),
            ("web/package.json", "{}"),
        ],
    );
    let home = folder("doctor-home", &[]);
    // A `gh` that is logged in: it prints its token, which doctor must drop.
    let tools = folder("doctor-tools", &[]);
    let gh = tools.join("gh");
    std::fs::write(&gh, format!("#!/bin/sh\necho {GH_TOKEN}\n")).unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let before = (listing(&repo), listing(&home));

    let json = doctor(&home, &repo)
        .env("CONNOR_GH", &gh)
        .args(["--format", "json"])
        .output()
        .unwrap();
    let text = doctor(&home, &repo).env("CONNOR_GH", &gh).output().unwrap();
    assert_eq!(
        (listing(&repo), listing(&home)),
        before,
        "doctor wrote a file"
    );
    for out in [&json, &text] {
        let all = format!("{}{}", stdout(out), String::from_utf8_lossy(&out.stderr));
        assert!(!all.contains(API_KEY) && !all.contains(GH_TOKEN), "{all}");
    }

    let report: serde_json::Value = serde_json::from_str(&stdout(&json)).unwrap();
    let checks = report["checks"].as_array().unwrap();
    let status = |name: &str| {
        checks
            .iter()
            .find(|c| c["name"] == name)
            .map_or("missing", |c| c["status"].as_str().unwrap())
    };
    assert_eq!(status("gh"), "ok");
    assert_eq!(status("repo trust"), "warn");
    assert_eq!(status("settings"), "ok");
    assert_eq!(status("provider anthropic"), "ok");
    assert_eq!(status("git"), "ok");
    for group in ["indexer", "sandbox"] {
        assert!(checks.iter().any(|c| c["group"] == group), "{report}");
    }
    // The TypeScript project has no `node_modules`: the fix is the install command.
    let web = checks
        .iter()
        .find(|c| c["name"] == "indexer typescript (web)")
        .unwrap();
    if web["status"] == "fail" {
        assert_eq!(web["fix"][0], "cd web && npm ci");
    }
    // Every problem names a fix, and the exit code follows the failures.
    let mut failed = false;
    for check in checks {
        if check["status"] != "ok" {
            assert!(!check["fix"].as_array().unwrap().is_empty(), "{check}");
        }
        failed |= check["status"] == "fail";
    }
    assert_eq!(report["healthy"], !failed);
    let code = i32::from(failed);
    assert_eq!(json.status.code(), Some(code), "{report}");
    assert_eq!(text.status.code(), Some(code));
    assert!(stdout(&text).starts_with("connor doctor: "));
}

#[test]
fn doctor_reports_a_broken_settings_file_and_a_missing_git() {
    let repo = folder("doctor-broken-repo", &[("README.md", "x\n")]);
    let home = folder(
        "doctor-broken-home",
        &[(".connor/settings.jsonc", "{ nope")],
    );
    let empty = folder("doctor-empty-path", &[]);
    let out = doctor(&home, &repo)
        .env("PATH", &*empty)
        .env_remove("CONNOR_GH")
        .output()
        .unwrap();
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("\nFAIL  settings: "), "{text}");
    assert!(text.contains("settings.jsonc"), "{text}");
    assert!(
        text.contains("\nFAIL  git: git not found on PATH"),
        "{text}"
    );
    assert!(text.contains("\nwarn  gh: gh not found on PATH"), "{text}");
    assert!(text.contains("\nnot healthy: "), "{text}");
}
