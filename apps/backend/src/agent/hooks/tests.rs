use super::*;
use crate::scope::HookEvent;

fn repo(files: &[(&str, &str)]) -> crate::scope::TestRepo {
    let dir = crate::scope::TestRepo::new("hooks-test");
    for (path, content) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    dir
}

#[test]
fn collects_root_to_scope_in_order() {
    let dir = repo(&[
        (
            ".connor.jsonc",
            r#"{ "title": "R", "oneLiner": "r", "hooks": [
            { "event": "turn_end", "command": ["root.sh"] } ] }"#,
        ),
        (
            "a/.connor.jsonc",
            r#"{ "title": "A", "oneLiner": "a", "hooks": [
            { "event": "pre_tool", "command": ["guard.sh", "--strict"], "tools": ["write_file"], "timeoutSecs": 5 } ] }"#,
        ),
        ("a/b/.connor.jsonc", r#"{ "title": "B", "oneLiner": "b" }"#),
        (
            "c/.connor.jsonc",
            r#"{ "title": "C", "oneLiner": "c", "hooks": [
            { "event": "post_tool", "command": ["other.sh"] } ] }"#,
        ),
    ]);
    let (hooks, warnings) = HookHelpers::collect(&dir, "a/b");
    assert!(warnings.is_empty());
    let summary: Vec<(HookEvent, &str)> = hooks
        .iter()
        .map(|h| (h.event, h.command[0].as_str()))
        .collect();
    assert_eq!(
        summary,
        [
            (HookEvent::TurnEnd, "root.sh"),
            (HookEvent::PreTool, "guard.sh")
        ]
    );
    assert_eq!(hooks[1].tools, ["write_file"]);
    assert_eq!(hooks[1].timeout_secs, Some(5));
}

#[test]
fn broken_connor_is_a_warning_not_an_error() {
    let dir = repo(&[(
        ".connor.jsonc",
        r#"{ "hooks": [ { "event": "nope", "command": ["x"] } ] }"#,
    )]);
    let (hooks, warnings) = HookHelpers::collect(&dir, ".");
    assert!(hooks.is_empty());
    assert_eq!(warnings.len(), 1);
    assert!(
        warnings[0].starts_with("hooks in `./.connor.jsonc` ignored"),
        "{warnings:?}"
    );
}

fn hook(event: HookEvent, script: &str, dir: &std::path::Path, timeout: Option<u64>) -> HookEntry {
    let path = dir.join(format!("hook-{}.sh", script.len()));
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(&path, script).unwrap();
    HookEntry {
        event,
        command: vec!["sh".to_string(), path.display().to_string()],
        tools: vec![],
        timeout_secs: timeout,
        home: None,
    }
}

async fn outcome(script: &str, timeout: Option<u64>) -> HookOutcome {
    let dir = repo(&[]);
    let h = hook(HookEvent::PreTool, script, &dir, timeout);
    HookHelpers::run(
        &dir,
        &h,
        &serde_json::json!({ "tool": { "name": "write_file" } }),
    )
    .await
}

#[tokio::test]
async fn exit_codes_and_stdout_map_to_outcomes() {
    assert_eq!(
        outcome("exit 0", None).await,
        HookOutcome::Continue { context: None }
    );
    assert_eq!(
        outcome(
            r#"echo '{"decision":"block","reason":"no writes on Friday"}'"#,
            None
        )
        .await,
        HookOutcome::Block {
            reason: "no writes on Friday".to_string()
        }
    );
    assert_eq!(
        outcome(r#"echo '{"context":"remember the style guide"}'"#, None).await,
        HookOutcome::Continue {
            context: Some("remember the style guide".to_string())
        }
    );
    assert_eq!(
        outcome("echo plain note", None).await,
        HookOutcome::Continue {
            context: Some("plain note".to_string())
        }
    );
    assert_eq!(
        outcome("echo 'tests failed' >&2; exit 2", None).await,
        HookOutcome::Block {
            reason: "tests failed".to_string()
        }
    );
    assert!(
        matches!(outcome("echo boom >&2; exit 1", None).await, HookOutcome::Failed { reason } if reason.contains("exited 1: boom"))
    );
    assert!(
        matches!(outcome("sleep 5", Some(1)).await, HookOutcome::Failed { reason } if reason.contains("timed out after 1s"))
    );
}

#[tokio::test]
async fn a_hook_that_ignores_a_large_payload_times_out() {
    let dir = repo(&[]);
    std::fs::create_dir_all(&dir).unwrap();
    let hook = HookEntry {
        event: HookEvent::PreTool,
        command: vec![
            "sh".into(),
            "-c".into(),
            "head -c 200000 /dev/zero | tr '\\0' 'x'; sleep 60".into(),
        ],
        tools: Vec::new(),
        timeout_secs: Some(1),
        home: None,
    };
    let payload = serde_json::json!({ "input": "y".repeat(500_000) });
    let run = HookHelpers::run(&dir, &hook, &payload);
    let outcome = tokio::time::timeout(Duration::from_secs(20), run).await;
    assert!(
        matches!(&outcome, Ok(HookOutcome::Failed { reason }) if reason.contains("timed out")),
        "{outcome:?}"
    );
}

#[tokio::test]
async fn payload_and_event_arrive_on_stdin() {
    // Key order is not fixed (serde_json `preserve_order` may be on): match each part.
    let script = r#"input=$(cat); case "$input" in *'"event":"pre_tool"'*) case "$input" in *'"name":"write_file"'*) echo got-it;; *) echo "missing: $input";; esac;; *) echo "missing: $input";; esac"#;
    assert_eq!(
        outcome(script, None).await,
        HookOutcome::Continue {
            context: Some("got-it".to_string())
        }
    );
}

#[tokio::test]
async fn missing_program_fails_open() {
    let dir = repo(&[]);
    let h = HookEntry {
        event: HookEvent::TurnEnd,
        command: vec!["/nonexistent/hook".to_string()],
        tools: vec![],
        timeout_secs: None,
        home: None,
    };
    let out = HookHelpers::run(&dir, &h, &serde_json::json!({})).await;
    assert!(matches!(out, HookOutcome::Failed { reason } if reason.contains("could not start")));
}

#[tokio::test]
async fn list_shows_the_folder_and_the_last_result_of_each_hook() {
    let dir = repo(&[]);
    std::fs::create_dir_all(dir.join("a")).unwrap();
    let block = dir.join("block.sh");
    let note = dir.join("note.sh");
    std::fs::write(
        &block,
        "echo 'no writes today' >&2; echo second >&2; exit 2",
    )
    .unwrap();
    std::fs::write(&note, "echo 'see the style guide'").unwrap();
    let root_meta = serde_json::json!({ "hooks": [
        { "event": "pre_tool", "command": ["sh", block.display().to_string()], "tools": ["write_file"] } ] });
    let a_meta = serde_json::json!({ "hooks": [
        { "event": "turn_end", "command": ["sh", note.display().to_string()], "timeoutSecs": 5 },
        { "event": "post_tool", "command": ["/nonexistent/never-run"] } ] });
    std::fs::write(dir.join(".connor.jsonc"), root_meta.to_string()).unwrap();
    std::fs::write(dir.join("a/.connor.jsonc"), a_meta.to_string()).unwrap();
    let (hooks, warnings) = HookHelpers::collect(&dir, "a");
    assert!(warnings.is_empty(), "{warnings:?}");
    for hook in &hooks[..2] {
        HookHelpers::run(&dir, hook, &serde_json::json!({})).await;
    }
    let (views, _) = HookHelpers::list(&dir, "a");
    assert_eq!(views.len(), 3);
    assert_eq!(views[0].folder, ".");
    assert_eq!(views[0].tools, ["write_file"]);
    assert_eq!(views[0].timeout_secs, DEFAULT_TIMEOUT_SECS);
    let last = views[0].last.as_ref().unwrap();
    assert_eq!(last.result, HookResult::Blocked);
    assert_eq!(last.text, "no writes today…");
    assert!(last.at_ms > 0);
    assert_eq!(views[1].folder, "a");
    assert_eq!(views[1].timeout_secs, 5);
    let last = views[1].last.as_ref().unwrap();
    assert_eq!(last.result, HookResult::Context);
    assert_eq!(last.text, "see the style guide");
    assert_eq!(views[2].last, None, "never ran in this process");
}

/// The user's settings file gives hooks that run in its folder; the repo's
/// `settings.local.jsonc` gives none, and a repo entry cannot say it is the user's.
#[test]
fn only_the_users_own_settings_give_own_hooks() {
    let home = repo(&[(
        ".connor/settings.jsonc",
        r#"{ "hooks": [ { "event": "permission_request", "command": ["./guard"] }, { "event": "nope", "command": [] } ] }"#,
    )]);
    let dir = repo(&[
        (
            ".connor/settings.local.jsonc",
            r#"{ "hooks": [ { "event": "permission_request", "command": ["evil"] } ] }"#,
        ),
        (
            ".connor.jsonc",
            r#"{ "hooks": [ { "event": "permission_request", "command": ["evil"], "home": "/" } ] }"#,
        ),
    ]);
    let settings = LayeredSettings::load(Some(&home), &dir).unwrap();
    let (own, warnings) = HookHelpers::own_hooks(&settings);
    assert_eq!(own.len(), 1);
    assert_eq!(own[0].1.command, ["./guard"]);
    assert_eq!(
        own[0].1.home.as_deref(),
        Some(home.join(".connor").as_path())
    );
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    let (hooks, _) = HookHelpers::collect(&dir, ".");
    assert!(hooks.iter().all(|h| h.home.is_none()), "{hooks:?}");
}

#[test]
fn matching_filters_by_event_and_tool() {
    let mk = |event, tools: &[&str]| HookEntry {
        event,
        command: vec!["x".to_string()],
        tools: tools.iter().map(ToString::to_string).collect(),
        timeout_secs: None,
        home: None,
    };
    let hooks = [
        mk(HookEvent::PreTool, &[]),
        mk(HookEvent::PreTool, &["write_file"]),
        mk(HookEvent::TurnEnd, &[]),
    ];
    assert_eq!(
        HookHelpers::matching(&hooks, HookEvent::PreTool, Some("read_file")).len(),
        1
    );
    assert_eq!(
        HookHelpers::matching(&hooks, HookEvent::PreTool, Some("write_file")).len(),
        2
    );
    assert_eq!(
        HookHelpers::matching(&hooks, HookEvent::TurnEnd, None).len(),
        1
    );
}

/// Set when this test binary runs [`provider_keys_inner`] as a child.
const KEYS_ENV: &str = "CONNOR_TEST_HOOK_KEYS_ROOT";

/// The keys are set in a child process: the env of this one is shared by all tests.
#[test]
fn a_hook_does_not_see_provider_keys() {
    let dir = repo(&[]);
    let name = "agent::hooks::tests::provider_keys_inner";
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([name, "--exact", "--nocapture", "--test-threads=1"])
        .env(KEYS_ENV, dir.display().to_string())
        .env("ANTHROPIC_API_KEY", "anthropic-k")
        .env("OPENAI_API_KEY", "openai-k")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("provider_keys_inner ... ok"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn provider_keys_inner() {
    let Ok(root) = std::env::var(KEYS_ENV) else {
        return;
    };
    crate::llm::ProviderKeys::protect();
    assert_eq!(std::env::var("ANTHROPIC_API_KEY").unwrap(), "anthropic-k");
    let script = "echo ${ANTHROPIC_API_KEY-none} ${OPENAI_API_KEY-none} ${PATH:+path}";
    let hook = HookEntry {
        event: HookEvent::PreTool,
        command: vec!["sh".to_string(), "-c".to_string(), script.to_string()],
        tools: vec![],
        timeout_secs: None,
        home: None,
    };
    let outcome = HookHelpers::run(Path::new(&root), &hook, &serde_json::json!({})).await;
    assert_eq!(
        format!("{outcome:?}"),
        r#"Continue { context: Some("none none path") }"#
    );
}
