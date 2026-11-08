use std::process::Command;

use super::*;
use crate::llm::{ContentBlock, Message, ModelResponse, Role, ScriptedClient, StopReason, Usage};

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// A git repo with a root component and component `a` (with a `.connor.md` block).
fn repo() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "connor-review-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::fs::write(dir.join(".connor.jsonc"), r#"{ "title": "root" }"#).unwrap();
    std::fs::write(dir.join("a/.connor.jsonc"), r#"{ "title": "a" }"#).unwrap();
    std::fs::write(
        dir.join("a/.connor.md"),
        "# a\n\nProse.\n\n```connor\ncomponent a\npurpose \"the a part\"\n```\n",
    )
    .unwrap();
    std::fs::write(dir.join("a/f.txt"), "one\n").unwrap();
    std::fs::write(dir.join("top.txt"), "top\n").unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "t@t"],
        &["config", "user.name", "t"],
        &["config", "commit.gpgsign", "false"],
        &["add", "-A"],
        &["commit", "-qm", "base"],
    ] {
        git(&dir, args);
    }
    dir.canonicalize().unwrap()
}

fn patch(path: &str, body_bytes: usize) -> String {
    format!(
        "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n+{}\n",
        "x".repeat(body_bytes)
    )
}

fn reply(text: &str) -> ModelResponse {
    ModelResponse {
        message: Message {
            role: Role::Assistant,
            content: vec![ContentBlock::Text {
                text: text.to_string(),
            }],
            raw: None,
        },
        stop: StopReason::EndTurn,
        usage: Usage::default(),
        notices: Vec::new(),
    }
}

fn material(files: &[&str]) -> ReviewMaterial {
    ReviewMaterial {
        label: "branch connor/x vs its base 1234567".into(),
        base: "1234567890".into(),
        files: files.iter().map(|f| (*f).to_string()).collect(),
        diff: patch("a/f.txt", 3),
        skipped: vec![SkippedFile {
            path: "big.bin".into(),
            bytes: 99_999,
            reason: "too large".into(),
        }],
        components: vec!["a".into()],
        check: Vec::new(),
        intents: vec![ComponentIntent {
            component: "a".into(),
            spec: "component a".into(),
        }],
    }
}

#[test]
fn large_files_and_the_total_cap_are_skipped_and_listed() {
    let small = patch("a.rs", 10);
    let huge = patch("huge.rs", MAX_REVIEW_FILE_BYTES + 1);
    let mut diff = format!("{small}{huge}");
    // Fill to just under the total, then one more file that does not fit.
    let mut filler = 0;
    while diff.len() + MAX_REVIEW_FILE_BYTES - huge.len() < MAX_REVIEW_DIFF_BYTES {
        diff.push_str(&patch(
            &format!("fill{filler}.rs"),
            MAX_REVIEW_FILE_BYTES - 200,
        ));
        filler += 1;
    }
    diff.push_str(&patch("last.rs", MAX_REVIEW_FILE_BYTES - 200));
    let patches = ReviewHelpers::split_patches(&diff);
    assert_eq!(patches[0].path, "a.rs");
    assert_eq!(patches[1].path, "huge.rs");
    let (sent, skipped) = ReviewHelpers::cap(patches);
    assert!(sent.len() <= MAX_REVIEW_DIFF_BYTES);
    assert!(sent.starts_with("diff --git a/a.rs b/a.rs"));
    assert!(!sent.contains("huge.rs"));
    let names: Vec<&str> = skipped.iter().map(|s| s.path.as_str()).collect();
    assert_eq!(names.first(), Some(&"huge.rs"));
    assert!(skipped[0].reason.contains("over"));
    assert_eq!(names.last(), Some(&"last.rs"));
    assert!(skipped.last().unwrap().reason.contains("reached"));
}

#[test]
fn gather_collects_the_diff_check_and_intent_of_touched_components() {
    let root = repo();
    std::fs::write(root.join("a/f.txt"), "one\ntwo\n").unwrap();
    std::fs::write(root.join("a/new.txt"), "fresh\n").unwrap();

    let missing = ReviewHelpers::target(TargetInput {
        thread_root: &root,
        worktree: None,
        base: None,
    })
    .unwrap_err();
    assert!(missing.to_string().contains("/review <rev>"));
    let bad = ReviewHelpers::target(TargetInput {
        thread_root: &root,
        worktree: None,
        base: Some("no-such-rev"),
    })
    .unwrap_err();
    assert!(bad.to_string().contains("not a commit"));

    let target = ReviewHelpers::target(TargetInput {
        thread_root: &root,
        worktree: None,
        base: Some("HEAD"),
    })
    .unwrap();
    assert!(target.label.starts_with("the working tree vs HEAD ("));
    let material = ReviewHelpers::gather(&target, &ScipIndex::new()).unwrap();
    assert_eq!(material.files, ["a/f.txt", "a/new.txt"]);
    assert_eq!(material.components, ["a"]);
    assert!(material.diff.contains("+two"));
    assert!(material.diff.contains("+fresh"));
    assert!(material.skipped.is_empty());
    assert_eq!(
        material.intents[0].spec,
        "component a\npurpose \"the a part\""
    );
    let prompt = ReviewHelpers::prompt(&material);
    assert!(prompt.contains("## a\ncomponent a"));
    assert!(prompt.contains("`connor check` (all stages)"));
    assert!(material.check.iter().all(|d| d.file.starts_with("a/")));

    // No changes: nothing to review.
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "two"]);
    let clean = ReviewHelpers::target(TargetInput {
        thread_root: &root,
        worktree: None,
        base: Some("HEAD"),
    })
    .unwrap();
    let err = ReviewHelpers::gather(&clean, &ScipIndex::new()).unwrap_err();
    assert!(matches!(err, ReviewError::NoChanges { .. }));
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn findings_parse_from_the_model_reply_most_severe_first() {
    let client = ModelClient::Scripted(ScriptedClient::new(vec![reply(
        r#"```json
{"findings": [
  {"file": "a/f.txt", "line": 2, "severity": "low", "title": "Odd name", "detail": "d"},
  {"file": "./a/g.rs", "line": "7", "severity": "HIGH", "title": "Panics on empty input", "detail": "index 0", "suggestion": "check len"},
  {"file": "", "severity": "high", "title": "no file", "detail": "x"},
  {"file": "a/h.rs", "severity": "weird", "title": "Leaks", "detail": "y", "line": 0}
]}
```"#,
    )]));
    let material = material(&["a/f.txt"]);
    let findings = ReviewHelpers::ask(AskReviewInput {
        client: &client,
        model: "m",
        material: &material,
    })
    .await
    .unwrap();
    let summary: Vec<(&str, Option<usize>, Severity)> = findings
        .iter()
        .map(|f| (f.file.as_str(), f.line, f.severity))
        .collect();
    assert_eq!(
        summary,
        [
            ("a/g.rs", Some(7), Severity::High),
            ("a/h.rs", None, Severity::Medium),
            ("a/f.txt", Some(2), Severity::Low),
        ]
    );
    assert_eq!(findings[0].suggestion.as_deref(), Some("check len"));
    let ModelClient::Scripted(scripted) = &client else {
        unreachable!("scripted client");
    };
    let sent = &scripted.requests()[0];
    assert!(sent.system.contains("No style nits"));
    assert!(format!("{:?}", sent.messages).contains("big.bin (99999 bytes)"));
}

#[test]
fn the_context_note_lists_findings_check_and_skipped_files() {
    let report = ReviewHelpers::report(
        material(&["a/f.txt"]),
        vec![ReviewFinding {
            file: "a/f.txt".into(),
            line: Some(2),
            severity: Severity::High,
            title: "Bug".into(),
            detail: "It breaks.".into(),
            suggestion: Some("Fix it.".into()),
        }],
    );
    assert_eq!(
        report.context_note,
        "Review of branch connor/x vs its base 1234567 (1 finding(s), 0 connor check finding(s)):\n1. [high] a/f.txt:2 — Bug\n   It breaks.\n   Suggestion: Fix it.\nNot reviewed (too large): big.bin"
    );
    let json = serde_json::to_value(&report).unwrap();
    assert_eq!(json["findings"][0]["severity"], "high");
    assert!(json.get("contextNote").is_some());
}

#[tokio::test]
async fn a_real_b_folder_keeps_its_prefix_and_a_diff_prefix_is_dropped() {
    let finding = |file: &str| {
        format!(
            r#"{{"file": "{file}", "line": 1, "severity": "low", "title": "t", "detail": "d"}}"#
        )
    };
    let client = ModelClient::Scripted(ScriptedClient::new(vec![reply(&format!(
        r#"{{"findings": [{}, {}, {}]}}"#,
        finding("b/new.txt"),
        finding("b/a/f.txt"),
        finding("./b/other.txt")
    ))]));
    let material = material(&["b/new.txt", "a/f.txt"]);
    let findings = ReviewHelpers::ask(AskReviewInput {
        client: &client,
        model: "m",
        material: &material,
    })
    .await
    .unwrap();
    let files: Vec<&str> = findings.iter().map(|f| f.file.as_str()).collect();
    assert_eq!(files, ["a/f.txt", "b/new.txt", "b/other.txt"]);
}
