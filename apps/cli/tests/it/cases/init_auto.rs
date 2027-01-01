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

/// One model answer per ask, in order: the components each ask names. A run with more than
/// one ask at a time takes the answers in any order, so such tests set `--workers 1`.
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

#[test]
fn new_fills_only_the_new_component_and_keeps_the_filled_prose() {
    let dir = fixture(&[("a/package.json", "{}")]);
    let first = auto(&dir, &script(&dir, &[&["a"], &["."]]));
    assert!(first.status.success(), "{first:?}");
    let filled = std::fs::read_to_string(dir.join("a/.connor.md")).unwrap();
    std::fs::create_dir_all(dir.join("b")).unwrap();
    std::fs::write(dir.join("b/package.json"), "{}").unwrap();
    // One answer only: an ask for another component would fail.
    let path = script(&dir, &[&["b"]]);
    let run = |path: &Path| {
        let path = path.to_str().unwrap();
        connor(
            &dir,
            &[
                "init",
                "--auto",
                "--new",
                "--workers",
                "2",
                "--scripted",
                path,
            ],
        )
    };
    let second = run(&path);
    assert!(second.status.success(), "{second:?}");
    assert!(String::from_utf8_lossy(&second.stdout).contains("1 new component(s)"));
    let read = |file: &str| std::fs::read_to_string(dir.join(file)).unwrap();
    assert!(read("b/.connor.md").contains("b does its work."));
    assert_eq!(read("a/.connor.md"), filled);
    let third = run(&path);
    assert!(String::from_utf8_lossy(&third.stdout).contains("0 new component(s)"));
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

#[test]
fn refresh_maps_entry_paths_and_named_tests_to_claims() {
    let dir = fixture(&[
        (
            ".connor.jsonc",
            r#"{"title":"Workspace","oneLiner":"Health checks"}"#,
        ),
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"a\"]\nresolver = \"2\"\n",
        ),
        (
            "a/Cargo.toml",
            "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        (
            "a/.connor.jsonc",
            r#"{"title":"Health","oneLiner":"Health endpoint"}"#,
        ),
        (
            "a/.connor.md",
            "```connor\ncomponent a\nentry a.health\nflow health\n  a.health -> a.inner\nholds \"Returns true\"\n  by a.tests::healthy\n```\n",
        ),
        (
            "a/src/lib.rs",
            r#"pub fn health() -> bool { inner() }
fn inner() -> bool { true }
pub struct Router;
impl Router {
    fn route(self, _: &str, _: fn() -> bool) -> Self { self }
}
fn get(handler: fn() -> bool) -> fn() -> bool { handler }
pub fn build() -> Router { Router.route("/health", get(health)) }
#[cfg(test)]
mod tests {
    #[test]
    fn healthy() { assert!(super::health()); }
}
"#,
        ),
    ]);
    let result = connor(&dir, &["init", "--refresh"]);
    assert!(result.status.success(), "{}", text(&result));
    let doc = std::fs::read_to_string(dir.join("a/.connor.md")).unwrap();
    for expected in [
        "GET /health -> health",
        "Declared entry a.health",
        "a.health -> a.inner [proven] | a/src/lib.rs:1",
        "Returns true [example] by a.tests::healthy",
    ] {
        assert!(doc.contains(expected), "{expected}\n{doc}");
    }
    let again = connor(&dir, &["init", "--strict", "--dry-run"]);
    assert!(again.status.success(), "{}", text(&again));
}

#[test]
fn strict_init_reports_unindexed_modules_and_records_their_hashes() {
    let files = [
        ("index.mjs", "export const a = 1;"),
        ("test/example.cjs", "exports.b = 2;"),
        ("src/index.mts", "export const c = 3;"),
        ("src/example.cts", "export const d = 4;"),
    ];
    let dir = fixture(&files);
    let result = connor(&dir, &["init", "--strict"]);
    let report = text(&result);
    assert!(!result.status.success(), "{report}");
    for (file, _) in files {
        let owner = if file.starts_with("src/") { "src" } else { "." };
        let contract = std::fs::read_to_string(dir.join(owner).join(".connor.md")).unwrap();
        assert!(
            report.contains(&format!("{file}: no indexed definitions")),
            "{report}"
        );
        assert!(
            contract.contains(&format!("{file} (1 lines) sha256")),
            "{contract}"
        );
    }
}

#[test]
fn refresh_preserves_owner_notes_and_detects_drift() {
    let dir = fixture(&[
        ("a/package.json", "{}"),
        ("a/b/package.json", "{}"),
        ("a/b/README.md", "first"),
        ("a/c/package.json", "{}"),
    ]);
    let run = |flags: &[&str]| connor(&dir, &[&["init", "--strict"][..], flags].concat());
    let first = run(&[]);
    assert!(first.status.success(), "{}", text(&first));
    let original = specs(&dir);
    assert!(run(&[]).status.success());
    assert_eq!(original, specs(&dir));
    let path = dir.join("a/b/.connor.md");
    let before = format!("Owner notes\n{}", std::fs::read_to_string(&path).unwrap());
    std::fs::write(&path, &before).unwrap();
    std::fs::write(dir.join("a/b/README.md"), "changed").unwrap();
    assert!(!run(&[]).status.success());
    let sibling = dir.join("a/c/.connor.md");
    let sibling_before = std::fs::read(&sibling).unwrap();
    let preview = run(&["--component", "a/b", "--refresh", "--dry-run"]);
    assert!(text(&preview).contains("README.md"));
    assert_eq!(before, std::fs::read_to_string(&path).unwrap());
    assert!(run(&["--component", "a/b", "--refresh"]).status.success());
    assert_eq!(std::fs::read(&sibling).unwrap(), sibling_before);
    assert!(run(&["--dry-run"]).status.success());
    let after = std::fs::read_to_string(&path).unwrap();
    assert!(after.starts_with("Owner notes"));
    assert_ne!(before, after);
    let edited = after.replace("flowchart LR", "flowchart TD");
    std::fs::write(&path, &edited).unwrap();
    assert!(!run(&["--refresh"]).status.success());
    assert_eq!(edited, std::fs::read_to_string(&path).unwrap());
}

/// A gap that has nothing to do with the child's contract does not leave the parent stale.
#[test]
fn a_component_refresh_updates_its_parent_also_with_gaps() {
    let dir = fixture(&[
        ("a/package.json", "{}"),
        ("a/b/package.json", "{}"),
        ("a/b/README.md", "first"),
        ("a/b/index.mjs", "export const a = 1;"),
    ]);
    let first = connor(&dir, &["init"]);
    assert!(first.status.success(), "{}", text(&first));
    let parent = || std::fs::read_to_string(dir.join("a/.connor.md")).unwrap();
    let before = parent();
    std::fs::write(dir.join("a/b/README.md"), "changed").unwrap();
    let refreshed = connor(&dir, &["init", "--component", "a/b", "--refresh"]);
    let report = text(&refreshed);
    assert!(
        report.contains("index.mjs: no indexed definitions"),
        "{report}"
    );
    let after = parent();
    assert_ne!(before, after, "{report}");
    let digest = |doc: &str| {
        let line = doc
            .lines()
            .find(|l| l.starts_with("Child evidence for a/b"));
        line.unwrap().rsplit(' ').next().unwrap().to_string()
    };
    let child = std::fs::read_to_string(dir.join("a/b/.connor.md")).unwrap();
    assert!(child.contains(&format!("<!-- connor:evidence {} -->", digest(&after))));

    // A parent that cannot be updated is named.
    std::fs::write(
        dir.join("a/.connor.md"),
        after.replace("Child evidence for a/b", "Child evidence for x"),
    )
    .unwrap();
    std::fs::write(dir.join("a/b/README.md"), "again").unwrap();
    let report = text(&connor(&dir, &["init", "--component", "a/b", "--refresh"]));
    assert!(
        report.contains("a/.connor.md: cannot update child evidence safely"),
        "{report}"
    );
}

#[test]
fn rejected_draft_does_not_stop_the_next_batch() {
    let dir = fixture(&[("a/package.json", "{}"), ("b/package.json", "{}")]);
    let path = script(&dir, &[&["a", "b"], &["."]]);
    let turns: Vec<Value> = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let turn =
        |v: Value| json!({"content":[{"type":"text","text":v.to_string()}],"stop":"end_turn"});
    let range = |f: &str| {
        turn(
            json!({"range":format!("{f}/package.json:1-1"),"facts":"Empty manifest","uncertainty":"No source"}),
        )
    };
    std::fs::write(
        &path,
        json!([
            range("a"),
            range("b"),
            turns[0],
            turn(json!({"issues":["child problem"]})),
            turns[1],
            turn(json!({"issues":["root problem"]}))
        ])
        .to_string(),
    )
    .unwrap();
    let result = connor(
        &dir,
        &[
            "init",
            "--auto",
            "--strict",
            "--workers",
            "1",
            "--refresh",
            "--max-rounds",
            "0",
            "--scripted",
            path.to_str().unwrap(),
        ],
    );
    assert!(!result.status.success());
    let report = text(&result);
    assert!(
        report.contains("child problem") && report.contains("root problem"),
        "{report}"
    );
    let before = specs(&dir);
    let pass = turn(json!({"issues":[]}));
    for reviews in [
        [turn(json!({"issues":["child problem"]})), pass.clone()],
        [pass, turn(json!({"issues":["root problem"]}))],
    ] {
        std::fs::write(
            &path,
            json!([turns[0], reviews[0], turns[1], reviews[1]]).to_string(),
        )
        .unwrap();
        let retry = connor(
            &dir,
            &[
                "init",
                "--auto",
                "--strict",
                "--workers",
                "1",
                "--refresh",
                "--max-rounds",
                "0",
                "--scripted",
                path.to_str().unwrap(),
            ],
        );
        assert!(text(&retry).contains("problem"), "{}", text(&retry));
        assert_eq!(before, specs(&dir));
    }
}

#[test]
fn strict_auto_resumes_ranges_after_budget_stop() {
    let dir = fixture(&[("a/package.json", "{}"), ("b/package.json", "{}")]);
    let path = script(&dir, &[&["a", "b"], &["."]]);
    let turns: Vec<Value> = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let turn =
        |v: Value| json!({"content":[{"type":"text","text":v.to_string()}],"stop":"end_turn"});
    let range = |f: &str| {
        turn(
            json!({"range":format!("{f}/package.json:1-1"),"facts":"Empty manifest","uncertainty":"No source"}),
        )
    };
    let review = turn(json!({"issues":[]}));
    let run = |budget: &str| {
        connor(
            &dir,
            &[
                "init",
                "--auto",
                "--strict",
                "--workers",
                "1",
                "--refresh",
                "--max-calls",
                budget,
                "--scripted",
                path.to_str().unwrap(),
            ],
        )
    };
    std::fs::write(&path, json!([range("a")]).to_string()).unwrap();
    let stopped = run("1");
    assert!(text(&stopped).contains("1 model call; cost unknown; ~"));
    assert!(text(&stopped).contains("rerun connor init --auto"));
    assert!(
        text(&stopped).contains("budget exhausted"),
        "{}",
        text(&stopped)
    );
    std::fs::write(
        &path,
        json!([
            range("b"),
            turns[0],
            review,
            turns[1],
            review,
            turn(json!({"issues":["unsupported final rule"]})),
            turn(json!({"issues":["second rejected contract"]})),
            review
        ])
        .to_string(),
    )
    .unwrap();
    let rejected = run("8");
    assert!(text(&rejected).contains("8 model calls; cost unknown; ~"));
    assert!(text(&rejected).contains("second rejected contract"));
    assert!(!rejected.status.success());
    assert!(
        text(&rejected).contains("unsupported final rule"),
        "{}",
        text(&rejected)
    );
    // The rejected final document has no checkpoint, even though its draft passed.
    assert!(!run("0").status.success());
    std::fs::write(&path, json!([review, review]).to_string()).unwrap();
    let resumed = run("2");
    assert!(resumed.status.success(), "{}", text(&resumed));
    let before = specs(&dir);
    std::fs::write(&path, "[]").unwrap();
    let again = run("0");
    assert!(again.status.success(), "{}", text(&again));
    assert_eq!(before, specs(&dir));

    let preview = |budget: &str| {
        connor(
            &dir,
            &[
                "init",
                "--auto",
                "--strict",
                "--workers",
                "1",
                "--dry-run",
                "--max-calls",
                budget,
                "--scripted",
                path.to_str().unwrap(),
            ],
        )
    };
    assert!(preview("0").status.success());
    let contract = dir.join("a/.connor.md");
    let saved = std::fs::read_to_string(&contract).unwrap();
    std::fs::write(&contract, format!("{saved}\nOwner change\n")).unwrap();
    let edited = specs(&dir);
    let blocked = preview("0");
    assert!(text(&blocked).contains("0 model calls; cost unknown; ~0 input tokens"));
    assert!(!blocked.status.success());
    assert!(
        text(&blocked).contains("budget exhausted"),
        "{}",
        text(&blocked)
    );
    std::fs::write(
        &path,
        json!([turn(json!({"issues":["unsupported claim"]}))]).to_string(),
    )
    .unwrap();
    let rejected = preview("1");
    assert!(
        text(&rejected).contains("budget exhausted"),
        "{}",
        text(&rejected)
    );
    assert!(!rejected.status.success());
    assert!(
        text(&rejected).contains("unsupported claim"),
        "{}",
        text(&rejected)
    );
    // The changed child and its parent need review. Its sibling stays cached.
    std::fs::write(&path, json!([review, review]).to_string()).unwrap();
    assert!(!preview("1").status.success());
    let refreshed = preview("2");
    assert!(refreshed.status.success(), "{}", text(&refreshed));
    assert!(text(&refreshed).contains("2 model calls"));
    assert!(!preview("0").status.success());
    assert_eq!(edited, specs(&dir));
}

#[test]
fn batch_validation_and_partial_cache_hits() {
    let dir = fixture(&[("package.json", "{}"), ("README.md", "Example")]);
    let path = script(&dir, &[]);
    let run = |answer: Value| {
        let turn = json!({"content":[{"type":"text","text":answer.to_string()}],"stop":"end_turn"});
        std::fs::write(&path, json!([turn]).to_string()).unwrap();
        let out = connor(
            &dir,
            &[
                "init",
                "--auto",
                "--strict",
                "--workers",
                "1",
                "--refresh",
                "--max-calls",
                "1",
                "--scripted",
                path.to_str().unwrap(),
            ],
        );
        text(&out)
    };
    let note = |file: &str| json!({"range":format!("{file}:1-1"),"facts":"Example","uncertainty":"Unknown"});
    let readme = note("README.md");
    let package = note("package.json");
    let bad = run(json!({"ranges":[readme,readme]}));
    assert!(
        bad.contains("package.json:1-1: missing or invalid analysis"),
        "{bad}"
    );
    assert!(!bad.contains("README.md:1-1: missing or invalid analysis"));
    // The valid range was saved: only the other one is asked again.
    let rest = run(package.clone());
    assert!(
        rest.contains("budget exhausted") && !rest.contains("invalid analysis"),
        "{rest}"
    );
    // Answers are matched by their range, not by their order.
    std::fs::write(dir.join("README.md"), "Changed").unwrap();
    std::fs::write(dir.join("package.json"), "{ }").unwrap();
    let reversed = run(json!({"ranges":[package,readme]}));
    assert!(
        reversed.contains("budget exhausted") && !reversed.contains("invalid analysis"),
        "{reversed}"
    );
    std::fs::write(dir.join("README.md"), "Updated").unwrap();
    let mixed = run(readme);
    assert!(
        mixed.contains("budget exhausted") && !mixed.contains("invalid analysis"),
        "{mixed}"
    );
}

#[test]
fn exhausted_budget_reports_each_parallel_range() {
    let dir = fixture(&[("package.json", "{}"), ("README.md", "Example")]);
    let path = script(&dir, &[]);
    let out = connor(
        &dir,
        &[
            "init",
            "--auto",
            "--strict",
            "--max-calls",
            "0",
            "--scripted",
            path.to_str().unwrap(),
        ],
    );
    let report = text(&out);
    assert!(!out.status.success());
    for file in ["README.md", "package.json"] {
        assert!(
            report.contains(&format!("{file}:1-1: model call budget exhausted")),
            "{report}"
        );
    }
    assert!(report.contains("0 model calls; cost unknown; ~0 input tokens"));
}

#[test]
fn review_stops_on_missing_evidence_rejection_or_unchanged_repair() {
    let dir = fixture(&[
        ("package.json", "{}"),
        (".connor.jsonc", "{}"),
        (
            ".connor.md",
            "# Owner\n\nKeep this.\n\n```connor\ncomponent .\n```\n",
        ),
    ]);
    let path = script(&dir, &[&["."]]);
    let proposals: Vec<Value> = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let turn =
        |v: Value| json!({"content":[{"type":"text","text":v.to_string()}],"stop":"end_turn"});
    let run = |rounds: &str, turns: Value| {
        std::fs::write(&path, turns.to_string()).unwrap();
        connor(
            &dir,
            &[
                "init",
                "--auto",
                "--strict",
                "--workers",
                "1",
                "--refresh",
                "--max-rounds",
                rounds,
                "--scripted",
                path.to_str().unwrap(),
            ],
        )
    };
    let old = specs(&dir);
    let invalid = run(
        "0",
        json!([turn(
            json!({"range":"missing","facts":"wrong","uncertainty":"unknown"})
        )]),
    );
    assert!(
        text(&invalid).contains("invalid analysis"),
        "{}",
        text(&invalid)
    );
    let rejected = run(
        "0",
        json!([
            turn(
                json!({"range":"package.json:1-1","facts":"Empty manifest","uncertainty":"Unknown"})
            ),
            proposals[0],
            turn(json!({"issues":["package.json:1 unsupported guarantee"]}))
        ]),
    );
    assert!(
        text(&rejected).contains("review failed"),
        "{}",
        text(&rejected)
    );
    assert_eq!(old, specs(&dir));
    // The range was saved before rejection. The next run starts with the draft.
    let conflict = turn(json!({"issues":["package.json:1 conflicts with the stated invariant"]}));
    let stalled = run("3", json!([proposals[0], conflict, proposals[0]]));
    assert!(!stalled.status.success());
    assert!(
        text(&stalled).contains("review repair made no progress"),
        "{}",
        text(&stalled)
    );
    assert_eq!(old, specs(&dir));

    let mut corrected: Value =
        serde_json::from_str(proposals[0]["content"][0]["text"].as_str().unwrap()).unwrap();
    corrected["components"][0]["invariants"] = json!(["The manifest is empty"]);
    let reviewed = run(
        "1",
        json!([
            proposals[0],
            conflict,
            turn(corrected),
            turn(json!({"issues":["package.json:1 still unsupported"]}))
        ]),
    );
    assert!(!reviewed.status.success());
    assert!(
        text(&reviewed).contains("still unsupported"),
        "{}",
        text(&reviewed)
    );
    assert_eq!(old, specs(&dir));
}
