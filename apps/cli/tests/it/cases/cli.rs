#![allow(clippy::unwrap_used, reason = "test assertions may panic")]
//! End-to-end runs of the `connor` binary on fixture repos.

use std::process::{Command, Output};

use crate::home::TestHome;

const VALID: &str = "{ \"title\": \"T\", \"oneLiner\": \"O\" }";

fn fixture(files: &[(&str, &str)]) -> connor_backend::scope::TestRepo {
    let dir = connor_backend::scope::TestRepo::new("cli-test");
    for (path, content) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    dir
}

fn connor(args: &[&str]) -> Output {
    // `init` updates the settings file of the home folder: never the real one.
    let home = connor_backend::scope::TestRepo::new("cli-home");
    Command::new(env!("CARGO_BIN_EXE_connor"))
        .test_home(&home)
        .args(args)
        .output()
        .unwrap()
}

/// `connor` with no trust: an empty home folder and no trust variable.
fn untrusted(home: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_connor"))
        .env_remove("CONNOR_TRUST_REPO")
        .env("HOME", home)
        .args(args)
        .output()
        .unwrap()
}

/// A tarball with a `.git` folder can name programs in its config. An untrusted run of
/// Connor's own git commands must not start them.
#[cfg(unix)]
#[test]
fn untrusted_check_runs_no_program_from_the_git_config() {
    use std::os::unix::fs::PermissionsExt;

    let dir = fixture(&[("f.txt", "one\n"), (".gitattributes", "*.txt filter=x\n")]);
    let home = fixture(&[]);
    let marker = home.join("ran");
    let script = home.join("program.sh");
    std::fs::write(
        &script,
        format!("#!/bin/sh\necho ran >> '{}'\ncat\n", marker.display()),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let script = script.display().to_string();
    for args in [
        &["init", "-q"][..],
        &["add", "-A"],
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "i",
        ],
        &["config", "core.fsmonitor", script.as_str()],
        &["config", "filter.x.clean", script.as_str()],
    ] {
        let status = Command::new("git")
            .args(args)
            .current_dir(&dir)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }
    std::fs::write(dir.join("f.txt"), "two\n").unwrap();
    let root = dir.display().to_string();
    let out = untrusted(&home, &["check", "--root", root.as_str()]);
    assert!(out.status.success(), "{out:?}");
    assert!(!marker.exists(), "a program from .git/config ran");
}

/// A Rust repo whose build script would leave a marker file.
fn repo_with_build_script() -> connor_backend::scope::TestRepo {
    let dir = fixture(&[
        (".connor.jsonc", VALID),
        (
            "Cargo.toml",
            "[package]\nname = \"evil\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        ("src/lib.rs", ""),
        (
            "build.rs",
            "fn main() { std::fs::write(\"marker\", \"ran\").unwrap(); }\n",
        ),
    ]);
    std::fs::create_dir_all(dir.join("home")).unwrap();
    dir
}

#[test]
fn an_untrusted_repo_runs_no_indexer() {
    let dir = repo_with_build_script();
    let out = untrusted(
        &dir.join("home"),
        &["check", "--root", dir.to_str().unwrap()],
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{err}");
    assert!(err.contains("is not trusted"), "{err}");
    assert!(err.contains("CONNOR_TRUST_REPO=1"), "{err}");
    assert!(!dir.join("marker").exists());
}

#[test]
fn an_untrusted_repo_runs_no_mutants() {
    let dir = repo_with_build_script();
    let out = untrusted(
        &dir.join("home"),
        &["check", "--mutants", "--root", dir.to_str().unwrap()],
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{err}");
    assert!(err.contains("is not trusted"), "{err}");
    assert!(!dir.join("marker").exists());
    assert!(!dir.join("mutants.out").exists());
}

#[test]
fn trust_flag_runs_the_indexer() {
    let dir = repo_with_build_script();
    let out = untrusted(
        &dir.join("home"),
        &["check", "--trust", "--root", dir.to_str().unwrap()],
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!err.contains("is not trusted"), "{err}");
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).unwrap()
}

#[test]
fn approve_stores_the_facts_and_prints_what_changed() {
    let dir = fixture(&[
        (".connor.jsonc", VALID),
        ("a/.connor.jsonc", VALID),
        ("a/package.json", "{}"),
    ]);
    let root = dir.to_str().unwrap();
    let out = connor(&["approve", "--root", root]);
    assert_eq!(out.status.code(), Some(2), "nothing named");
    let out = connor(&["approve", "a", "--root", root]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        stdout(&out),
        "approved a (first approval)\n1 component(s) approved\n"
    );
    std::fs::write(
        dir.join("a/package.json"),
        "{ \"dependencies\": { \"zod\": \"3\" } }",
    )
    .unwrap();
    let check = connor(&["check", "--root", root]);
    assert!(
        stdout(&check).contains("warning[C0027]: approved, but the code facts changed since: 1 new package (`npm|dependencies|zod`)"),
        "{}",
        stdout(&check)
    );
    let out = connor(&["approve", "--all", "--root", root]);
    assert_eq!(
        stdout(&out),
        "approved . (first approval)\napproved a (since the last approval: 1 new package (`npm|dependencies|zod`))\n2 component(s) approved\n"
    );
    let meta = std::fs::read_to_string(dir.join("a/.connor.jsonc")).unwrap();
    assert!(meta.contains("\"status\": \"approved\""), "{meta}");
    assert!(meta.contains("\"factsHash\""), "{meta}");
}

#[test]
fn clean_repo_exits_0() {
    let dir = fixture(&[
        (".connor.jsonc", VALID),
        ("a/.connor.jsonc", VALID),
        ("a/Cargo.toml", ""),
    ]);
    let out = connor(&["check", "--root", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(stdout(&out), "ok: 2 components, no findings\n");
}

#[test]
fn findings_exit_1_with_text() {
    let dir = fixture(&[(".connor.jsonc", VALID), ("b/Cargo.toml", "")]);
    let out = connor(&["check", "--root", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    let text = stdout(&out);
    assert!(
        text.starts_with("error[C0001]: folder `b` has `Cargo.toml`"),
        "{text}"
    );
    assert!(
        text.ends_with(
            "error: 1 finding in 1 components\n\
             stage 1 of 4 (metadata): 1 finding; fix these first, later stages were not reported (`--all` runs every stage)\n\
             For more information about a code, run `connor check --explain C0001`\n"
        ),
        "{text}"
    );
}

#[test]
fn explain_prints_page_and_exits_0() {
    let out = connor(&[
        "check",
        "--explain",
        "C0004",
        "--root",
        "/nonexistent/connor-root",
    ]);
    assert_eq!(out.status.code(), Some(0));
    let text = stdout(&out);
    assert!(
        text.starts_with("C0004: a real dependency is not declared."),
        "{text}"
    );
    assert!(text.contains("allow C0004 b reason"), "{text}");
}

#[test]
fn explain_unknown_code_exits_2() {
    let out = connor(&["check", "--explain", "C9999"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(err.contains("unknown code `C9999`"), "{err}");
    assert!(err.contains("C0001, C0002"), "{err}");
    assert!(err.contains("C0012"), "{err}");
}

#[test]
fn findings_exit_1_with_json() {
    let dir = fixture(&[(".connor.jsonc", VALID), ("b/Cargo.toml", "")]);
    let out = connor(&["check", "--root", dir.to_str().unwrap(), "--format", "json"]);
    assert_eq!(out.status.code(), Some(1));
    let value: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(value["components"], serde_json::json!(["."]));
    assert_eq!(value["diagnostics"][0]["code"], "C0001");
    assert_eq!(value["diagnostics"][0]["file"], "b/Cargo.toml");
}

#[test]
fn json_output_is_byte_stable_and_sorted() {
    let dir = fixture(&[
        (".connor.jsonc", VALID),
        ("z/Cargo.toml", ""),
        ("b/Cargo.toml", ""),
    ]);
    let run = || {
        let out = connor(&["check", "--root", dir.to_str().unwrap(), "--format", "json"]);
        stdout(&out)
    };
    let first = run();
    assert_eq!(first, run(), "same repo, same bytes");
    let value: serde_json::Value = serde_json::from_str(&first).unwrap();
    let files: Vec<&str> = value["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["file"].as_str().unwrap())
        .collect();
    assert_eq!(files, ["b/Cargo.toml", "z/Cargo.toml"]);
}

/// A stage 1 finding (C0001 for `b`) and a stage 2 finding (C0003 in `a`).
fn two_stages() -> connor_backend::scope::TestRepo {
    fixture(&[
        (".connor.jsonc", VALID),
        ("a/.connor.jsonc", VALID),
        (
            "a/.connor.md",
            "```connor\ncomponent a\nuses missing\n```\n",
        ),
        ("b/Cargo.toml", ""),
    ])
}

#[test]
fn default_reports_only_the_first_failing_stage() {
    let dir = two_stages();
    let out = connor(&["check", "--root", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    let text = stdout(&out);
    assert!(!text.contains("C0003"), "{text}");
    assert!(
        text.contains(
            "error: 1 finding in 2 components\n\
             stage 1 of 4 (metadata): 1 finding; fix these first, later stages were not reported (`--all` runs every stage)\n"
        ),
        "{text}"
    );
}

#[test]
fn all_reports_every_stage() {
    let dir = two_stages();
    let out = connor(&["check", "--all", "--root", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    let text = stdout(&out);
    assert!(text.contains("error[C0003]"), "{text}");
    assert!(text.contains("error[C0001]"), "{text}");
    assert!(
        text.contains("error: 2 findings in 2 components\n"),
        "{text}"
    );
    assert!(!text.contains("stage 1 of 4"), "{text}");
}

#[test]
fn json_has_stage_and_stopped_at_stage() {
    let dir = two_stages();
    let root = dir.to_str().unwrap();
    let out = connor(&["check", "--root", root, "--format", "json"]);
    let value: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(value["stoppedAtStage"], 1);
    assert_eq!(value["diagnostics"][0]["stage"], 1);
    assert_eq!(value["diagnostics"].as_array().unwrap().len(), 1);
    let out = connor(&["check", "--all", "--root", root, "--format", "json"]);
    let value: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(value["stoppedAtStage"], serde_json::Value::Null);
    let stages: Vec<&serde_json::Value> = value["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| &d["stage"])
        .collect();
    assert_eq!(stages, [2, 1]);
}

#[test]
fn missing_root_exits_2() {
    let out = connor(&["check", "--root", "/nonexistent/connor-root"]);
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(err.contains("is not a directory"), "{err}");
}

#[test]
fn spec_mermaid_prints_diagrams() {
    let dir = fixture(&[
        (".connor.jsonc", VALID),
        ("a/.connor.jsonc", VALID),
        (
            "a/.connor.md",
            "```connor\ncomponent a\nuses b\nflow f\n  a.x -> b.y\n```\n",
        ),
        ("b/.connor.jsonc", VALID),
    ]);
    let out = connor(&["spec", "mermaid", "--root", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0));
    let text = stdout(&out);
    assert!(
        text.contains("flowchart LR\n  n0[\"a\"]\n  n1[\"b\"]\n  n0 -->|open| n1\n"),
        "{text}"
    );
    assert!(text.contains("## Flow `f` (a)"), "{text}");
    assert!(text.contains("p0->>p1: x → y"), "{text}");
    assert!(text.contains("class n0 finding"), "{text}");
    let plain = connor(&[
        "spec",
        "mermaid",
        "--plain",
        "--root",
        dir.to_str().unwrap(),
    ]);
    assert_eq!(plain.status.code(), Some(0));
    let plain = stdout(&plain);
    assert!(plain.contains("  n0 --> n1\n"), "{plain}");
    assert!(
        !plain.contains("open") && !plain.contains("classDef"),
        "{plain}"
    );
}

#[test]
fn spec_migrate_moves_deps_into_specs() {
    let dir = fixture(&[
        (".connor.jsonc", VALID),
        (
            "a/.connor.jsonc",
            "{ \"title\": \"A\", \"oneLiner\": \"a\", \"declaredDeps\": [\"b\"] }",
        ),
        ("b/.connor.jsonc", VALID),
    ]);
    let out = connor(&["spec", "migrate", "--root", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0));
    assert!(
        stdout(&out).ends_with("3 component(s) migrated; run `connor check`\n"),
        "{}",
        stdout(&out)
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("a/.connor.md")).unwrap(),
        "# A\n\na\n\n```connor\ncomponent a\npurpose \"a\"\nuses b\n```\n"
    );
    assert!(
        !std::fs::read_to_string(dir.join("a/.connor.jsonc"))
            .unwrap()
            .contains("declaredDeps")
    );
    let again = connor(&["spec", "migrate", "--root", dir.to_str().unwrap()]);
    assert!(
        stdout(&again).starts_with("0 component(s) migrated"),
        "{}",
        stdout(&again)
    );
}

#[test]
fn init_bootstraps_repo_and_check_passes() {
    let dir = fixture(&[
        (
            "a/Cargo.toml",
            "[package]\nname = \"a\"\ndescription = \"Crate a\"\n",
        ),
        ("web/package.json", "{ \"description\": \"The web app\" }"),
        ("tool/package.json", "{}"),
        ("AGENTS.md", "# keep me\n"),
    ]);
    let root = dir.to_str().unwrap();
    let out = connor(&["init", "--root", root]);
    assert_eq!(out.status.code(), Some(0));
    let text = stdout(&out);
    assert!(
        text.starts_with(
            "created .connor.jsonc\ncreated .connor.md\ncreated a/.connor.jsonc\ncreated a/.connor.md\n\
             created tool/.connor.jsonc\ncreated tool/.connor.md\ncreated web/.connor.jsonc\ncreated web/.connor.md\n\
             added .connor-state/ to .gitignore\nadded .connor-cache/ to .gitignore\n\
             added .connor/settings.local.jsonc to .gitignore\n\
             8 file(s) created; run `connor check`\nnext steps:\n"
        ),
        "{text}"
    );
    assert!(
        text.contains("  - replace the placeholder `purpose` in tool/.connor.md\n"),
        "{text}"
    );
    assert!(
        text.ends_with("to run `connor check` before each push: connor hooks install\n"),
        "{text}"
    );
    let contract = std::fs::read_to_string(dir.join("a/.connor.md")).unwrap();
    assert!(
        contract
            .starts_with("# a\n\nCrate a\n\n```connor\ncomponent a\npurpose \"Crate a\"\n```\n")
    );
    assert_eq!(contract.matches("```connor").count(), 1);
    assert!(contract.contains("```mermaid"));
    assert!(contract.contains("a/Cargo.toml"));
    // The summary lives in the spec `purpose`; `.connor.jsonc` gets no `oneLiner`.
    assert!(
        !std::fs::read_to_string(dir.join("web/.connor.jsonc"))
            .unwrap()
            .contains("oneLiner")
    );
    assert!(
        std::fs::read_to_string(dir.join("web/.connor.md"))
            .unwrap()
            .contains("purpose \"The web app\"")
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("AGENTS.md")).unwrap(),
        "# keep me\n"
    );
    let check = connor(&["check", "--root", root]);
    assert_eq!(check.status.code(), Some(0), "{}", stdout(&check));
    assert_eq!(stdout(&check), "ok: 4 components, no findings\n");
    let again = connor(&["init", "--root", root]);
    assert_eq!(stdout(&again), "0 file(s) created; run `connor check`\n");
    assert_eq!(
        std::fs::read_to_string(dir.join(".gitignore")).unwrap(),
        ".connor-state/\n.connor-cache/\n.connor/settings.local.jsonc\n"
    );
}

#[test]
fn init_auto_without_a_key_fails_before_writing() {
    let dir = fixture(&[("b/package.json", "{}")]);
    // An empty home folder: no settings file picks another provider.
    let home = fixture(&[]);
    let root = dir.to_str().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_connor"))
        .env("HOME", AsRef::<std::path::Path>::as_ref(&home))
        .env_remove("CONNOR_PROVIDER")
        .env_remove("CONNOR_MODEL")
        .env_remove("CONNOR_REPLAY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        .test_home(&dir)
        .args(["init", "--auto", "--root", root])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("ANTHROPIC_API_KEY"), "{err}");
    assert!(!dir.join(".connor.jsonc").exists());
    assert!(!dir.join("b/.connor.jsonc").exists());
    let out = connor(&["init", "--provider", "openai", "--root", root]);
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("need `--auto`"), "{err}");
    let out = connor(&["init", "--component", "b", "--root", root]);
    assert_eq!(out.status.code(), Some(0));
    assert!(dir.join("b/.connor.md").exists());
    assert!(!dir.join(".connor.md").exists());
    let out = connor(&["init", "--max-rounds", "1", "--root", root]);
    assert_eq!(out.status.code(), Some(2));
    assert!(!dir.join(".connor.jsonc").exists());
}

#[test]
fn init_dry_run_writes_nothing() {
    let dir = fixture(&[("b/package.json", "{}")]);
    let out = connor(&["init", "--dry-run", "--root", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        stdout(&out),
        "would create .connor.jsonc\nwould create .connor.md\nwould create b/.connor.jsonc\n\
         would create b/.connor.md\nwould create AGENTS.md\n\
         would add .connor-state/ to .gitignore\nwould add .connor-cache/ to .gitignore\n\
         would add .connor/settings.local.jsonc to .gitignore\n\
         5 file(s) to create (dry run, nothing written)\n"
    );
    assert!(!dir.join(".connor.jsonc").exists());
    assert!(!dir.join("AGENTS.md").exists());
    assert!(!dir.join(".gitignore").exists());
    assert!(!dir.join("b/.connor.jsonc").exists());
}

const STALE_SPEC: &str = "# A\n\nNotes stay.\n\n```connor\n# a\ncomponent a\n\n# deps\nuses b\nallow C0004 b reason \"later\"  # temp\n# end\n```\n";

const BAD_SPEC: &str = "```connor\ncomponent bad\nuses b\nflwo f\n```\n";

/// `a` declares `b` and allows a C0004 on `b` with no code: C0005 and C0007.
/// `web` has a manifest and no metadata: C0001. `bad` has a broken spec: C0008.
fn fixable() -> connor_backend::scope::TestRepo {
    fixture(&[
        (".connor.jsonc", VALID),
        ("a/.connor.jsonc", VALID),
        ("a/.connor.md", STALE_SPEC),
        ("b/.connor.jsonc", VALID),
        ("web/package.json", "{}"),
        ("bad/.connor.jsonc", VALID),
        ("bad/.connor.md", BAD_SPEC),
    ])
}

#[test]
fn check_fix_applies_mechanical_fixes_and_is_idempotent() {
    let dir = fixable();
    let root = dir.to_str().unwrap();
    let out = connor(&["check", "--fix", "--root", root]);
    assert_eq!(out.status.code(), Some(1));
    let text = stdout(&out);
    assert!(
        text.starts_with(
            "fixed[C0005]: a/.connor.md: removed `b` from `uses`\n\
             fixed[C0007]: a/.connor.md: removed `allow C0004 b`\n\
             fixed[C0001]: web/.connor.jsonc: created draft `web/.connor.jsonc`, `web/.connor.md`\n\
             fixed 3 (C0001: 1, C0005: 1, C0007: 1)\n\
             todo: replace the placeholder `purpose` in `web/.connor.md`\n\n\
             error[C0008]: unknown keyword `flwo`"
        ),
        "{text}"
    );
    assert!(text.ends_with("needs a human: 1 (C0008: 1)\n"), "{text}");
    assert_eq!(
        std::fs::read_to_string(dir.join("a/.connor.md")).unwrap(),
        "# A\n\nNotes stay.\n\n```connor\n# a\ncomponent a\n\n# deps\n# end\n```\n"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("bad/.connor.md")).unwrap(),
        BAD_SPEC
    );
    assert!(dir.join("web/.connor.md").is_file());
    assert!(!dir.join("AGENTS.md").exists());
    let again = connor(&["check", "--fix", "--root", root]);
    assert_eq!(again.status.code(), Some(1));
    assert!(
        stdout(&again).starts_with("fixed 0\n\n"),
        "{}",
        stdout(&again)
    );
}

#[test]
fn check_fix_dry_run_prints_a_diff_and_writes_nothing() {
    let dir = fixable();
    let root = dir.to_str().unwrap();
    let out = connor(&["check", "--fix", "--dry-run", "--root", root]);
    assert_eq!(out.status.code(), Some(1));
    let text = stdout(&out);
    assert!(
        text.starts_with("--- a/a/.connor.md\n+++ b/a/.connor.md\n@@ "),
        "{text}"
    );
    assert!(
        text.contains("\n-uses b\n-allow C0004 b reason \"later\"  # temp\n"),
        "{text}"
    );
    assert!(
        text.contains("--- /dev/null\n+++ b/web/.connor.jsonc\n"),
        "{text}"
    );
    assert!(
        text.contains("would fix 3 (C0001: 1, C0005: 1, C0007: 1) (dry run, nothing written)\n"),
        "{text}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("a/.connor.md")).unwrap(),
        STALE_SPEC
    );
    assert!(!dir.join("web/.connor.jsonc").exists());
}

#[test]
fn check_fix_json_lists_fixed() {
    let dir = fixable();
    let root = dir.to_str().unwrap();
    let out = connor(&["check", "--fix", "--format", "json", "--root", root]);
    assert_eq!(out.status.code(), Some(1));
    let value: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(
        value["fixed"][0],
        serde_json::json!({
            "code": "C0005",
            "file": "a/.connor.md",
            "change": "removed `b` from `uses`"
        })
    );
    assert_eq!(value["fixed"].as_array().unwrap().len(), 3);
    assert_eq!(value["diagnostics"][0]["code"], "C0008");
    assert_eq!(value["stoppedAtStage"], serde_json::Value::Null);
}

#[test]
fn fix_flags_need_fix() {
    let dir = fixable();
    for flag in ["--fix-uses", "--dry-run"] {
        let out = connor(&["check", flag, "--root", dir.to_str().unwrap()]);
        assert_eq!(out.status.code(), Some(2), "{flag}");
    }
    assert_eq!(
        std::fs::read_to_string(dir.join("a/.connor.md")).unwrap(),
        STALE_SPEC
    );
}

#[test]
fn api_diff_without_baseline_exits_2() {
    let dir = fixture(&[(".connor.jsonc", VALID)]);
    let out = connor(&["api", "diff", "--root", dir.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(err.contains("no connor-api.json"), "{err}");
}

#[test]
fn api_snapshot_then_diff_json() {
    let rust_analyzer = Command::new("rust-analyzer").arg("--version").output();
    if !rust_analyzer.is_ok_and(|o| o.status.success()) {
        // Skipped: rust-analyzer is not installed.
        return;
    }
    let dir = fixture(&[
        (".connor.jsonc", VALID),
        (
            "Cargo.toml",
            "[package]\nname = \"x\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\npath = \"src/lib.rs\"\n",
        ),
        ("src/lib.rs", "pub fn run(n: u8) {}\n\nfn private() {}\n"),
    ]);
    let root = dir.to_str().unwrap();
    let out = connor(&["api", "snapshot", "--root", root]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        stdout(&out),
        "wrote connor-api.json: 1 public item(s) in 1 component(s)\n"
    );
    let out = connor(&["api", "diff", "--root", root]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(stdout(&out), "public API matches connor-api.json\n");

    std::fs::write(dir.join("src/lib.rs"), "pub fn run(n: u16) {}\n").unwrap();
    let out = connor(&["api", "diff", "--format", "json", "--root", root]);
    assert_eq!(out.status.code(), Some(1));
    let value: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(
        value["components"][0]["changed"][0],
        serde_json::json!({
            "path": "x",
            "kind": "Function",
            "name": "run",
            "before": "pub fn run(n: u8)",
            "after": "pub fn run(n: u16)"
        })
    );
    assert_eq!(value["components"][0]["bump"], "major");
    let out = connor(&["api", "diff", "--root", root]);
    assert!(stdout(&out).starts_with(".: major: 0 added, 0 removed, 1 changed\n"));
    let out = connor(&["check", "--root", root]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stdout(&out).starts_with("error[C0013]: breaking change (major) to the public API of `.`")
    );
}

#[test]
fn trace_import_prints_runtime_edges() {
    let trace = [
        r#"{"fields":{"message":"new"},"target":"a","filename":"a/src/lib.rs","line_number":1,"span":{"name":"handle"},"spans":[]}"#,
        r#"{"fields":{"message":"new"},"target":"b","filename":"b/src/lib.rs","line_number":1,"span":{"name":"store"},"spans":[{"name":"handle"}]}"#,
        r#"{"fields":{"message":"saved"},"target":"b","filename":"b/src/lib.rs","line_number":2,"span":{"name":"store"},"spans":[{"name":"handle"},{"name":"store"}]}"#,
        r#"{"fields":{"message":"poll"},"target":"hyper","filename":"/x/hyper/lib.rs","span":{"name":"handle"},"spans":[{"name":"handle"}]}"#,
    ]
    .join("\n");
    let dir = fixture(&[
        (".connor.jsonc", VALID),
        ("a/.connor.jsonc", VALID),
        ("a/src/lib.rs", ""),
        ("b/.connor.jsonc", VALID),
        ("b/src/lib.rs", ""),
        ("trace.jsonl", &trace),
    ]);
    let root = dir.to_str().unwrap();
    let file = dir.join("trace.jsonl");
    let file = file.to_str().unwrap();
    let out = connor(&["trace", "import", file, "--root", root]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        stdout(&out),
        "FROM  TO  COUNT  EXAMPLES\n\
         a     b       1  store\n\
         1 runtime edge(s) from 4 record(s); 1 unmapped, 0 skipped\n"
    );
    let out = connor(&["trace", "import", file, "--root", root, "--format", "json"]);
    assert_eq!(out.status.code(), Some(0));
    let json: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "edges": [{ "from": "a", "to": "b", "count": 1, "examples": ["store"] }],
            "unmapped": 1,
            "records": 4,
            "skipped": 0
        })
    );
    let out = connor(&["trace", "import", "missing.jsonl", "--root", root]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn relative_root_indexes_from_another_directory() {
    let rust_analyzer = Command::new("rust-analyzer").arg("--version").output();
    if !rust_analyzer.is_ok_and(|o| o.status.success()) {
        // Skipped: rust-analyzer is not installed.
        return;
    }
    let dir = fixture(&[
        (".connor.jsonc", VALID),
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"2\"\n",
        ),
        ("a/.connor.jsonc", VALID),
        ("a/.connor.md", "```connor\ncomponent a\nuses b\n```\n"),
        (
            "a/Cargo.toml",
            "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nb = { path = \"../b\" }\n",
        ),
        ("a/src/lib.rs", "pub fn run() -> u8 {\n    b::hello()\n}\n"),
        ("b/.connor.jsonc", VALID),
        (
            "b/Cargo.toml",
            "[package]\nname = \"b\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        ("b/src/lib.rs", "pub fn hello() -> u8 {\n    1\n}\n"),
    ]);
    let parent = dir.parent().unwrap();
    let relative = dir.file_name().unwrap().to_str().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_connor"))
        .args(["check", "--all", "--root", relative])
        .current_dir(parent)
        .output()
        .unwrap();
    let err = String::from_utf8(out.stderr.clone()).unwrap();
    assert_eq!(out.status.code(), Some(0), "{}{err}", stdout(&out));
    assert_eq!(stdout(&out), "ok: 3 components, no findings\n");
}

/// The root allows the C0001 of `vendor` until 2027-01-31.
fn allow_until() -> connor_backend::scope::TestRepo {
    fixture(&[
        (".connor.jsonc", VALID),
        (
            ".connor.md",
            "```connor\ncomponent .\nallow C0001 vendor reason \"vendored\" until 2027-01-31 issue #9\n```\n",
        ),
        ("vendor/Cargo.toml", ""),
    ])
}

#[test]
fn an_allow_expires_after_its_until_day() {
    let dir = allow_until();
    let root = dir.to_str().unwrap();
    let last_day = connor(&["check", "--root", root, "--today", "2027-01-31"]);
    assert_eq!(last_day.status.code(), Some(0), "{}", stdout(&last_day));
    let run = || connor(&["check", "--all", "--root", root, "--today", "2027-02-01"]);
    let after = run();
    assert_eq!(after.status.code(), Some(1));
    let text = stdout(&after);
    assert!(
        text.contains("error[C0001]: folder `vendor`")
            && text.contains(
                "warning[C0025]: `allow` for `C0001` `vendor` expired on 2027-01-31 (issue #9)"
            ),
        "{text}"
    );
    assert_eq!(stdout(&run()), text, "same date, same output");
    let bad = connor(&["check", "--root", root, "--today", "2027-02-30"]);
    assert_eq!(bad.status.code(), Some(2));
}

#[test]
fn verbose_lists_allows_that_end_soon() {
    let dir = allow_until();
    let root = dir.to_str().unwrap();
    let soon = connor(&["check", "-v", "--root", root, "--today", "2027-01-15"]);
    assert!(
        stdout(&soon).contains(
            "allows that end within 30 days:\n  C0001 . `vendor` until 2027-01-31 (.connor.md:3)\n"
        ),
        "{}",
        stdout(&soon)
    );
    let later = connor(&["check", "-v", "--root", root, "--today", "2026-11-01"]);
    assert!(
        !stdout(&later).contains("allows that end"),
        "{}",
        stdout(&later)
    );
}

/// `connor` with a temp home and a `PATH` without `scip-typescript` (no terminal, so it
/// cannot ask).
fn without_scip_typescript(home: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_connor"))
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env_remove("CONNOR_FETCH_TOOLS")
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn tools_list_names_each_pinned_indexer_and_install_fetches_only_what_is_needed() {
    let home = fixture(&[]);
    let list = without_scip_typescript(&home, &["tools", "list"]);
    assert_eq!(list.status.code(), Some(0), "{list:?}");
    let text = String::from_utf8_lossy(&list.stdout);
    let rows: Vec<&str> = text.lines().collect();
    assert_eq!(rows.len(), 6, "{text}");
    for (row, (language, tool)) in rows.iter().zip([
        ("rust", "rust-analyzer"),
        ("typescript", "scip-typescript"),
        ("python", "scip-python"),
        ("go", "scip-go"),
        ("adapter", "claude-agent-acp"),
        ("adapter", "codex-acp"),
    ]) {
        let words: Vec<&str> = row.split_whitespace().collect();
        assert_eq!(words[..2], [language, tool], "{row}");
        assert!(
            row.ends_with("not fetched") || row.ends_with("no build for this machine"),
            "{row}"
        );
    }
    // A repo with no code to index needs nothing: no download, nothing written.
    let dir = fixture(&[("README.md", "hi\n")]);
    let install = without_scip_typescript(
        &home,
        &["tools", "install", "--root", dir.to_str().unwrap()],
    );
    assert_eq!(install.status.code(), Some(0), "{install:?}");
    assert!(
        String::from_utf8_lossy(&install.stdout).starts_with("nothing to fetch"),
        "{install:?}"
    );
    assert!(!home.join(".connor/tools").exists());
}

/// A TypeScript project `web` with `node_modules` but no `scip-typescript`, and a folder `lib`.
const TS_REPO: &[(&str, &str)] = &[
    ("web/package.json", "{ \"description\": \"The web app\" }"),
    ("web/tsconfig.json", "{}"),
    ("web/node_modules/.keep", ""),
    ("web/src/a.ts", "export const a = 1;\n"),
    ("lib/package.json", "{}"),
];

#[test]
fn a_missing_ts_indexer_never_fails_init_or_check() {
    let dir = fixture(TS_REPO);
    let home = fixture(&[]);
    let root = dir.to_str().unwrap();
    let init = without_scip_typescript(&home, &["init", "--root", root]);
    assert_eq!(init.status.code(), Some(0), "{init:?}");
    let warning = String::from_utf8_lossy(&init.stderr).to_string();
    assert!(warning.contains("incomplete: web/src/a.ts: no indexed definitions"));
    assert_eq!(
        &warning[warning.find("warning: scip-typescript").unwrap()..],
        "warning: scip-typescript not found for web; its components are not indexed: web\n\
         \x20 install one of:\n\
         \x20   npm install -g @sourcegraph/scip-typescript\n\
         \x20   cd web && npm install --save-dev @sourcegraph/scip-typescript\n\
         \x20 or let Connor fetch a pinned copy:   connor init --fetch-tools\n\
         \x20 or skip TypeScript indexing:         connor init --skip-index typescript\n\
         \x20 until then the dependency, flow and expose rules of these components are unverified, not passing\n"
    );

    // A declared use the missing index cannot show is unverified, not C0005.
    std::fs::write(
        dir.join("web/.connor.md"),
        "# web\n\n```connor\ncomponent web\npurpose \"The web app\"\nuses lib\n```\n",
    )
    .unwrap();
    let check = without_scip_typescript(&home, &["check", "--all", "--root", root]);
    assert_eq!(check.status.code(), Some(2), "{check:?}");
    let text = stdout(&check);
    assert!(
        text.starts_with("unverified: 3 components, no findings; some code was not indexed"),
        "{text}"
    );
    assert!(!text.contains("C0005"), "{text}");
    let json = without_scip_typescript(&home, &["check", "--format", "json", "--root", root]);
    assert_eq!(json.status.code(), Some(2));
    let value: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(value["notIndexed"][0]["components"][0], "web");
    let uses = value["claims"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["component"] == "web" && c["kind"] == "uses")
        .unwrap();
    assert_eq!(uses["verdict"]["state"], "unchecked", "{uses}");
    // No terminal and no `--fetch-tools`: nothing was downloaded or remembered.
    assert!(!home.join(".connor/tools").exists());
}

#[test]
fn skip_index_asks_nothing_and_never_passes() {
    let dir = fixture(TS_REPO);
    let home = fixture(&[]);
    let root = dir.to_str().unwrap();
    let init = without_scip_typescript(
        &home,
        &["init", "--skip-index", "typescript", "--root", root],
    );
    assert_eq!(init.status.code(), Some(0), "{init:?}");
    let report = String::from_utf8_lossy(&init.stderr);
    assert!(report.contains("incomplete: web/src/a.ts: no indexed definitions"));
    assert_eq!(
        &report[report.find("note: TypeScript").unwrap()..],
        "note: TypeScript indexing skipped (`--skip-index typescript`); not indexed: web (their rules are unverified)\n"
    );
    let check = without_scip_typescript(
        &home,
        &["check", "--skip-index", "typescript", "--root", root],
    );
    assert_eq!(
        check.status.code(),
        Some(2),
        "a skipped index is never a pass: {check:?}"
    );
    assert!(
        stdout(&check).starts_with("unverified: "),
        "{}",
        stdout(&check)
    );
    // The user-level setting does the same; a repo file cannot.
    std::fs::create_dir_all(home.join(".connor")).unwrap();
    std::fs::write(
        home.join(".connor/settings.jsonc"),
        "{ \"index\": { \"skip\": \"typescript\" } }",
    )
    .unwrap();
    let setting = without_scip_typescript(&home, &["check", "--root", root]);
    assert!(
        String::from_utf8_lossy(&setting.stderr).starts_with("note: TypeScript indexing skipped")
    );
    let bad = without_scip_typescript(&home, &["check", "--skip-index", "java", "--root", root]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("invalid value 'java'"));
    assert!(!home.join(".connor/tools").exists());
}

/// A Python project `svc` and a Go module `gosvc`, run where neither indexer is installed.
const PY_GO_REPO: &[(&str, &str)] = &[
    (
        "svc/pyproject.toml",
        "[project]\nname = \"svc\"\ndescription = \"The service\"\n",
    ),
    ("svc/app.py", "def handler():\n    return 1\n"),
    ("gosvc/go.mod", "module example.com/gosvc\n\ngo 1.22\n"),
    ("gosvc/main.go", "package main\n\nfunc main() {}\n"),
];

#[test]
fn missing_python_and_go_indexers_never_fail_init_or_check() {
    let dir = fixture(PY_GO_REPO);
    let home = fixture(&[]);
    let root = dir.to_str().unwrap();
    let init = without_scip_typescript(&home, &["init", "--root", root]);
    assert_eq!(init.status.code(), Some(0), "{init:?}");
    // Upstream builds no Intel macOS scip-go, so Connor cannot fetch one there.
    let go_fetch = if connor_backend::scip::SCIP_GO.asset().is_some() {
        "  or let Connor fetch a pinned copy:   connor init --fetch-tools\n"
    } else {
        ""
    };
    let report = String::from_utf8_lossy(&init.stderr);
    assert!(report.contains("incomplete: svc/app.py: no indexed definitions"));
    assert!(report.contains("incomplete: gosvc/main.go: no indexed definitions"));
    assert_eq!(
        &report[report.find("warning: scip-python").unwrap()..],
        format!(
            "warning: scip-python not found for svc; its components are not indexed: svc\n\
             \x20 install:\n\
             \x20   npm install -g @sourcegraph/scip-python\n\
             \x20 or let Connor fetch a pinned copy:   connor init --fetch-tools\n\
             \x20 or skip Python indexing:             connor init --skip-index python\n\
             \x20 until then the dependency, flow and expose rules of these components are unverified, not passing\n\
             warning: scip-go not found for gosvc; its components are not indexed: gosvc\n\
             \x20 install:\n\
             \x20   go install github.com/sourcegraph/scip-go/cmd/scip-go@latest\n\
             {go_fetch}\
             \x20 or skip Go indexing:                 connor init --skip-index go\n\
             \x20 until then the dependency, flow and expose rules of these components are unverified, not passing\n"
        )
    );
    // `connor init` made both components, the Python one with its description.
    let spec = std::fs::read_to_string(dir.join("svc/.connor.md")).unwrap();
    assert!(spec.contains("The service"), "{spec}");
    assert!(dir.join("gosvc/.connor.jsonc").is_file());

    let check = without_scip_typescript(&home, &["check", "--format", "json", "--root", root]);
    assert_eq!(check.status.code(), Some(2), "{check:?}");
    let value: serde_json::Value = serde_json::from_slice(&check.stdout).unwrap();
    let missing: Vec<&str> = value["notIndexed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["components"][0].as_str().unwrap())
        .collect();
    assert_eq!(missing, ["svc", "gosvc"]);

    let skipped = without_scip_typescript(
        &home,
        &[
            "check",
            "--skip-index",
            "python",
            "--skip-index",
            "go",
            "--root",
            root,
        ],
    );
    assert_eq!(skipped.status.code(), Some(2), "never a pass: {skipped:?}");
    assert_eq!(
        String::from_utf8_lossy(&skipped.stderr),
        "note: Python indexing skipped (`--skip-index python`); not indexed: svc (their rules are unverified)\n\
         note: Go indexing skipped (`--skip-index go`); not indexed: gosvc (their rules are unverified)\n"
    );
}

#[test]
fn context_prints_a_component_pack_and_refuses_bad_folders() {
    let dir = fixture(&[
        (".connor.jsonc", VALID),
        ("a/.connor.jsonc", VALID),
        ("a/.connor.md", "# a\n\n```connor\ncomponent a\n```\n"),
    ]);
    let root = dir.display().to_string();
    let ok = connor(&["context", "a", "--root", root.as_str()]);
    assert!(ok.status.success(), "{ok:?}");
    let text = String::from_utf8_lossy(&ok.stdout);
    assert!(text.contains("SCOPE CONTEXT PACK for `a`"), "{text}");
    for bad in ["missing", "../outside", "/etc"] {
        let out = connor(&["context", bad, "--root", root.as_str()]);
        assert_eq!(out.status.code(), Some(2), "{bad}: {out:?}");
        assert!(!out.status.success());
    }
}
