//! Tests of the `delegate` MCP tool of CLI turns (`routes/cli_delegate.rs`), with a fake
//! thread host: the children's runs are states the test sets.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;

use super::*;
use crate::agent::{
    AgentThread, HostFuture, SpawnedThread, ThreadHeader, ThreadOrigin, ThreadSummary,
};
use crate::llm::{ContentBlock as LlmBlock, Message, Role};

/// Children's runs: `working` until the test ends them, or done at once with `auto`.
struct FakeHost {
    root: PathBuf,
    auto: bool,
    states: Mutex<HashMap<String, ThreadRunStatus>>,
    spawned: Mutex<Vec<String>>,
    signal: watch::Sender<u64>,
}

impl FakeHost {
    fn new(root: &Path, auto: bool) -> Arc<Self> {
        Arc::new(Self {
            root: root.to_path_buf(),
            auto,
            states: Mutex::default(),
            spawned: Mutex::default(),
            signal: watch::Sender::new(0),
        })
    }

    fn spawned(&self) -> Vec<String> {
        self.spawned.lock().unwrap().clone()
    }

    /// Ends the child's run with `reply` as its last message.
    fn finish(&self, id: &str, status: ThreadRunStatus, reply: &str) {
        let store = ThreadStore::new(&self.root);
        let (_, mut thread, saved) = store.load(id).unwrap();
        thread.messages.push(Message {
            role: Role::Assistant,
            content: vec![LlmBlock::Text {
                text: reply.to_string(),
            }],
            raw: None,
        });
        store.save(&mut thread, saved).unwrap();
        self.states.lock().unwrap().insert(id.to_string(), status);
        self.signal.send_modify(|v| *v += 1);
    }
}

impl ThreadHost for FakeHost {
    fn spawn(&self, spawn: ThreadSpawn) -> HostFuture<'_, Result<SpawnedThread, String>> {
        Box::pin(async move {
            ThreadStore::new(&self.root)
                .create(&spawn.header, &spawn.thread)
                .map_err(|err| err.to_string())?;
            let id = spawn.header.id.clone();
            self.states
                .lock()
                .unwrap()
                .insert(id.clone(), ThreadRunStatus::Working);
            self.spawned.lock().unwrap().push(id.clone());
            if self.auto {
                self.finish(&id, ThreadRunStatus::Done, "child done");
            }
            Ok(SpawnedThread {
                id,
                branch: None,
                model: "cli:fake/m".to_string(),
            })
        })
    }

    fn prompt(&self, _: &str, _: &str, _: String) -> HostFuture<'_, Result<(), String>> {
        Box::pin(async { Err("not used".to_string()) })
    }

    fn rows(&self) -> Result<Vec<ThreadSummary>, String> {
        let mut rows = ThreadStore::new(&self.root)
            .summaries()
            .map_err(|err| err.to_string())?;
        let states = self.states.lock().unwrap();
        for row in &mut rows {
            if let Some(status) = states.get(&row.header.id) {
                row.status = *status;
            }
        }
        Ok(rows)
    }

    fn changes(&self) -> watch::Receiver<u64> {
        self.signal.subscribe()
    }
}

/// Components `a`, `a/b`, `a/b/x`, `a/c`; a saved CLI thread `p` on `a` (delegated
/// `depth` levels deep).
fn repo(depth: usize) -> crate::scope::TestRepo {
    let repo = crate::scope::TestRepo::new("cli-delegate").canonical();
    for dir in ["a", "a/b", "a/b/x", "a/c"] {
        std::fs::create_dir_all(repo.join(dir)).unwrap();
        std::fs::write(repo.join(dir).join(".connor.jsonc"), "{}").unwrap();
    }
    let store = ThreadStore::new(&repo);
    let mut parent: Option<String> = None;
    for level in 0..=depth {
        let id = if level == depth {
            "p".to_string()
        } else {
            format!("up{level}")
        };
        let origin = match &parent {
            Some(parent) => ThreadOrigin::Delegated {
                parent: parent.clone(),
                call: "c".to_string(),
            },
            None => ThreadOrigin::default(),
        };
        let header = ThreadHeader {
            id: id.clone(),
            goal: String::new(),
            title: None,
            provider: "cli:fake".to_string(),
            model: "m".to_string(),
            effort: None,
            created_ms: 1,
            origin,
            worktree: None,
            archived: false,
            orchestrate: false,
            prompted_by_call: None,
        };
        store
            .create(
                &header,
                &AgentThread::new(id.clone(), "a".into(), String::new()),
            )
            .unwrap();
        parent = Some(id);
    }
    repo
}

fn turn(root: &Path, host: Arc<FakeHost>, wait: Duration) -> Arc<TurnDelegates> {
    Arc::new(TurnDelegates {
        host,
        main_root: root.to_path_buf(),
        thread_root: root.to_path_buf(),
        parent_id: "p".to_string(),
        parent_scope: "a".to_string(),
        cancel: RunCancel::new(),
        wait_limit: wait,
        calls: Mutex::default(),
        ended: Notify::new(),
    })
}

async fn call(turn: &TurnDelegates, component: &str) -> DelegateReply {
    turn.delegate(component, "do it", std::future::pending())
        .await
}

#[tokio::test]
async fn a_call_returns_the_childs_result_and_keeps_the_limits() {
    let repo = repo(0);
    let host = FakeHost::new(&repo, true);
    let turn = turn(&repo, Arc::clone(&host), DELEGATE_WAIT);
    let first = call(&turn, "a/b").await;
    assert!(!first.is_error, "{first:?}");
    assert!(first.text.starts_with("child done"), "{first:?}");
    let child = &host.spawned()[0];
    assert!(
        first
            .text
            .contains(&format!("[delegated] thread `{child}` on `a/b`: done")),
        "{first:?}"
    );
    // The child is a saved thread under the caller, its call an `mcp-` id.
    let header = ThreadStore::new(&repo).header(child).unwrap();
    match header.origin {
        ThreadOrigin::Delegated { parent, call } => {
            assert_eq!(parent, "p");
            assert!(call.starts_with("mcp-"), "{call}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(header.provider, "cli:fake");
    // Outside the scope, the scope itself: refused before any child starts.
    assert!(call(&turn, "b").await.is_error);
    assert!(call(&turn, "a").await.text.contains("your own scope"));
    assert!(!call(&turn, "a/c").await.is_error);
    assert!(!call(&turn, "a/b/x").await.is_error);
    let fourth = call(&turn, "a/c").await;
    assert!(
        fourth.text.contains("delegation limit reached"),
        "{fourth:?}"
    );
    assert_eq!(host.spawned().len(), 3);
}

#[tokio::test]
async fn the_depth_limit_holds() {
    let repo = repo(2);
    let host = FakeHost::new(&repo, true);
    let reply = call(&turn(&repo, Arc::clone(&host), DELEGATE_WAIT), "a/b").await;
    assert!(reply.text.contains("delegation depth limit"), "{reply:?}");
    assert!(host.spawned().is_empty());
}

#[tokio::test]
async fn overlapping_calls_run_one_after_the_other_and_the_call_blocks_until_the_child_ends() {
    let repo = repo(0);
    let host = FakeHost::new(&repo, false);
    let turn = turn(&repo, Arc::clone(&host), DELEGATE_WAIT);
    let outer = tokio::spawn({
        let turn = Arc::clone(&turn);
        async move { call(&turn, "a/b").await }
    });
    let inner = tokio::spawn({
        let turn = Arc::clone(&turn);
        async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            call(&turn, "a/b/x").await
        }
    });
    let apart = tokio::spawn({
        let turn = Arc::clone(&turn);
        async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            call(&turn, "a/c").await
        }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    // `a/c` does not overlap `a/b` and started; `a/b/x` waits for `a/b`.
    assert_eq!(host.spawned().len(), 2);
    assert!(
        !outer.is_finished(),
        "the call waits while the child runs or asks"
    );
    // A child that waits for the user's approval keeps the call waiting.
    let first = host.spawned()[0].clone();
    host.states
        .lock()
        .unwrap()
        .insert(first.clone(), ThreadRunStatus::Blocked);
    host.signal.send_modify(|v| *v += 1);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!outer.is_finished());
    host.finish(&first, ThreadRunStatus::Done, "outer done");
    assert!(outer.await.unwrap().text.starts_with("outer done"));
    tokio::time::sleep(Duration::from_millis(100)).await;
    let spawned = host.spawned();
    assert_eq!(spawned.len(), 3, "a/b/x started after a/b ended");
    host.finish(&spawned[1], ThreadRunStatus::Error, "c failed");
    let failed = apart.await.unwrap();
    assert!(
        failed.is_error && failed.text.contains(": failed"),
        "{failed:?}"
    );
    host.finish(&spawned[2], ThreadRunStatus::Done, "x done");
    assert!(!inner.await.unwrap().is_error);
}

#[tokio::test]
async fn a_timeout_a_stopped_turn_or_a_cancelled_call_is_interrupted_never_an_allow() {
    let repo = repo(0);
    let host = FakeHost::new(&repo, false);
    let short = turn(&repo, Arc::clone(&host), Duration::from_millis(100));
    let reply = call(&short, "a/b").await;
    let child = host.spawned()[0].clone();
    assert_eq!(
        reply,
        DelegateReply::error(format!("delegation interrupted; open thread {child}"))
    );
    let long = turn(&repo, Arc::clone(&host), DELEGATE_WAIT);
    let stopped = tokio::spawn({
        let long = Arc::clone(&long);
        async move { call(&long, "a/c").await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        CliStates::new(&repo).waiting_children("p"),
        vec![host.spawned()[1].clone()],
        "the wait is on disk while it lasts"
    );
    long.cancel.cancel();
    assert!(
        stopped
            .await
            .unwrap()
            .text
            .contains("delegation interrupted")
    );
    assert!(CliStates::new(&repo).waiting_children("p").is_empty());
    let cancelled = turn(&repo, Arc::clone(&host), DELEGATE_WAIT)
        .delegate("a/b/x", "t", tokio::time::sleep(Duration::from_millis(100)))
        .await;
    assert!(
        cancelled.text.contains("delegation interrupted"),
        "{cancelled:?}"
    );
}

#[test]
fn after_a_restart_the_next_turn_hears_the_wait_was_interrupted_once() {
    let repo = repo(0);
    let states = CliStates::new(&repo);
    states
        .set_waiting_children("p", &["k1".to_string()])
        .unwrap();
    let note = TurnDelegates::interrupted_note(&repo, "p").unwrap();
    assert!(
        note.contains("delegation interrupted; open thread k1"),
        "{note}"
    );
    assert_eq!(TurnDelegates::interrupted_note(&repo, "p"), None);
}

/// Sends one HTTP request to the server and returns the status code.
async fn post(url: &str, auth: Option<&str>, origin: Option<&str>) -> u16 {
    let rest = url.strip_prefix("http://").unwrap();
    let (host, path) = rest.split_once('/').unwrap();
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#;
    let mut request = format!(
        "POST /{path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if let Some(auth) = auth {
        request.push_str(&format!("Authorization: {auth}\r\n"));
    }
    if let Some(origin) = origin {
        request.push_str(&format!("Origin: {origin}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);
    let mut stream = tokio::net::TcpStream::connect(host).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await.unwrap();
    reply
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap()
}

#[tokio::test]
async fn the_server_is_on_localhost_and_needs_the_turns_secret() {
    let repo = repo(0);
    let host = FakeHost::new(&repo, true);
    let delegates = Arc::into_inner(turn(&repo, host, DELEGATE_WAIT)).unwrap();
    let server = DelegateServer::start(delegates).await.unwrap();
    let url = server.mcp.url.clone();
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
    let (name, secret) = &server.mcp.headers[0];
    assert_eq!(name, "Authorization");
    assert_eq!(post(&url, None, None).await, 401);
    assert_eq!(post(&url, Some("Bearer nope"), None).await, 401);
    assert_eq!(post(&url, Some(secret), None).await, 200);
    // A browser page cannot call it, even with the secret.
    assert_eq!(
        post(&url, Some(secret), Some("http://localhost:3001")).await,
        403
    );
    drop(server);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        tokio::net::TcpStream::connect(
            url.trim_start_matches("http://").split('/').next().unwrap()
        )
        .await
        .is_err()
    );
}
