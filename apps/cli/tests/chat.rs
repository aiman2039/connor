#![allow(clippy::unwrap_used, reason = "test assertions may panic")]
//! End-to-end runs of `connor chat` with scripted model turns (no network).

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

fn repo() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "connor-chat-test-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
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

/// `connor chat` with its stdin kept open, so it stays in the session. Returns once the
/// session has started, so the child holds the thread until it is killed.
fn waiting_chat(dir: &Path, args: &[&str]) -> Child {
    let mut child = Command::new(env!("CARGO_BIN_EXE_connor"))
        .env_remove("CONNOR_PROVIDER")
        .env_remove("CONNOR_MODEL")
        .arg("chat")
        .arg("--root")
        .arg(dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut first_line = String::new();
    BufReader::new(child.stdout.as_mut().unwrap())
        .read_line(&mut first_line)
        .unwrap();
    assert!(first_line.starts_with("thread "), "{first_line}");
    child
}

#[test]
fn two_processes_cannot_write_one_thread() {
    let dir = repo();
    let file = script(
        &dir,
        "s.json",
        &serde_json::json!([{ "content": [{ "type": "text", "text": "done" }],
                              "stop": "end_turn" }]),
    );
    let script_arg = file.to_str().unwrap();
    let out = chat(
        &dir,
        &["--no-worktree", "--scripted", script_arg, "hello"],
        "",
    );
    assert_eq!(out.status.code(), Some(0), "{}", stdout(&out));
    let id = thread_id(&out);
    let log = dir.join(format!(".connor-state/threads/{id}.jsonl"));

    let mut first = waiting_chat(&dir, &["--resume", &id, "--scripted", script_arg]);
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
fn filed_change_requests_are_shown_and_listed() {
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
    let listed = chat(&dir, &["--requests"], "");
    let listed = stdout(&listed);
    assert!(listed.contains("`b`  Add y  (from thread "), "{listed}");
    assert!(listed.contains("    a needs y"), "{listed}");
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
        dir.join(format!(".connor-state/threads/{id}.jsonl"))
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

fn git_repo() -> PathBuf {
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
    dir.canonicalize().unwrap()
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

/// Writes an open change request for component `b` (with a `.connor.jsonc`).
fn open_request(dir: &Path, id: &str, title: &str) {
    std::fs::write(dir.join("b/.connor.jsonc"), "{}").unwrap();
    let requests = dir.join(".connor-state/requests");
    std::fs::create_dir_all(&requests).unwrap();
    let request = serde_json::json!({
        "id": id, "created_ms": 1, "from_thread": "t0", "from_scope": "a",
        "component": "b", "title": title, "details": "a needs y", "status": "open"
    });
    std::fs::write(requests.join(format!("{id}.json")), request.to_string()).unwrap();
}

fn request_file(dir: &Path, id: &str) -> serde_json::Value {
    let path = dir.join(format!(".connor-state/requests/{id}.json"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn thread_log(dir: &Path, id: &str) -> String {
    std::fs::read_to_string(dir.join(format!(".connor-state/threads/{id}.jsonl"))).unwrap()
}

/// The thread id from an `accepted change request … → thread <id>` line.
fn accepted_thread(text: &str) -> String {
    text.lines()
        .find(|l| l.contains("accepted change request "))
        .and_then(|l| l.rsplit("→ thread ").next())
        .unwrap()
        .to_string()
}

#[test]
fn accept_request_opens_a_scoped_thread_with_the_note() {
    let dir = repo();
    open_request(&dir, "r1", "Add y");
    let done = serde_json::json!([
        { "content": [{ "type": "text", "text": "on it" }], "stop": "end_turn" }
    ]);
    let file = script(&dir, "s.json", &done);
    let out = chat(
        &dir,
        &[
            "--accept-request",
            "r1",
            "--scripted",
            file.to_str().unwrap(),
            "go",
        ],
        "",
    );
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    let id = accepted_thread(&text);
    assert!(
        text.starts_with(&format!(
            "accepted change request r1 for `b`: Add y → thread {id}\nthread {id} · scope `b` · anthropic claude-opus-5-5\nworktree: none"
        )),
        "{text}"
    );
    assert!(text.contains("\non it\n"), "{text}");
    let request = request_file(&dir, "r1");
    assert_eq!(request["status"], "accepted");
    assert_eq!(request["thread_id"], serde_json::json!(id));
    let log = thread_log(&dir, &id);
    assert!(
        log.contains(
            "[context] Change request `r1` from thread `t0` (scope `a`): Add y\\na needs y"
        ),
        "{log}"
    );
    assert!(log.contains(r#""goal":"Add y""#), "{log}");

    // Not open any more, or unknown: refused.
    let again = chat(&dir, &["--accept-request", "r1", "x"], "");
    assert_eq!(again.status.code(), Some(2));
    let err = String::from_utf8(again.stderr).unwrap();
    assert!(err.contains("change request `r1` is not open"), "{err}");
    let unknown = chat(&dir, &["--accept-request", "nope", "x"], "");
    assert_eq!(unknown.status.code(), Some(2));
    let err = String::from_utf8(unknown.stderr).unwrap();
    assert!(err.contains("change request `nope` not found"), "{err}");
}

#[test]
fn dismiss_request_closes_it_once() {
    let dir = repo();
    open_request(&dir, "r2", "Drop z");
    let out = chat(&dir, &["--dismiss-request", "r2"], "");
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert_eq!(text, "dismissed change request r2 for `b`: Drop z\n");
    assert_eq!(request_file(&dir, "r2")["status"], "dismissed");
    let again = chat(&dir, &["--dismiss-request", "r2"], "");
    assert_eq!(again.status.code(), Some(2));
    assert!(
        String::from_utf8(again.stderr)
            .unwrap()
            .contains("change request `r2` is not open")
    );
    let accept = chat(&dir, &["--accept-request", "r2", "x"], "");
    assert_eq!(accept.status.code(), Some(2));
    assert_eq!(
        stdout(&chat(&dir, &["--requests"], "")),
        "no open change requests\n"
    );
}

#[test]
fn session_commands_list_accept_and_dismiss_requests() {
    let dir = repo();
    open_request(&dir, "r3", "Add y");
    open_request(&dir, "r4", "Drop z");
    let done = serde_json::json!([
        { "content": [{ "type": "text", "text": "on it" }], "stop": "end_turn" }
    ]);
    let file = script(&dir, "s.json", &done);
    let out = chat(
        &dir,
        &[
            "--scope",
            "a",
            "--no-worktree",
            "--scripted",
            file.to_str().unwrap(),
        ],
        "/requests\n/dismiss r4\n/dismiss r4\n/accept r3\ngo\n/accept r3\n/requests\n",
    );
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    let first = thread_id(&out);
    assert!(text.contains("r3  `b`  Add y  (from thread t0"), "{text}");
    assert!(text.contains("r4  `b`  Drop z  (from thread t0"), "{text}");
    assert!(
        text.contains("dismissed change request r4 for `b`: Drop z\n"),
        "{text}"
    );
    assert!(
        text.contains("! change request `r4` is not open\n"),
        "{text}"
    );
    let id = accepted_thread(&text);
    assert_ne!(id, first);
    assert!(
        text.contains(&format!(
            "thread {id} · scope `b` · anthropic claude-opus-5-5\nworktree: none"
        )),
        "{text}"
    );
    assert!(text.contains("\non it\n"), "{text}");
    assert!(
        text.contains("! change request `r3` is not open\n"),
        "{text}"
    );
    assert!(text.contains("no open change requests\n"), "{text}");
    assert_eq!(request_file(&dir, "r3")["thread_id"], serde_json::json!(id));
    assert_eq!(request_file(&dir, "r4")["status"], "dismissed");
    let log = thread_log(&dir, &id);
    assert!(log.contains("[context] Change request `r3`"), "{log}");
    assert!(log.contains("on it"), "{log}");
}

/// `connor chat` with every provider key and `CONNOR_REPLAY` removed.
fn chat_without_keys(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_connor"))
        .env_remove("CONNOR_PROVIDER")
        .env_remove("CONNOR_MODEL")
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
    assert_eq!(entries(&dir.join(".connor-state/threads")), 0);
    assert_eq!(entries(&dir.join(".connor-state/worktrees")), 0);

    let out = chat_without_keys(&dir, &["--provider", "openai", "--model", "gpt-5", "hi"]);
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(err.contains("`OPENAI_API_KEY` is not set"), "{err}");

    // Accepting a change request: the request stays open.
    open_request(&dir, "r5", "Add y");
    let out = chat_without_keys(&dir, &["--accept-request", "r5", "go"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(request_file(&dir, "r5")["status"], "open");
    assert_eq!(entries(&dir.join(".connor-state/threads")), 0);
    assert_eq!(entries(&dir.join(".connor-state/worktrees")), 0);
}
