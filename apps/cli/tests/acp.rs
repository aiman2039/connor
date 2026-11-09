#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test assertions may panic"
)]
//! `connor acp` over real stdio: a recorded model turn (no network) that asks for a write
//! outside the scope. Every stdout line must be a JSON-RPC message.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

fn repo(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("connor-acp-stdio-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::fs::create_dir_all(dir.join("b")).unwrap();
    std::fs::write(dir.join("AGENTS.md"), "Root rule: keep files short.\n").unwrap();
    std::fs::write(dir.join("a/f.txt"), "hello\n").unwrap();
    std::fs::write(dir.join("b/keep.txt"), "keep\n").unwrap();
    for args in [
        &["init", "-q"][..],
        &["add", "-A"],
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "-m",
            "init",
        ],
    ] {
        let status = Command::new("git")
            .args(args)
            .current_dir(&dir)
            .status()
            .unwrap();
        assert!(status.success());
    }
    dir.canonicalize().unwrap()
}

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../backend/tests/fixtures/replay/acp_write_outside_scope")
}

fn send(stdin: &mut impl Write, message: &Value) {
    writeln!(stdin, "{message}").unwrap();
    stdin.flush().unwrap();
}

/// `connor acp` with no trust from the environment and a home folder of its own. Sends
/// one `session/new` and one `session/load`, and returns the two responses.
fn sessions_without_ambient_trust(repo: &Path, home: &Path, extra_args: &[&str]) -> (Value, Value) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_connor"))
        .arg("acp")
        .args(extra_args)
        .env("CONNOR_PROVIDER", "anthropic")
        .env("CONNOR_MODEL", "recorded-model")
        .env("CONNOR_REPLAY", fixture())
        .env("HOME", home)
        .env_remove("CONNOR_RECORD")
        .env_remove("CONNOR_TRUST_REPO")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut next = || -> Value { serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap() };
    send(
        &mut stdin,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
                 "params": { "protocolVersion": 1, "clientCapabilities": {} } }),
    );
    assert_eq!(next()["result"]["protocolVersion"], 1);
    send(
        &mut stdin,
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "session/new",
                 "params": { "cwd": repo.join("a"), "mcpServers": [] } }),
    );
    let created = next();
    send(
        &mut stdin,
        &json!({ "jsonrpc": "2.0", "id": 3, "method": "session/load",
                 "params": { "sessionId": "missing", "cwd": repo.join("a"), "mcpServers": [] } }),
    );
    let loaded = next();
    drop(stdin);
    assert!(child.wait().unwrap().success());
    (created, loaded)
}

fn home(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("connor-acp-home-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".connor")).unwrap();
    dir.canonicalize().unwrap()
}

#[test]
fn an_untrusted_repo_gets_an_error_that_says_how_to_trust_it_and_nothing_runs() {
    let repo = repo("untrusted");
    let (created, loaded) = sessions_without_ambient_trust(&repo, &home("untrusted"), &[]);
    for response in [&created, &loaded] {
        let message = response["error"]["message"].as_str().unwrap();
        assert!(message.contains("not trusted"), "{response}");
        assert!(message.contains("--trust"), "{response}");
        assert!(message.contains("connor check"), "{response}");
    }
    assert!(!repo.join(".connor-state").exists());
}

#[test]
fn a_saved_trust_record_or_the_trust_flag_opens_a_session() {
    let repo_saved = repo("saved");
    let saved_home = home("saved");
    std::fs::write(
        saved_home.join(".connor/trusted-repos.json"),
        json!({ "repos": [repo_saved] }).to_string(),
    )
    .unwrap();
    let (created, _) = sessions_without_ambient_trust(&repo_saved, &saved_home, &[]);
    assert!(created["result"]["sessionId"].is_string(), "{created}");

    let repo_flag = repo("flag");
    let (created, _) = sessions_without_ambient_trust(&repo_flag, &home("flag"), &["--trust"]);
    assert!(created["result"]["sessionId"].is_string(), "{created}");
}

#[test]
fn prompt_with_permission_over_stdio() {
    let repo = repo("prompt");
    let mut child = Command::new(env!("CARGO_BIN_EXE_connor"))
        .arg("acp")
        .env("CONNOR_PROVIDER", "anthropic")
        .env("CONNOR_MODEL", "recorded-model")
        .env("CONNOR_REPLAY", fixture())
        .env_remove("CONNOR_RECORD")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut next = || -> Value {
        let line = lines.next().unwrap().unwrap();
        serde_json::from_str(&line).unwrap_or_else(|err| panic!("not JSON ({err}): {line}"))
    };

    send(
        &mut stdin,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
                 "params": { "protocolVersion": 1, "clientCapabilities": {} } }),
    );
    assert_eq!(next()["result"]["protocolVersion"], 1);
    send(
        &mut stdin,
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "session/new",
                 "params": { "cwd": repo.join("a"), "mcpServers": [] } }),
    );
    let session = next()["result"]["sessionId"].as_str().unwrap().to_string();
    send(
        &mut stdin,
        &json!({ "jsonrpc": "2.0", "id": 3, "method": "session/prompt",
                 "params": { "sessionId": session,
                             "prompt": [{ "type": "text", "text": "Create b/new.txt." }] } }),
    );
    let mut kinds = Vec::new();
    let stop = loop {
        let message = next();
        assert_eq!(message["jsonrpc"], "2.0");
        match message["method"].as_str() {
            Some("session/request_permission") => {
                send(
                    &mut stdin,
                    &json!({ "jsonrpc": "2.0", "id": message["id"],
                             "result": { "outcome": { "outcome": "selected", "optionId": "allow_once" } } }),
                );
            }
            Some("session/update") => {
                kinds.push(
                    message["params"]["update"]["sessionUpdate"]
                        .as_str()
                        .unwrap()
                        .to_string(),
                );
            }
            _ => {
                assert_eq!(message["id"], 3, "{message}");
                break message["result"]["stopReason"].clone();
            }
        }
    };
    drop(stdin);
    assert!(child.wait().unwrap().success());

    assert_eq!(stop, "end_turn");
    for kind in ["tool_call", "tool_call_update", "agent_message_chunk"] {
        assert!(kinds.iter().any(|k| k == kind), "{kind} missing: {kinds:?}");
    }
}
