#![allow(clippy::unwrap_used, reason = "test assertions may panic")]
//! `connor config show` and managed locks, with a temp home folder.

use std::path::Path;
use std::process::{Command, Output};

use connor_backend::scope::TestRepo;

fn folder(tag: &str, files: &[(&str, &str)]) -> TestRepo {
    let dir = TestRepo::new(tag);
    for (path, content) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    dir
}

fn connor(home: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_connor"));
    for name in [
        "CONNOR_PROVIDER",
        "CONNOR_MODEL",
        "CONNOR_EFFORT",
        "CONNOR_NOTIFY",
        "CONNOR_WORKTREES",
        "CONNOR_FEEDBACK",
        "CONNOR_WATCH",
        "CONNOR_FETCH_TOOLS",
    ] {
        command.env_remove(name);
    }
    command.env("HOME", home).args(args).output().unwrap()
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn show_origin_lists_layers_overrides_and_locks() {
    let home = folder(
        "config-home",
        &[(
            ".connor/settings.managed.jsonc",
            "{ \"model\": { \"provider\": \"anthropic\" } }",
        )],
    );
    let shared = "{ \"title\": \"T\", \"feedback\": \"off\" }";
    let repo = folder(
        "config-repo",
        &[
            (".connor.jsonc", shared),
            (
                ".connor/settings.local.jsonc",
                "{ \"feedback\": \"on\", \"model\": { \"provider\": \"openai\" } }",
            ),
        ],
    );
    let root = repo.to_str().unwrap();
    let out = connor(&home, &["config", "show", "--origin", "--root", root]);
    let shown = text(&out);
    assert_eq!(out.status.code(), Some(0), "{shown}");
    assert!(shown.contains("feedback = on  [local "), "{shown}");
    assert!(shown.contains("ignored: off from shared "), "{shown}");
    assert!(
        shown.contains("model.provider = anthropic  [managed "),
        "{shown}"
    );
    assert!(
        shown.contains("ignored: openai from local ")
            && shown.contains("locked by managed settings"),
        "{shown}"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join(".connor.jsonc")).unwrap(),
        shared
    );

    let plain = text(&connor(&home, &["config", "show", "--root", root]));
    assert!(plain.contains("feedback = on\n"), "{plain}");
    assert!(!plain.contains("ignored"), "{plain}");
}

#[test]
fn a_flag_cannot_change_a_locked_key() {
    let home = folder(
        "config-home",
        &[(
            ".connor/settings.managed.jsonc",
            "{ \"model\": { \"provider\": \"anthropic\" } }",
        )],
    );
    let repo = folder("config-repo", &[(".connor.jsonc", "{ \"title\": \"T\" }")]);
    let root = repo.to_str().unwrap();
    let out = connor(
        &home,
        &[
            "--trust",
            "chat",
            "--root",
            root,
            "--provider",
            "openai",
            "--model",
            "gpt-5",
            "hi",
        ],
    );
    assert_eq!(out.status.code(), Some(2));
    let shown = text(&out);
    assert!(
        shown.contains("`model.provider` is locked to `anthropic` by managed settings"),
        "{shown}"
    );
}

#[test]
fn a_broken_user_file_stops_the_command() {
    let home = folder("config-home", &[(".connor/settings.jsonc", "{ nope")]);
    let repo = folder("config-repo", &[]);
    let out = connor(&home, &["config", "show", "--root", repo.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out).contains("is not valid JSONC"), "{}", text(&out));
}

/// Each command with `--root` reads the settings of that repo, not of the current folder.
#[test]
fn every_command_reads_the_settings_of_its_root() {
    let home = folder("config-home", &[]);
    let good = folder("config-cwd", &[]);
    let bad = folder("config-root", &[(".connor/settings.local.jsonc", "{ nope")]);
    let root = bad.to_str().unwrap();
    for args in [
        &["check"][..],
        &["chat", "--list"],
        &["context", "."],
        &["init", "--dry-run"],
        &["spec", "mermaid"],
        &["spec", "migrate"],
        &["spec", "replay"],
        &["api", "snapshot"],
        &["api", "diff"],
        &["api", "semver"],
        &["api", "expose", "a"],
        &["trace", "import", "x.jsonl"],
        &["trace", "verify", "x.jsonl", "--machine", "m"],
        &["approve", "a"],
        &["hooks", "install"],
        &["hooks", "uninstall"],
        &["config", "show"],
        &["usage"],
        &["tools", "install"],
        &["memory", "list"],
        &["memory", "add", "text"],
        &["worktree", "list"],
        &["worktree", "clean"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_connor"))
            .env("HOME", &*home)
            .current_dir(&*good)
            .args(args)
            .args(["--root", root])
            .output()
            .unwrap();
        let shown = text(&out);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {shown}");
        assert!(shown.contains("is not valid JSONC"), "{args:?}: {shown}");
    }
}
