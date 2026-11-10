use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::json;
use tokio::sync::watch;

use super::*;
use crate::agent::AttentionHelpers;
use crate::agent::thread::ToolStep;
use crate::agent::thread_host::{HostFuture, SpawnedThread};
use crate::llm::{Message, ModelResponse, Role, ScriptedClient, Usage};

/// A host that saves children in the test repo and reports the states the test sets.
struct FakeHost {
    root: PathBuf,
    /// The state each listed thread reports (else the saved one).
    states: Mutex<HashMap<String, ThreadRunStatus>>,
    /// The state a new child starts in.
    start: ThreadRunStatus,
    signal: watch::Sender<u64>,
    prompts: Mutex<Vec<String>>,
}

impl FakeHost {
    fn new(root: &Path, start: ThreadRunStatus) -> Arc<Self> {
        Arc::new(Self {
            root: root.to_path_buf(),
            states: Mutex::default(),
            start,
            signal: watch::Sender::new(0),
            prompts: Mutex::default(),
        })
    }

    /// Sets a thread's state and signals the change.
    fn set(&self, id: &str, status: ThreadRunStatus) {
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
            self.states
                .lock()
                .unwrap()
                .insert(spawn.header.id.clone(), self.start);
            self.prompts.lock().unwrap().push(spawn.prompt);
            Ok(SpawnedThread {
                id: spawn.header.id,
                branch: None,
            })
        })
    }

    fn prompt(&self, id: &str, prompt: String) -> HostFuture<'_, Result<(), String>> {
        let id = id.to_string();
        Box::pin(async move {
            self.states.lock().unwrap().insert(id.clone(), self.start);
            self.prompts.lock().unwrap().push(format!("{id}: {prompt}"));
            Ok(())
        })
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

/// Components `a`, `a/c`, `b`, `c1` … `c6` and the root.
fn repo() -> crate::scope::TestRepo {
    let dir = crate::scope::TestRepo::new("lead-test").canonical();
    for folder in ["a", "a/c", "b", "c1", "c2", "c3", "c4", "c5", "c6"] {
        std::fs::create_dir_all(dir.join(folder)).unwrap();
        std::fs::write(dir.join(folder).join(".connor.jsonc"), "{}\n").unwrap();
    }
    std::fs::write(dir.join(".connor.jsonc"), "{}\n").unwrap();
    dir
}

fn header(id: &str, origin: ThreadOrigin, orchestrate: bool) -> ThreadHeader {
    ThreadHeader {
        id: id.to_string(),
        goal: "g".to_string(),
        title: None,
        provider: "anthropic".to_string(),
        model: "m".to_string(),
        effort: Some("high".to_string()),
        created_ms: 1,
        origin,
        worktree: None,
        archived: false,
        orchestrate,
    }
}

fn spawned(parent: &str) -> ThreadOrigin {
    ThreadOrigin::Spawned {
        parent: parent.to_string(),
        call: "s0".to_string(),
    }
}

fn reply(blocks: Vec<ContentBlock>, stop: StopReason) -> ModelResponse {
    ModelResponse {
        message: Message {
            role: Role::Assistant,
            content: blocks,
            raw: None,
        },
        stop,
        usage: Usage::default(),
        notices: Vec::new(),
    }
}

fn text(t: &str) -> ModelResponse {
    reply(
        vec![ContentBlock::Text {
            text: t.to_string(),
        }],
        StopReason::EndTurn,
    )
}

/// One model turn with these tool calls `(id, name, input)`.
fn calls(list: Vec<(String, &str, Value)>) -> ModelResponse {
    let blocks = list
        .into_iter()
        .map(|(id, name, input)| ContentBlock::ToolUse {
            id,
            name: name.to_string(),
            input,
        })
        .collect();
    reply(blocks, StopReason::ToolUse)
}

fn prompt_call(id: &str, child: &str) -> (String, &'static str, Value) {
    (
        id.to_string(),
        "prompt_thread",
        json!({ "id": child, "prompt": "next" }),
    )
}

fn spawn_call(id: &str, component: &str) -> (String, &'static str, Value) {
    (
        id.to_string(),
        "spawn_thread",
        json!({ "component": component, "goal": format!("work on {component}"), "prompt": "do it" }),
    )
}

/// A saved lead thread (scope `.`) and the run's parts.
struct Lead {
    root: PathBuf,
    _dir: crate::scope::TestRepo,
    client: ModelClient,
    config: HarnessConfig,
    thread: AgentThread,
    events: Vec<AgentEvent>,
}

impl Lead {
    fn new(responses: Vec<ModelResponse>) -> Self {
        Self::with_header(responses, header("lead", ThreadOrigin::Root, true))
    }

    fn with_header(responses: Vec<ModelResponse>, header: ThreadHeader) -> Self {
        let dir = repo();
        let thread = AgentThread::new(header.id.clone(), ".".to_string(), "lead".to_string());
        ThreadStore::new(&dir).create(&header, &thread).unwrap();
        Self {
            root: dir.to_path_buf(),
            _dir: dir,
            client: ModelClient::Scripted(ScriptedClient::new(responses)),
            config: HarnessConfig::default(),
            thread,
            events: Vec::new(),
        }
    }

    async fn send(&mut self, host: Option<&dyn ThreadHost>) -> RunEnd {
        let runner = AgentRunner {
            client: &self.client,
            workspace_root: &self.root,
            config: &self.config,
            model: "m",
            limits: crate::agent::limits::RunLimits {
                max_tokens: 1000,
                max_steps: 4,
                compact_at_tokens: 0,
            },
            saver: None,
            threads: host,
        };
        let events = &mut self.events;
        runner
            .send(&mut self.thread, "go", &mut |e| events.push(e))
            .await
            .unwrap()
    }

    /// Each tool result `(content, is_error)`, in order.
    fn results(&self) -> Vec<(String, bool)> {
        self.events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::ToolResult {
                    content, is_error, ..
                } => Some((content.clone(), *is_error)),
                _ => None,
            })
            .collect()
    }

    fn requests(&self) -> Vec<crate::llm::RecordedRequest> {
        match &self.client {
            ModelClient::Scripted(s) => s.requests(),
            _ => unreachable!(),
        }
    }

    fn children(&self) -> Vec<ThreadHeader> {
        ThreadStore::new(&self.root)
            .list()
            .unwrap()
            .into_iter()
            .filter(|h| h.origin.is_spawned())
            .collect()
    }

    /// Saves a child of the lead on `scope`.
    fn child(&self, id: &str, scope: &str, pending: Option<Approval>) {
        let mut thread = AgentThread::new(id.to_string(), scope.to_string(), "g".to_string());
        if let Some(approval) = pending {
            let step = ToolStep {
                head: ToolCall {
                    id: "w1".to_string(),
                    name: "write_file".to_string(),
                    input: json!({ "path": "a/x", "content": "x" }),
                },
                rest: Vec::new(),
                results: Vec::new(),
                ahead: Vec::new(),
            };
            thread.pending = Some(Pending::step(step, approval, None));
        }
        ThreadStore::new(&self.root)
            .create(&header(id, spawned("lead"), false), &thread)
            .unwrap();
    }
}

#[tokio::test]
async fn only_a_lead_in_a_host_gets_the_thread_tools() {
    let names = |lead: &Lead| lead.requests()[0].tool_names.clone();
    let list = || calls(vec![("l1".to_string(), "list_threads", json!({}))]);

    let mut lead = Lead::new(vec![list(), text("ok")]);
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    lead.send(Some(&*host)).await;
    for tool in THREAD_TOOLS {
        assert!(names(&lead).iter().any(|n| n == tool), "{tool} offered");
    }
    assert_eq!(
        lead.results(),
        [("you have not started any thread".to_string(), false)]
    );

    // No host (`connor chat`, `connor tui`, ACP): no tools, and a call is refused.
    let mut lead = Lead::new(vec![list(), text("ok")]);
    lead.send(None).await;
    assert!(!names(&lead).iter().any(|n| n == "spawn_thread"));
    assert!(lead.results()[0].1);
    assert!(lead.results()[0].0.contains("only in `connor serve`"));

    // Orchestrate off: the model cannot turn it on.
    let mut lead = Lead::with_header(
        vec![list(), text("ok")],
        header("lead", ThreadOrigin::Root, false),
    );
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    lead.send(Some(&*host)).await;
    assert!(!names(&lead).iter().any(|n| n == "list_threads"));
    assert!(lead.results()[0].0.contains("not a lead"));
}

#[tokio::test]
async fn a_spawned_child_cannot_start_threads() {
    // Depth 1: even with the flag on a child's header, it is not a lead.
    let mut child = Lead::with_header(
        vec![calls(vec![spawn_call("s1", "a")]), text("ok")],
        header("kid", spawned("lead"), true),
    );
    let host = FakeHost::new(&child.root, ThreadRunStatus::Working);
    child.send(Some(&*host)).await;
    assert!(
        !child.requests()[0]
            .tool_names
            .iter()
            .any(|n| n == "spawn_thread")
    );
    let (content, is_error) = &child.results()[0];
    assert!(is_error);
    assert!(content.contains("depth limit (1)"), "{content}");
    assert!(child.children().iter().all(|h| h.id == "kid"));
}

#[tokio::test]
async fn spawn_thread_saves_a_child_on_the_leads_model_and_a_replay_makes_no_second() {
    let mut lead = Lead::new(vec![
        calls(vec![spawn_call("s1", "a")]),
        calls(vec![spawn_call("s1", "a")]),
        text("ok"),
    ]);
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    assert_eq!(
        lead.send(Some(&*host)).await,
        RunEnd::Done(StopReason::EndTurn)
    );
    let results = lead.results();
    assert!(!results[0].1, "{}", results[0].0);
    assert!(results[0].0.starts_with("started thread"));
    assert!(results[1].0.contains("already started by this call"));
    let children = lead.children();
    assert_eq!(children.len(), 1);
    let child = &children[0];
    assert_eq!(
        child.origin,
        ThreadOrigin::Spawned {
            parent: "lead".to_string(),
            call: "s1".to_string(),
        }
    );
    assert_eq!(
        (child.model.as_str(), child.effort.as_deref()),
        ("m", Some("high"))
    );
    assert!(!child.orchestrate, "a child is never a lead");
    let (_, thread, _) = ThreadStore::new(&lead.root).load(&child.id).unwrap();
    assert_eq!(thread.scope, "a");
    assert_eq!(*host.prompts.lock().unwrap(), ["do it"]);
}

#[tokio::test]
async fn a_sixth_working_child_is_refused() {
    let batch = (1..=6)
        .map(|n| spawn_call(&format!("s{n}"), &format!("c{n}")))
        .collect();
    let mut lead = Lead::new(vec![calls(batch), text("ok")]);
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    lead.send(Some(&*host)).await;
    let results = lead.results();
    assert!(results[..5].iter().all(|(_, err)| !err));
    assert!(results[5].1);
    assert!(results[5].0.contains("at most 5"), "{}", results[5].0);
    assert_eq!(lead.children().len(), 5);
}

#[tokio::test]
async fn at_most_ten_spawn_calls_per_turn() {
    // Children that end at once neither count toward the cap nor overlap.
    let batch = (1..=11)
        .map(|n| spawn_call(&format!("s{n}"), "a"))
        .collect();
    let mut lead = Lead::new(vec![calls(batch), text("ok")]);
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Idle);
    lead.send(Some(&*host)).await;
    let results = lead.results();
    assert!(results[..10].iter().all(|(_, err)| !err));
    assert!(results[10].1);
    assert!(results[10].0.contains("at most 10"), "{}", results[10].0);
    assert_eq!(lead.children().len(), 10);
}

#[tokio::test]
async fn an_overlapping_active_child_is_refused() {
    let mut lead = Lead::new(vec![
        calls(vec![
            spawn_call("s1", "a"),
            spawn_call("s2", "a/c"),
            spawn_call("s3", "."),
            spawn_call("s4", "b"),
        ]),
        text("ok"),
    ]);
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    lead.send(Some(&*host)).await;
    let results = lead.results();
    let first = lead
        .children()
        .into_iter()
        .find(|h| matches!(&h.origin, ThreadOrigin::Spawned { call, .. } if call == "s1"))
        .unwrap();
    assert!(!results[0].1);
    for refused in &results[1..3] {
        assert!(refused.1);
        assert!(refused.0.contains("overlaps"), "{}", refused.0);
        assert!(refused.0.contains(&first.id), "names the child");
    }
    assert!(!results[3].1, "`b` does not overlap `a`");
}

#[tokio::test]
async fn plan_mode_refuses_spawn_thread_and_keeps_the_reads() {
    let mut lead = Lead::new(vec![
        calls(vec![
            spawn_call("s1", "a"),
            ("l1".to_string(), "list_threads", json!({})),
            prompt_call("p1", "kid"),
        ]),
        text("ok"),
    ]);
    lead.thread.plan = true;
    lead.child("kid", "b", None);
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    host.set("kid", ThreadRunStatus::Done);
    lead.send(Some(&*host)).await;
    let results = lead.results();
    assert!(results[0].1);
    assert!(results[0].0.contains("plan mode is on"), "{}", results[0].0);
    assert!(!results[1].1, "{}", results[1].0);
    assert!(results[2].1);
    assert!(results[2].0.contains("plan mode is on"), "{}", results[2].0);
    assert!(lead.children().iter().all(|h| h.id == "kid"));
    assert!(host.prompts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_blocked_child_stays_blocked_and_its_request_never_reaches_the_lead() {
    let mut lead = Lead::new(vec![
        calls(vec![
            ("l1".to_string(), "list_threads", json!({})),
            ("r1".to_string(), "read_thread", json!({ "id": "kid" })),
            (
                "w1".to_string(),
                "wait_threads",
                json!({ "ids": ["kid"], "timeout_secs": 5 }),
            ),
        ]),
        text("ok"),
    ]);
    let approval = Approval::Write {
        path: "a/x".to_string(),
        reason: "r".to_string(),
    };
    lead.child("kid", "a", Some(approval.clone()));
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    assert_eq!(
        lead.send(Some(&*host)).await,
        RunEnd::Done(StopReason::EndTurn),
        "the lead runs on"
    );
    assert!(lead.thread.pending.is_none());
    assert!(
        !lead
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::PermissionRequest { .. })),
        "no request reaches the lead"
    );
    let results = lead.results();
    assert!(results.iter().all(|(_, err)| !err), "{results:?}");
    for (content, _) in &results {
        assert!(content.contains("blocked"), "{content}");
        assert!(content.contains("a write to `a/x`"), "{content}");
    }
    assert!(results[2].0.contains("you cannot answer it"));
    let store = ThreadStore::new(&lead.root);
    let (_, kid, _) = store.load("kid").unwrap();
    assert_eq!(kid.pending.as_ref().map(Pending::approval), Some(&approval));

    // A blocked spawned child does not mark the lead blocked.
    let mut rows = store.summaries().unwrap();
    AttentionHelpers::roll_up(&mut rows);
    let status = |id: &str| rows.iter().find(|r| r.header.id == id).unwrap().status;
    assert_eq!(status("kid"), ThreadRunStatus::Blocked);
    assert_ne!(status("lead"), ThreadRunStatus::Blocked);
}

#[tokio::test]
async fn wait_threads_wakes_on_a_state_change_and_makes_no_model_call() {
    let mut lead = Lead::new(vec![
        calls(vec![(
            "w1".to_string(),
            "wait_threads",
            json!({ "until": "all", "timeout_secs": 900 }),
        )]),
        text("ok"),
    ]);
    lead.child("kid", "a", None);
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    host.set("kid", ThreadRunStatus::Working);
    let later = Arc::clone(&host);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        later.set("kid", ThreadRunStatus::Done);
    });
    let started = Instant::now();
    lead.send(Some(&*host)).await;
    // The tick is 5 s: an earlier end came from the change signal.
    assert!(started.elapsed() < Duration::from_secs(4));
    let results = lead.results();
    assert!(results[0].0.starts_with("wait ended"), "{}", results[0].0);
    assert!(results[0].0.contains("`kid` done"), "{}", results[0].0);
    assert_eq!(lead.requests().len(), 2, "no model call while waiting");
    // The frontends' status line: "waiting on 1 thread", before the result.
    let waiting = lead
        .events
        .iter()
        .position(|e| {
            *e == AgentEvent::ThreadsWaiting {
                tool_call_id: "w1".to_string(),
                threads: 1,
            }
        })
        .expect("a waiting event");
    let result = lead
        .events
        .iter()
        .position(|e| matches!(e, AgentEvent::ToolResult { .. }))
        .unwrap();
    assert!(waiting < result);
    assert!(!lead.events[waiting].is_notice(), "display only, not saved");
}

#[tokio::test]
async fn a_cancel_ends_the_wait() {
    let mut lead = Lead::new(vec![
        calls(vec![("w1".to_string(), "wait_threads", json!({}))]),
        text("ok"),
    ]);
    lead.child("kid", "a", None);
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    host.set("kid", ThreadRunStatus::Working);
    let cancel = RunCancel::new();
    lead.thread.cancel = Some(cancel.clone());
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        cancel.cancel();
    });
    let started = Instant::now();
    assert_eq!(lead.send(Some(&*host)).await, RunEnd::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(4));
    assert!(lead.results()[0].1);
    assert_eq!(lead.requests().len(), 1);
}

#[tokio::test]
async fn prompt_thread_runs_a_stopped_child_and_refuses_a_working_blocked_or_other_thread() {
    let mut lead = Lead::new(vec![
        calls(vec![
            prompt_call("p1", "done"),
            prompt_call("p2", "busy"),
            prompt_call("p3", "asks"),
            prompt_call("p4", "other"),
        ]),
        text("ok"),
    ]);
    lead.child("done", "a", None);
    lead.child("busy", "b", None);
    let approval = Approval::Write {
        path: "c1/x".to_string(),
        reason: "r".to_string(),
    };
    lead.child("asks", "c1", Some(approval));
    // A root thread the lead did not start.
    let other = AgentThread::new("other".to_string(), "c2".to_string(), "g".to_string());
    ThreadStore::new(&lead.root)
        .create(&header("other", ThreadOrigin::Root, false), &other)
        .unwrap();
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    host.set("done", ThreadRunStatus::Done);
    host.set("busy", ThreadRunStatus::Working);
    host.set("asks", ThreadRunStatus::Blocked);
    host.set("other", ThreadRunStatus::Done);
    lead.send(Some(&*host)).await;
    let results = lead.results();
    assert!(!results[0].1, "{}", results[0].0);
    assert!(results[0].0.starts_with("sent the prompt to thread `done`"));
    assert!(results[1].1);
    assert!(results[1].0.contains("is working"), "{}", results[1].0);
    assert!(results[2].1);
    assert!(
        results[2].0.contains("a write to `c1/x`") && results[2].0.contains("you cannot answer it"),
        "{}",
        results[2].0
    );
    assert!(results[3].1);
    assert!(
        results[3].0.contains("not a thread you started"),
        "{}",
        results[3].0
    );
    assert_eq!(*host.prompts.lock().unwrap(), ["done: next"]);
    // The blocked child's request is still the user's.
    let (_, asks, _) = ThreadStore::new(&lead.root).load("asks").unwrap();
    assert!(asks.pending.is_some());
}

#[tokio::test]
async fn prompt_thread_counts_toward_the_spawn_limits() {
    // Ten prompts use the turn's ten calls: the spawn after them is refused.
    let mut batch: Vec<_> = (1..=10)
        .map(|n| prompt_call(&format!("p{n}"), "kid"))
        .collect();
    batch.push(spawn_call("s1", "b"));
    let mut lead = Lead::new(vec![calls(batch), text("ok")]);
    lead.child("kid", "a", None);
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Idle);
    host.set("kid", ThreadRunStatus::Idle);
    lead.send(Some(&*host)).await;
    let results = lead.results();
    assert!(results[..10].iter().all(|(_, err)| !err), "{results:?}");
    assert!(results[10].1);
    assert!(results[10].0.contains("at most 10"), "{}", results[10].0);

    // Five working children: a sixth that would run again is refused.
    let mut lead = Lead::new(vec![calls(vec![prompt_call("p1", "kid")]), text("ok")]);
    lead.child("kid", "a", None);
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    host.set("kid", ThreadRunStatus::Done);
    for n in 1..=5 {
        let id = format!("w{n}");
        lead.child(&id, &format!("c{n}"), None);
        host.set(&id, ThreadRunStatus::Working);
    }
    lead.send(Some(&*host)).await;
    let (content, is_error) = &lead.results()[0];
    assert!(is_error);
    assert!(content.contains("at most 5"), "{content}");
    assert!(host.prompts.lock().unwrap().is_empty());
}
