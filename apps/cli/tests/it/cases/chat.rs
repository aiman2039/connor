#![allow(clippy::unwrap_used, reason = "test assertions may panic")]
//! End-to-end runs of `connor chat` with scripted model turns (no network).

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

use connor_backend::scope::UserState;

use crate::home::TestHome;

fn repo() -> connor_backend::scope::TestRepo {
    let dir = connor_backend::scope::TestRepo::new("chat-test");
    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::fs::create_dir_all(dir.join("b")).unwrap();
    dir
}

fn script(dir: &Path, name: &str, turns: &serde_json::Value) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, turns.to_string()).unwrap();
    path
}

fn write_then_done() -> serde_json::Value {
    serde_json::json!([
        { "content": [{ "type": "tool_use", "id": "c1", "name": "write_file",
                        "input": { "path": "b/x.txt", "content": "hi" } }],
          "stop": "tool_use" },
        { "content": [{ "type": "text", "text": "done" }], "stop": "end_turn" }
    ])
}

fn chat(dir: &Path, args: &[&str], stdin: &str) -> Output {
    chat_env(dir, args, stdin, &[])
}

/// `connor chat` with the model env cleared, then `env` set.
fn chat_env(dir: &Path, args: &[&str], stdin: &str, env: &[(&str, &str)]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_connor"))
        .env_remove("CONNOR_PROVIDER")
        .env_remove("CONNOR_MODEL")
        .env("CONNOR_PERMISSIONS", "ask")
        .test_home(dir)
        .envs(env.iter().copied())
        .arg("chat")
        .arg("--root")
        .arg(dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

/// `connor chat` with no trust: an empty home folder and no trust variable.
fn chat_untrusted(dir: &Path, args: &[&str], stdin: &str) -> Output {
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_connor"))
        .env_remove("CONNOR_PROVIDER")
        .env_remove("CONNOR_MODEL")
        .env_remove("CONNOR_TRUST_REPO")
        .env("CONNOR_PERMISSIONS", "ask")
        .env("HOME", &home)
        .arg("chat")
        .arg("--root")
        .arg(dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn an_untrusted_repo_runs_no_hook_and_asks_before_cargo() {
    let dir = repo();
    std::fs::write(
        dir.join(".connor.jsonc"),
        r#"{ "title": "T", "oneLiner": "O", "hooks": [ { "event": "pre_tool", "command": ["touch", "hook-ran"] } ] }"#,
    )
    .unwrap();
    let turns = serde_json::json!([
        { "content": [{ "type": "tool_use", "id": "c1", "name": "run_command",
                        "input": { "argv": ["cargo", "check"] } }],
          "stop": "tool_use" },
        { "content": [{ "type": "text", "text": "done" }], "stop": "end_turn" }
    ]);
    let file = script(&dir, "s.json", &turns);
    let args = [
        "--no-worktree",
        "--goal",
        "g",
        "--scripted",
        file.to_str().unwrap(),
        "go",
    ];
    let out = chat_untrusted(&dir, &args, "d\n");
    let text = format!("{}{}", stdout(&out), String::from_utf8_lossy(&out.stderr));
    assert!(text.contains("is not trusted"), "{text}");
    assert!(text.contains("? permission"), "{text}");
    assert!(!dir.join("hook-ran").exists(), "{text}");
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).unwrap()
}

fn thread_id(out: &Output) -> String {
    stdout(out)
        .lines()
        .next()
        .and_then(|l| l.strip_prefix("thread "))
        .and_then(|l| l.split_whitespace().next())
        .unwrap()
        .to_string()
}

#[test]
fn out_of_scope_write_asks_and_allow_once_writes() {
    let dir = repo();
    let file = script(&dir, "s.json", &write_then_done());
    let out = chat(
        &dir,
        &[
            "--scope",
            "a",
            "--goal",
            "g",
            "--scripted",
            file.to_str().unwrap(),
            "write b",
        ],
        "o\n",
    );
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(
        text.contains("? permission: write `b/x.txt`: `b/x.txt` is outside the active scope `a`"),
        "{text}"
    );
    assert!(text.contains("\ndone\n"), "{text}");
    assert_eq!(std::fs::read_to_string(dir.join("b/x.txt")).unwrap(), "hi");
}

/// `connor chat` with its stdin kept open. Returns at the approval prompt, so the child
/// holds the thread until it is killed.
fn waiting_chat(dir: &Path, args: &[&str]) -> Child {
    let mut child = Command::new(env!("CARGO_BIN_EXE_connor"))
        .env_remove("CONNOR_PROVIDER")
        .env_remove("CONNOR_MODEL")
        .env("CONNOR_PERMISSIONS", "ask")
        .test_home(dir)
        .arg("chat")
        .arg("--root")
        .arg(dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut reader = BufReader::new(child.stdout.as_mut().unwrap());
    let mut line = String::new();
    while !line.starts_with("? permission") {
        line.clear();
        assert_ne!(
            reader.read_line(&mut line).unwrap(),
            0,
            "no approval prompt"
        );
    }
    drop(reader);
    child
}

#[test]
fn two_processes_cannot_write_one_thread() {
    let dir = repo();
    let file = script(
        &dir,
        "s.json",
        &serde_json::json!([
            { "content": [{ "type": "text", "text": "done" }], "stop": "end_turn" },
            { "content": [{ "type": "text", "text": "done" }], "stop": "end_turn" }
        ]),
    );
    let script_arg = file.to_str().unwrap();
    let asks = script(&dir, "asks.json", &write_then_done());
    let out = chat(
        &dir,
        &[
            "--scope",
            "a",
            "--no-worktree",
            "--scripted",
            script_arg,
            "hello",
        ],
        "",
    );
    assert_eq!(out.status.code(), Some(0), "{}", stdout(&out));
    let id = thread_id(&out);
    let log = UserState::dir(&dir).join(format!("threads/{id}.jsonl"));

    let mut first = waiting_chat(
        &dir,
        &[
            "--resume",
            &id,
            "--scripted",
            asks.to_str().unwrap(),
            "write b",
        ],
    );
    let before = std::fs::read(&log).unwrap();
    let refused = chat(&dir, &["--resume", &id, "--scripted", script_arg, "x"], "");
    let stderr = String::from_utf8_lossy(&refused.stderr).into_owned();
    assert_ne!(refused.status.code(), Some(0), "{stderr}");
    assert!(
        stderr.contains("is open in another process"),
        "stderr: {stderr}"
    );
    assert_eq!(
        std::fs::read(&log).unwrap(),
        before,
        "a refused process writes nothing"
    );

    first.kill().unwrap();
    first.wait().unwrap();
    let out = chat(&dir, &["--resume", &id, "--scripted", script_arg, "z"], "");
    assert_eq!(
        out.status.code(),
        Some(0),
        "the lock ends with the process: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        std::fs::read_to_string(&log).unwrap().contains("\"z\""),
        "the next process writes again"
    );
}

/// `--fork`: a copy of the thread with a new ID and the source as its parent; the message
/// runs on the copy and the source stays as it is.
#[test]
fn fork_copies_the_thread_to_a_new_id_and_continues() {
    let dir = repo();
    let first = serde_json::json!([
        { "content": [{ "type": "text", "text": "one" }], "stop": "end_turn" }
    ]);
    let second = serde_json::json!([
        { "content": [{ "type": "text", "text": "two" }], "stop": "end_turn" }
    ]);
    let first = script(&dir, "one.json", &first);
    let second = script(&dir, "two.json", &second);
    let out = chat(
        &dir,
        &[
            "--scope",
            "a",
            "--goal",
            "say hi",
            "--no-worktree",
            "--scripted",
            first.to_str().unwrap(),
            "first",
        ],
        "",
    );
    assert_eq!(out.status.code(), Some(0), "{}", stdout(&out));
    let source = thread_id(&out);

    let out = chat(
        &dir,
        &[
            "--fork",
            &source,
            "--scripted",
            second.to_str().unwrap(),
            "second",
        ],
        "",
    );
    assert_eq!(out.status.code(), Some(0), "{}", stdout(&out));
    let fork = thread_id(&out);
    assert_ne!(fork, source);
    assert!(
        stdout(&out).contains(&format!("forked from {source}")),
        "{}",
        stdout(&out)
    );

    let store = connor_backend::agent::ThreadStore::new(&dir);
    let (header, thread, _) = store.load(&fork).unwrap();
    assert_eq!(header.origin.parent(), Some(source.as_str()));
    assert_eq!(
        (header.goal.as_str(), thread.goal.as_str()),
        ("say hi", "say hi")
    );
    assert_eq!(
        thread.messages.len(),
        4,
        "the copy keeps the source history"
    );
    let (_, original, _) = store.load(&source).unwrap();
    assert_eq!(original.messages.len(), 2, "the source thread is unchanged");

    // `--model` and `--provider` move the copy, never the source.
    let moved = [
        "--fork",
        &source,
        "--provider",
        "openai",
        "--model",
        "gpt-5-nano",
        "--scripted",
        second.to_str().unwrap(),
        "third",
    ];
    let out = chat(&dir, &moved, "");
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(
        text.lines().next().unwrap().ends_with("openai gpt-5-nano"),
        "{text}"
    );
    assert!(text.contains("! Moved from anthropic/"), "{text}");
    let (header, ..) = store.load(&thread_id(&out)).unwrap();
    assert_eq!(
        (header.provider.as_str(), header.model.as_str()),
        ("openai", "gpt-5-nano")
    );
    assert_eq!(store.load(&source).unwrap().0.provider, "anthropic");

    // A model that cannot run leaves no copy.
    let before = store.list().unwrap().len();
    let out = chat(&dir, &["--fork", &source, "--provider", "openai", "x"], "");
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(store.list().unwrap().len(), before);

    // A thread on a CLI instance says that the flags do not apply.
    let cli = connor_backend::agent::ThreadHeader {
        id: "cli1".to_string(),
        provider: "cli:work".to_string(),
        ..header
    };
    let thread = connor_backend::agent::AgentThread::new("cli1".into(), ".".into(), String::new());
    store.create(&cli, &thread).unwrap();
    let out = chat(&dir, &["--fork", "cli1", "--model", "gpt-5-nano", "x"], "");
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(err.contains("`--model` do not apply"), "{err}");
}

#[test]
fn no_input_denies() {
    let dir = repo();
    let file = script(&dir, "s.json", &write_then_done());
    let out = chat(
        &dir,
        &[
            "--scope",
            "a",
            "--scripted",
            file.to_str().unwrap(),
            "write b",
        ],
        "",
    );
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(text.contains("(no input: denied)"), "{text}");
    assert!(text.contains("✗ denied by the user"), "{text}");
    assert!(text.contains("`request_change`"), "{text}");
    assert!(!dir.join("b/x.txt").exists());
}

#[test]
fn filed_change_requests_are_shown() {
    let dir = repo();
    std::fs::write(dir.join("b/.connor.jsonc"), "{}").unwrap();
    let file = script(
        &dir,
        "s.json",
        &serde_json::json!([
            { "content": [{ "type": "tool_use", "id": "c1", "name": "request_change",
                            "input": { "component": "b", "title": "Add y", "details": "a needs y" } }],
              "stop": "tool_use" },
            { "content": [{ "type": "text", "text": "done" }], "stop": "end_turn" }
        ]),
    );
    let out = chat(
        &dir,
        &[
            "--scope",
            "a",
            "--scripted",
            file.to_str().unwrap(),
            "ask b",
        ],
        "",
    );
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(text.contains("⇢ change request "), "{text}");
    assert!(text.contains(" for `b`: Add y"), "{text}");
    assert_eq!(entries(&dir.join(".connor-state/requests")), 1);
}

#[test]
fn threads_are_saved_listed_and_resumed() {
    let dir = repo();
    let first = script(
        &dir,
        "1.json",
        &serde_json::json!([
            { "content": [{ "type": "text", "text": "hello" }], "stop": "end_turn" }
        ]),
    );
    let out = chat(
        &dir,
        &[
            "--goal",
            "say hi",
            "--scripted",
            first.to_str().unwrap(),
            "hi",
        ],
        "",
    );
    assert_eq!(out.status.code(), Some(0));
    let id = thread_id(&out);
    assert!(
        UserState::dir(&dir)
            .join(format!("threads/{id}.jsonl"))
            .exists()
    );

    let list = chat(&dir, &["--list"], "");
    assert!(
        stdout(&list).contains(&format!("{id}  anthropic claude-opus-5-5  say hi")),
        "{}",
        stdout(&list)
    );

    let second = script(
        &dir,
        "2.json",
        &serde_json::json!([
            { "content": [{ "type": "text", "text": "again" }], "stop": "end_turn" }
        ]),
    );
    let out = chat(
        &dir,
        &[
            "--resume",
            &id,
            "--scripted",
            second.to_str().unwrap(),
            "more",
        ],
        "",
    );
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(text.starts_with(&format!("thread {id}")), "{text}");
    assert!(text.contains("\nagain\n"), "{text}");
}

#[test]
fn bad_scope_and_missing_openai_model_fail() {
    let dir = repo();
    let out = chat(&dir, &["--scope", "nope", "x"], "");
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("scope `nope` is not a folder")
    );
    let out = chat(&dir, &["--provider", "openai", "x"], "");
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("a model is required for the openai provider (use --model)")
    );
}

#[test]
fn provider_and_model_flags_override_env() {
    let dir = repo();
    let done = serde_json::json!([
        { "content": [{ "type": "text", "text": "done" }], "stop": "end_turn" }
    ]);
    let file = script(&dir, "s.json", &done);
    let env = [
        ("CONNOR_PROVIDER", "openrouter"),
        ("CONNOR_MODEL", "anthropic/claude-sonnet-5-5"),
    ];
    let scripted = ["--no-worktree", "--scripted", file.to_str().unwrap(), "hi"];
    let out = chat_env(&dir, &scripted, "", &env);
    assert!(
        stdout(&out)
            .lines()
            .next()
            .unwrap()
            .ends_with("openrouter anthropic/claude-sonnet-5-5"),
        "{}",
        stdout(&out)
    );
    let mut flags = vec!["--provider", "openai", "--model", "gpt-5-nano"];
    flags.extend(scripted);
    let out = chat_env(&dir, &flags, "", &env);
    let id = thread_id(&out);
    assert!(
        stdout(&out)
            .lines()
            .next()
            .unwrap()
            .ends_with("openai gpt-5-nano")
    );

    // `--resume` with `--model` moves the thread; the change is saved.
    let resume = [
        "--resume",
        &id,
        "--provider",
        "openrouter",
        "--model",
        "openai/gpt-5-nano",
        "--scripted",
        file.to_str().unwrap(),
        "again",
    ];
    let out = chat(&dir, &resume, "");
    // Another provider: the notice says what goes over (#544).
    assert!(
        stdout(&out).lines().nth(1).unwrap().starts_with(
            "! Moved from openai/gpt-5-nano to openrouter/openai/gpt-5-nano. The history goes over in full"
        ),
        "{}",
        stdout(&out)
    );
    assert!(
        stdout(&out)
            .lines()
            .next()
            .unwrap()
            .ends_with("openrouter openai/gpt-5-nano")
    );
    let listed = stdout(&chat(&dir, &["--list"], ""));
    assert!(
        listed.contains(&format!("{id}  openrouter openai/gpt-5-nano")),
        "{listed}"
    );
}

fn git_repo() -> connor_backend::scope::TestRepo {
    let dir = repo();
    std::fs::write(dir.join("b/keep.txt"), "").unwrap();
    for args in [
        &["init", "-q"][..],
        &["config", "user.email", "t@t"],
        &["config", "user.name", "t"],
        &["config", "commit.gpgsign", "false"],
        &["add", "-A"],
        &["commit", "-qm", "base"],
    ] {
        let out = Command::new("git")
            .args(args)
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}");
    }
    dir.canonical()
}

#[test]
fn threads_work_in_a_worktree_with_diff_and_remove() {
    let dir = git_repo();
    let file = script(&dir, "s.json", &write_then_done());
    let out = chat(
        &dir,
        &[
            "--scope",
            "b",
            "--scripted",
            file.to_str().unwrap(),
            "write",
        ],
        "",
    );
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    let id = thread_id(&out);
    let worktree = format!(".connor-state/worktrees/{id}");
    assert!(
        text.contains(&format!("worktree {worktree} · branch connor/{id}")),
        "{text}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join(&worktree).join("b/x.txt")).unwrap(),
        "hi"
    );
    assert!(!dir.join("b/x.txt").exists(), "main tree untouched");

    let diff = chat(&dir, &["--diff", &id], "");
    assert!(
        stdout(&diff).contains("1 file(s) changed\n  b/x.txt\n"),
        "{}",
        stdout(&diff)
    );

    let refused = chat(&dir, &["--remove-worktree", &id], "");
    assert_eq!(refused.status.code(), Some(2));
    assert!(dir.join(&worktree).is_dir());
    let removed = chat(&dir, &["--remove-worktree", &id, "--force"], "");
    assert_eq!(removed.status.code(), Some(0), "{}", stdout(&removed));
    assert!(!dir.join(&worktree).exists());

    let plain = chat(
        &dir,
        &["--no-worktree", "--scripted", file.to_str().unwrap(), "x"],
        "",
    );
    assert!(
        stdout(&plain).contains("worktree: none"),
        "{}",
        stdout(&plain)
    );
}

/// `connor chat` with every provider key and `CONNOR_REPLAY` removed.
fn chat_without_keys(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_connor"))
        .env_remove("CONNOR_PROVIDER")
        .env_remove("CONNOR_MODEL")
        .test_home(dir)
        .env_remove("CONNOR_REPLAY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        .arg("chat")
        .arg("--root")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn entries(dir: &Path) -> usize {
    std::fs::read_dir(dir).map_or(0, Iterator::count)
}

#[test]
fn missing_key_fails_before_any_thread_or_worktree() {
    let dir = git_repo();
    let out = chat_without_keys(&dir, &["hi"]);
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8(out.stderr.clone()).unwrap();
    assert!(err.contains("`ANTHROPIC_API_KEY` is not set"), "{err}");
    assert!(out.stdout.is_empty(), "{}", stdout(&out));
    assert_eq!(entries(&UserState::dir(&dir).join("threads")), 0);
    assert_eq!(entries(&dir.join(".connor-state/worktrees")), 0);

    let out = chat_without_keys(&dir, &["--provider", "openai", "--model", "gpt-5", "hi"]);
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(err.contains("`OPENAI_API_KEY` is not set"), "{err}");
}

#[test]
fn no_message_is_refused_and_starts_no_thread() {
    let dir = repo();
    let out = chat(&dir, &["--no-worktree"], "hello\n");
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(err.contains("a message is required"), "{err}");
    assert_eq!(entries(&UserState::dir(&dir).join("threads")), 0);
}

/// A fake `gh` that answers one issue (never the network).
#[cfg(unix)]
fn fake_gh(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("fake-gh");
    std::fs::write(
        &path,
        r#"#!/bin/sh
case "$2" in
'repos/{owner}/{repo}/issues/12') echo '{"title": "Login fails", "html_url": "https://github.com/o/r/issues/12", "body": "Steps: open the login page.", "pull_request": null}';;
*) echo "no fake for $2" >&2; exit 1;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[cfg(unix)]
#[test]
fn issue_starts_a_thread_with_the_issue_as_goal_and_first_message() {
    let dir = git_repo();
    let gh = fake_gh(&dir);
    let gh_env = [("CONNOR_GH", gh.to_str().unwrap())];
    let done = serde_json::json!([
        { "content": [{ "type": "text", "text": "on it" }], "stop": "end_turn" }
    ]);
    let file = script(&dir, "s.json", &done);
    let out = chat_env(
        &dir,
        &["--issue", "#12", "--scripted", file.to_str().unwrap()],
        "",
        &gh_env,
    );
    let text = stdout(&out);
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{text}{err}");
    let id = thread_id(&out);
    assert!(text.contains("branch connor/12-login-fails"), "{text}");
    let list = stdout(&chat(&dir, &["--list"], ""));
    assert!(
        list.contains(&format!("{id}  ")) && list.contains("#12 Login fails"),
        "{list}"
    );
    let log =
        std::fs::read_to_string(UserState::dir(&dir).join(format!("threads/{id}.jsonl"))).unwrap();
    assert!(
        log.contains("Steps: open the login page."),
        "first message: {log}"
    );

    // An API instance takes the issue; a CLI instance says that it does not.
    let home = connor_backend::scope::TestRepo::home_of(&dir).unwrap();
    let config = home.join(".connor");
    std::fs::create_dir_all(&config).unwrap();
    let instances = serde_json::json!({ "instances": {
        "team": { "driver": "openrouter-api", "keyEnv": "TEAM_KEY" },
        "work": { "driver": "claude-cli" }
    } });
    std::fs::write(config.join("providers.jsonc"), instances.to_string()).unwrap();
    let scripted = ["--scripted", file.to_str().unwrap()];
    let on = |instance: &str| {
        let args = ["--issue", "#12", "--instance", instance, "--model", "m/x"];
        chat_env(&dir, &[&args[..], &scripted].concat(), "", &gh_env)
    };
    let out = on("team");
    let text = format!("{}{}", stdout(&out), String::from_utf8_lossy(&out.stderr));
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(text.contains("openrouter:team m/x"), "{text}");
    let refused = "`--issue` does not work on the CLI instance `work`";
    let out = on("work");
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains(refused));
    let by_default = [gh_env[0], ("CONNOR_PROVIDER", "cli:work")];
    let out = chat_env(&dir, &["--issue", "#12", "and say why"], "", &by_default);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains(refused));

    let bad = chat_env(&dir, &["--issue", "nope"], "", &gh_env);
    assert_ne!(bad.status.code(), Some(0));
}

/// #648: a worktree starts from a commit, so the thread says which uncommitted spec
/// files of the main checkout it does not have.
#[test]
fn a_worktree_thread_warns_about_uncommitted_specs_of_the_main_checkout() {
    let dir = git_repo();
    std::fs::write(dir.join("b/.connor.md"), "# b\n").unwrap();
    let done = serde_json::json!([
        { "content": [{ "type": "text", "text": "done" }], "stop": "end_turn" }
    ]);
    let file = script(&dir, "s.json", &done);
    let out = chat(&dir, &["--scripted", file.to_str().unwrap(), "hi"], "");
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(
        text.contains("Warning: the main checkout has uncommitted spec changes"),
        "{text}"
    );
    assert!(text.contains("`b/.connor.md`"), "{text}");
    // It is in the thread log, once: a later turn does not repeat it.
    let id = thread_id(&out);
    let again = chat(
        &dir,
        &[
            "--resume",
            &id,
            "--scripted",
            file.to_str().unwrap(),
            "more",
        ],
        "",
    );
    assert_eq!(again.status.code(), Some(0), "{}", stdout(&again));
    let log = std::fs::read_to_string(UserState::dir(&dir).join(format!("threads/{id}.jsonl")));
    let log = log.unwrap_or_default();
    assert_eq!(log.matches("uncommitted spec changes").count(), 1, "{log}");
    // A thread in the main tree sees the files, so it gets no warning.
    let plain = chat(
        &dir,
        &["--no-worktree", "--scripted", file.to_str().unwrap(), "x"],
        "",
    );
    assert!(
        !stdout(&plain).contains("uncommitted spec"),
        "{}",
        stdout(&plain)
    );
}

/// #910: `connor` finds the threads an older version kept in the repo, once.
#[test]
fn threads_in_the_repo_move_to_the_home_folder_and_resume() {
    let dir = repo();
    let done = serde_json::json!([
        { "content": [{ "type": "text", "text": "hello" }], "stop": "end_turn" }
    ]);
    let file = script(&dir, "s.json", &done);
    let file = file.to_str().unwrap();
    let out = chat(&dir, &["--goal", "say hi", "--scripted", file, "hi"], "");
    assert_eq!(out.status.code(), Some(0), "{}", stdout(&out));
    let id = thread_id(&out);
    let data = UserState::dir(&dir);
    let old = dir.join(".connor-state/threads");
    std::fs::rename(
        data.join(format!("threads/{id}.jsonl")),
        old.join(format!("{id}.jsonl")),
    )
    .unwrap();
    std::fs::remove_dir_all(&data).unwrap();

    let list = chat(&dir, &["--list"], "");
    let err = String::from_utf8(list.stderr.clone()).unwrap();
    assert!(err.contains("moved 1 session file(s)"), "{err}");
    assert!(stdout(&list).contains(&id), "{}", stdout(&list));
    let again = chat(&dir, &["--resume", &id, "--scripted", file, "more"], "");
    assert_eq!(again.status.code(), Some(0), "{}", stdout(&again));
    assert!(!String::from_utf8_lossy(&again.stderr).contains("moved"));
    assert!(!old.join(format!("{id}.jsonl")).exists());
}

/// #910: what a deleted repo left is listed and removed; a repo in use needs `--force`.
#[test]
fn state_lists_and_removes_the_session_data_of_a_repo() {
    let outer = repo();
    let dir = outer.join("project");
    std::fs::create_dir_all(&dir).unwrap();
    let state = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_connor"))
            .test_home(&outer)
            .current_dir(&*outer)
            .arg("state")
            .args(args)
            .output()
            .unwrap()
    };
    assert_eq!(stdout(&state(&["list"])), "(no session data)\n");
    let data = UserState::ensure(&dir).unwrap();
    let name = data.file_name().unwrap().to_str().unwrap();
    let list = stdout(&state(&["list"]));
    assert!(list.starts_with(name) && !list.contains("(gone)"), "{list}");
    let refused = state(&["remove", name]);
    assert_eq!(refused.status.code(), Some(2));
    assert!(data.is_dir());
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(stdout(&state(&["list"])).contains("(gone)"));
    assert_eq!(state(&["remove", name]).status.code(), Some(0));
    assert!(!data.exists());
    assert_eq!(state(&["remove", "../x"]).status.code(), Some(2));
}
