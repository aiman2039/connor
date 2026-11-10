#![allow(clippy::unwrap_used, reason = "test assertions may panic")]
//! `connor init --auto` end to end through the `connor` binary, with a scripted model
//! (`--scripted`: no network). Covers the success criteria of plan #534.

use std::path::Path;
use std::process::{Command, Output};

use connor_backend::scope::TestRepo;
use serde_json::{Value, json};

fn fixture(files: &[(&str, &str)]) -> TestRepo {
    let dir = TestRepo::new("init-auto-cli");
    for (path, content) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    dir
}

/// One model answer per ask, in order: the components each ask names.
fn script(dir: &Path, asks: &[&[&str]]) -> std::path::PathBuf {
    let turns: Vec<Value> = asks
        .iter()
        .map(|folders| {
            let components: Vec<Value> = folders
                .iter()
                .map(|f| {
                    json!({
                        "component": f,
                        "purpose": format!("Does {f}"),
                        "overview": format!("{f} does its work."),
                        "invariants": [format!("{f} keeps its state")],
                        "sideEffects": "None.",
                        "notes": "- Run the tests.",
                        "rules": []
                    })
                })
                .collect();
            let text = json!({ "components": components }).to_string();
            json!({ "content": [{ "type": "text", "text": text }], "stop": "end_turn" })
        })
        .collect();
    let path = dir.join("home").join("script.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, Value::Array(turns).to_string()).unwrap();
    path
}

/// `connor` in `dir` with a home folder of its own and no model settings.
fn connor(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_connor"))
        .env("HOME", dir.join("home"))
        .env_remove("CONNOR_PROVIDER")
        .env_remove("CONNOR_MODEL")
        .env_remove("CONNOR_REPLAY")
        .args(args)
        .arg("--root")
        .arg(dir)
        .output()
        .unwrap()
}

fn auto(dir: &Path, script: &Path) -> Output {
    connor(
        dir,
        &["init", "--auto", "--scripted", script.to_str().unwrap()],
    )
}

/// Every `.connor.md` and `.connor.jsonc` in the repo (not the home folder), sorted.
fn specs(dir: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(folder) = stack.pop() {
        for entry in std::fs::read_dir(&folder).unwrap().flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if path.is_dir() {
                if !matches!(
                    name.as_str(),
                    "home" | "target" | ".connor-cache" | ".connor-state"
                ) {
                    stack.push(path);
                }
            } else if name == ".connor.md" || name == ".connor.jsonc" {
                let rel = path
                    .strip_prefix(dir)
                    .unwrap()
                    .to_string_lossy()
                    .to_string();
                out.push((rel, std::fs::read_to_string(&path).unwrap()));
            }
        }
    }
    out.sort();
    out
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn a_repo_with_no_connor_files_ends_filled_and_checked_and_a_second_run_changes_nothing() {
    let dir = fixture(&[("a/package.json", "{}"), ("b/package.json", "{}")]);
    let script = script(&dir, &[&["a", "b"], &["."]]);
    let out = auto(&dir, &script);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out));
    let said = text(&out);
    for want in ["created .connor.jsonc", "filled a", "filled b", "filled ."] {
        assert!(said.contains(want), "{want}\n{said}");
    }
    let files = specs(&dir);
    let specs_md: Vec<&(String, String)> = files
        .iter()
        .filter(|(p, _)| p.ends_with(".connor.md"))
        .collect();
    assert_eq!(specs_md.len(), 3, "{files:?}");
    for (path, content) in &specs_md {
        assert!(content.contains("## Overview"), "{path}\n{content}");
        assert!(
            content.contains("reason \"proposed by model\""),
            "{path}\n{content}"
        );
        assert!(!content.contains("TODO: one line"), "{path}\n{content}");
    }
    let check = connor(&dir, &["check"]);
    assert_eq!(check.status.code(), Some(0), "{}", text(&check));

    // A second run asks nothing (the script is empty) and changes nothing.
    let empty = dir.join("home").join("empty.json");
    std::fs::write(&empty, "[]").unwrap();
    let again = auto(&dir, &empty);
    assert_eq!(again.status.code(), Some(0), "{}", text(&again));
    assert!(
        text(&again).contains("0 file(s) changed"),
        "{}",
        text(&again)
    );
    assert_eq!(specs(&dir), files);
}

#[test]
fn a_cycle_ends_with_exit_1_and_nothing_silenced() {
    let rust_analyzer = Command::new("rust-analyzer").arg("--version").output();
    if !rust_analyzer.is_ok_and(|o| o.status.success()) {
        // Skipped: rust-analyzer is not installed.
        return;
    }
    let a_spec = "# A\n\n```connor\ncomponent src/a\nuses src/b\nnever src/c\n```\n";
    let dir = fixture(&[
        (
            "Cargo.toml",
            "[package]\nname = \"x\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\npath = \"src/lib.rs\"\n",
        ),
        ("src/lib.rs", "pub mod a;\npub mod b;\npub mod c;\n"),
        ("src/a/.connor.jsonc", r#"{ "title": "A" }"#),
        ("src/a/.connor.md", a_spec),
        (
            "src/a/mod.rs",
            "pub const A: u8 = 1;\npub fn b() -> u8 {\n    crate::b::B\n}\n",
        ),
        ("src/b/.connor.jsonc", r#"{ "title": "B" }"#),
        (
            "src/b/.connor.md",
            "# B\n\n```connor\ncomponent src/b\nuses src/a\n```\n",
        ),
        (
            "src/b/mod.rs",
            "pub const B: u8 = 2;\npub fn a() -> u8 {\n    crate::a::A\n}\n",
        ),
        ("src/c/.connor.jsonc", r#"{ "title": "C" }"#),
        ("src/c/mod.rs", "pub const C: u8 = 3;\n"),
    ]);
    let script = script(&dir, &[&["src/a", "src/b", "src/c"], &["."]]);
    let out = auto(&dir, &script);
    let said = text(&out);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(said.contains("the code breaks a rule"), "{said}");
    assert!(said.contains("[C0015]"), "{said}");
    assert!(
        said.contains("see `connor check --explain C0015`"),
        "{said}"
    );
    assert!(!dir.join("connor-coverage.json").exists());
    assert!(!dir.join("connor-api.json").exists());
    for (path, content) in specs(&dir) {
        assert!(!content.contains("allow "), "{path}\n{content}");
        assert!(!content.contains("acyclic off"), "{path}\n{content}");
    }
    // The rules from before the run are all still there.
    let a = std::fs::read_to_string(dir.join("src/a/.connor.md")).unwrap();
    for line in ["component src/a", "uses src/b", "never src/c"] {
        assert!(a.contains(&format!("\n{line}\n")), "{line}\n{a}");
    }
    let check = connor(&dir, &["check"]);
    assert_eq!(check.status.code(), Some(1), "{}", text(&check));
}
