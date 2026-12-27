//! `permission_request`, `notification`, session and compaction hooks in the run loop.

use super::*;
use crate::agent::hooks::USER_HOOKS;

const ALLOW: &str = r#"{"decision":"allow"}"#;

/// The user's own hooks for the fixture's repo.
fn own_hooks(f: &Fixture, hooks: &[(HookEvent, &str)]) {
    let hooks = hooks
        .iter()
        .map(|(event, script)| HookEntry {
            event: *event,
            command: ["sh", "-c", script].map(str::to_string).to_vec(),
            tools: Vec::new(),
            timeout_secs: None,
            home: Some(f.root.join("home")),
        })
        .collect();
    std::fs::create_dir_all(f.root.join("home")).unwrap();
    USER_HOOKS.lock().unwrap().insert(f.root.clone(), hooks);
}

fn write_to(path: &str) -> Vec<ModelResponse> {
    vec![
        call("c1", "write_file", json!({ "path": path, "content": "x" })),
        text("ok"),
    ]
}

fn allow() -> String {
    format!("echo '{ALLOW}'")
}

#[tokio::test]
async fn the_users_own_hook_allows_a_call_without_asking() {
    let mut f = Fixture::new(write_to("b/new.txt"));
    // It runs in the user's folder and gets the request on stdin.
    let script = format!(
        r#"[ "$(basename "$PWD")" = home ] && grep -q '"path":"b/new.txt"' && {}"#,
        allow()
    );
    own_hooks(&f, &[(HookEvent::PermissionRequest, &script)]);
    assert_eq!(f.send("write").await, RunEnd::Done(StopReason::EndTurn));
    assert!(f.root.join("b/new.txt").exists());
    assert_eq!(
        hook_outcomes(&f.events),
        [("permission_request".to_string(), "allow".to_string())]
    );
    assert_eq!(f.thread.scope, "a", "allowed once: the scope stays");
}

#[tokio::test]
async fn a_repo_hook_cannot_allow() {
    let mut f = Fixture::new(write_to("b/new.txt"));
    add_hook(&f.root, "permission_request", &[], &allow());
    assert!(matches!(f.send("write").await, RunEnd::Paused(_)));
    assert!(!f.root.join("b/new.txt").exists());
    assert_eq!(hook_outcomes(&f.events)[0].1, "cannot allow");
}

#[tokio::test]
async fn any_deny_wins_and_the_model_sees_the_reason() {
    let mut f = Fixture::new(write_to("b/new.txt"));
    own_hooks(&f, &[(HookEvent::PermissionRequest, &allow())]);
    let deny = r#"echo '{"decision":"deny","reason":"b is frozen"}'"#;
    add_hook(&f.root, "permission_request", &["write_file"], deny);
    assert_eq!(f.send("write").await, RunEnd::Done(StopReason::EndTurn));
    assert!(!f.root.join("b/new.txt").exists());
    assert_eq!(
        tool_results(&f.thread.messages[2]),
        [("blocked by hook: b is frozen".to_string(), true)]
    );
}

/// A failed hook, a silent one and one for another tool leave the question to the user;
/// a protected file asks whatever a hook says.
#[tokio::test]
async fn without_an_answer_that_counts_the_user_is_asked() {
    for (path, script) in [
        ("b/new.txt", "exit 7"),
        ("b/new.txt", "echo just a note"),
        ("a/.connor.md", r#"echo '{"decision":"allow"}'"#),
    ] {
        let mut f = Fixture::new(write_to(path));
        own_hooks(&f, &[(HookEvent::PermissionRequest, script)]);
        assert!(
            matches!(f.send("write").await, RunEnd::Paused(_)),
            "{path}: {script}"
        );
        assert!(!f.root.join(path).exists());
    }
    let mut f = Fixture::new(write_to("b/new.txt"));
    add_hook(&f.root, "permission_request", &["run_command"], "exit 2");
    assert!(matches!(f.send("write").await, RunEnd::Paused(_)));
    assert!(hook_outcomes(&f.events).is_empty());
}

#[tokio::test]
async fn a_call_inside_the_scope_runs_no_permission_hook() {
    let mut f = Fixture::new(write_to("a/new.txt"));
    add_hook(&f.root, "permission_request", &[], "exit 2");
    assert_eq!(f.send("write").await, RunEnd::Done(StopReason::EndTurn));
    assert!(f.root.join("a/new.txt").exists());
}

/// `!cmd` goes through the same gate.
#[tokio::test]
async fn a_user_command_asks_the_hooks_too() {
    let mut f = Fixture::new(Vec::new());
    add_hook(
        &f.root,
        "permission_request",
        &["run_command"],
        "echo no >&2; exit 2",
    );
    let runner = runner(&f.client, &f.root, &f.config);
    let argv = ["touch", "x"].map(str::to_string).to_vec();
    let end = runner.command(&mut f.thread, argv, &mut |_| {}).await;
    assert_eq!(end.unwrap(), RunEnd::Done(StopReason::EndTurn));
    assert!(!f.root.join("x").exists());
}

async fn wait_for(path: &Path) -> String {
    for _ in 0..200 {
        if let Ok(text) = std::fs::read_to_string(path)
            && text.ends_with('\n')
        {
            return text;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("{} was not written", path.display());
}

#[tokio::test]
async fn the_notification_hook_hears_what_the_thread_waits_for() {
    let mut f = Fixture::new(write_to("b/new.txt"));
    let out = f.root.join("told");
    let script = format!("sleep 0.2; cat > {0}; echo >> {0}", out.display());
    add_hook(&f.root, "notification", &[], &script);
    assert!(matches!(f.send("write").await, RunEnd::Paused(_)));
    assert!(!out.exists(), "the run does not wait for the hook");
    let told: Value = serde_json::from_str(&wait_for(&out).await).unwrap();
    assert_eq!(told["reason"], "permission");
    assert_eq!(told["approval"]["path"], "b/new.txt");
    assert_eq!(told["threadId"], "t1");
}

#[tokio::test]
async fn a_session_starts_once_and_ends_with_its_reason() {
    let mut f = Fixture::new(vec![text("one"), text("two"), text("three")]);
    let start = r#"grep -q '"source":"new"' && echo new || echo resume"#;
    add_hook(&f.root, "session_start", &[], start);
    let out = f.root.join("ended");
    let script = format!("cat > {0}; echo >> {0}", out.display());
    add_hook(&f.root, "session_end", &[], &script);
    f.send("a").await;
    f.send("b").await;
    let runtime = tokio::runtime::Handle::current();
    HookHelpers::end_session(&runtime, "t1", "closed");
    let told: Value = serde_json::from_str(&wait_for(&out).await).unwrap();
    assert_eq!(told["reason"], "closed");
    // Opened again: the next message starts a session of an old thread.
    f.send("c").await;
    let prompts: Vec<usize> = f.thread.messages.iter().map(|m| m.content.len()).collect();
    assert_eq!(prompts, [2, 1, 1, 1, 2, 1]);
    assert!(
        matches!(&f.thread.messages[4].content[1], ContentBlock::Text { text } if text == "[hook] resume")
    );
}

/// The hook's context tells the summary what to keep; a block is reported, not obeyed.
#[tokio::test]
async fn a_compaction_hook_adds_to_the_focus_and_cannot_stop_it() {
    let mut f = Fixture::new(vec![text("one"), text("two"), text("SUMMARY")]);
    f.send("a").await;
    f.send("b").await;
    own_hooks(
        &f,
        &[
            (HookEvent::PreCompact, "echo keep the ids"),
            (HookEvent::PreCompact, "exit 2"),
        ],
    );
    let runner = runner(&f.client, &f.root, &f.config);
    let events = &mut f.events;
    let done = runner
        .compact(&mut f.thread, Some("the API"), &mut |e| events.push(e))
        .await;
    assert!(done.unwrap());
    let ask = format!("{:?}", f.requests()[2].messages);
    assert!(
        ask.contains("the API") && ask.contains("keep the ids"),
        "{ask}"
    );
    assert_eq!(hook_outcomes(&f.events)[1].1, "failed");
}
