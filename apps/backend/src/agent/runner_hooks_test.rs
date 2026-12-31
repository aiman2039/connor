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
        ("connor-api.json", r#"echo '{"decision":"allow"}'"#),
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

// --- a cancel while a hook or a check runs ---

/// A script that says it started, then waits for longer than any test.
pub(super) const SLOW: &str = "touch started; sleep 60";

/// Gives the thread a cancel flag that is set once [`SLOW`] runs.
pub(super) fn cancel_when_started(f: &mut Fixture) {
    let cancel = RunCancel::new();
    f.thread.cancel = Some(cancel.clone());
    let started = f.root.join("started");
    tokio::spawn(async move {
        while !started.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        cancel.cancel();
    });
}

fn last_event(f: &Fixture) -> Option<RunEvent> {
    f.thread.run.view().last.map(|t| t.event)
}

#[tokio::test]
async fn a_cancel_during_the_message_hooks_keeps_the_message_back() {
    let mut f = Fixture::new(vec![text("never reached")]);
    let slow = format!("{SLOW}; exit 2");
    add_hook(&f.root, "user_prompt_submit", &[], &slow);
    cancel_when_started(&mut f);
    assert_eq!(f.send("the secret").await, RunEnd::Cancelled);
    assert!(f.thread.messages.is_empty(), "{:?}", f.thread.messages);
    assert!(f.requests().is_empty());
    assert_eq!(last_event(&f), Some(RunEvent::Cancel));
}

#[tokio::test]
async fn cancelled_session_hooks_run_again_with_the_next_message() {
    let mut f = Fixture::new(vec![text("one")]);
    let script = format!("[ -e started ] && echo ctx || {{ {SLOW}; }}");
    add_hook(&f.root, "session_start", &[], &script);
    cancel_when_started(&mut f);
    assert_eq!(f.send("a").await, RunEnd::Cancelled);
    assert!(f.thread.messages.is_empty());
    f.thread.cancel = None;
    assert_eq!(f.send("a").await, RunEnd::Done(StopReason::EndTurn));
    assert!(
        matches!(&f.thread.messages[0].content[1], ContentBlock::Text { text } if text == "[hook] ctx")
    );
}

#[tokio::test]
async fn a_cancel_during_a_pre_tool_hook_does_not_run_the_call() {
    let todo = json!({ "items": [{ "text": "x", "status": "pending" }] });
    let mut f = Fixture::new(vec![call("c1", "todo", todo)]);
    add_hook(&f.root, "pre_tool", &["todo"], &format!("{SLOW}; exit 2"));
    cancel_when_started(&mut f);
    assert_eq!(f.send("go").await, RunEnd::Cancelled);
    assert!(f.thread.todos.is_empty());
    assert_eq!(
        tool_results(&f.thread.messages[2]),
        [("not run: cancelled by the user".to_string(), true)]
    );
}

#[tokio::test]
async fn a_cancel_during_the_turn_end_hook_ends_cancelled() {
    let mut f = Fixture::new(vec![text("done")]);
    add_hook(&f.root, "turn_end", &[], SLOW);
    cancel_when_started(&mut f);
    assert_eq!(f.send("go").await, RunEnd::Cancelled);
    assert_eq!(last_event(&f), Some(RunEvent::Cancel));
    assert!(
        !f.events
            .iter()
            .any(|e| matches!(e, AgentEvent::Done { .. }))
    );
}

fn slow_checks(f: &Fixture) {
    let meta = json!({ "title": "A", "oneLiner": "a",
        "checks": [{ "command": ["sh", "-c", SLOW] }] });
    std::fs::write(f.root.join("a/.connor.jsonc"), meta.to_string()).unwrap();
}

#[tokio::test]
async fn a_cancel_during_the_component_checks_ends_cancelled() {
    let mut f = Fixture::new(write_to("a/new.txt"));
    slow_checks(&f);
    cancel_when_started(&mut f);
    assert_eq!(f.send("go").await, RunEnd::Cancelled);
    assert_eq!(last_event(&f), Some(RunEvent::Cancel));
}

#[tokio::test]
async fn a_cancel_during_the_checks_of_an_overridden_gate_ends_cancelled() {
    let mut f = Fixture::new(vec![write_manifest(), text("done"), text("still done")]);
    gated_repo(&f);
    assert!(matches!(f.send("add").await, RunEnd::Paused(_)));
    slow_checks(&f);
    cancel_when_started(&mut f);
    assert_eq!(f.resume(Decision::AllowOnce).await, RunEnd::Cancelled);
    assert_eq!(last_event(&f), Some(RunEvent::Cancel));
    let log = f.thread.run.unsaved();
    assert_eq!(crate::agent::RunMachine::replay(log), Ok(log.len()));
}

/// Two children at once: the first asks, the second still works when the user cancels.
#[tokio::test]
async fn a_cancel_of_parallel_delegates_asks_nothing_and_ends_the_waiting_child() {
    let mut f = delegate_fixture(vec![
        delegates(&[("d1", "a/c"), ("d2", "a/d")]),
        call(
            "c1",
            "write_file",
            json!({ "path": "a/one.txt", "content": "1" }),
        ),
        call("c2", "read_file", json!({ "path": "a/f.txt" })),
    ]);
    components(&f, &["d"]);
    add_hook(&f.root, "pre_tool", &["read_file"], SLOW);
    cancel_when_started(&mut f);
    assert_eq!(f.send("go").await, RunEnd::Cancelled);
    assert!(f.thread.pending.is_none());
    assert_valid_history(&f.thread.messages);
    assert_eq!(tool_results(&f.thread.messages[2]).len(), 2);
    let store = crate::agent::ThreadStore::new(&f.root);
    let children: Vec<String> = store
        .list()
        .unwrap()
        .into_iter()
        .filter(|h| h.origin.is_delegated())
        .map(|h| h.id)
        .collect();
    assert_eq!(children.len(), 2);
    for id in children {
        let (_, child, _) = store.load(&id).unwrap();
        assert!(child.pending.is_none(), "{id} still asks");
        assert_valid_history(&child.messages);
        let log = store.transitions(&id).unwrap();
        assert_eq!(log.last().map(|t| t.event), Some(RunEvent::Cancel));
        assert_eq!(crate::agent::RunMachine::replay(&log), Ok(log.len()));
    }
}
