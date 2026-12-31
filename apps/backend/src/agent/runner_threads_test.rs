use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::json;
use tokio::sync::watch;

use super::*;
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
    /// The estimated cost (micro-USD) each listed thread reports.
    costs: Mutex<HashMap<String, u64>>,
    /// The `from_branch` of each spawn, in order.
    froms: Mutex<Vec<Option<String>>>,
    /// The pool `thread_options` reads (#782).
    pool: Option<crate::llm::ModelPool>,
    /// The host runs CLI threads (#783).
    cli: bool,
    /// The threads `cancel` was called on.
    cancels: Mutex<Vec<String>>,
}

impl FakeHost {
    fn new(root: &Path, start: ThreadRunStatus) -> Arc<Self> {
        Arc::new(Self {
            root: root.to_path_buf(),
            states: Mutex::default(),
            start,
            signal: watch::Sender::new(0),
            prompts: Mutex::default(),
            costs: Mutex::default(),
            froms: Mutex::default(),
            pool: None,
            cli: false,
            cancels: Mutex::default(),
        })
    }

    /// A host that runs CLI threads, as `connor tui` does.
    fn with_cli(root: &Path) -> Arc<Self> {
        let mut host = Arc::into_inner(Self::new(root, ThreadRunStatus::Done)).unwrap();
        host.cli = true;
        Arc::new(host)
    }

    /// A host whose pool has a key for Anthropic only.
    fn with_anthropic_key(root: &Path) -> Arc<Self> {
        let pool = crate::llm::ModelPool::offline();
        let client = ModelClient::Scripted(ScriptedClient::new(Vec::new()));
        pool.insert(crate::llm::Provider::Anthropic, Arc::new(client));
        let mut host = Arc::into_inner(Self::new(root, ThreadRunStatus::Working)).unwrap();
        host.pool = Some(pool);
        Arc::new(host)
    }

    /// Sets a thread's state and signals the change.
    fn set(&self, id: &str, status: ThreadRunStatus) {
        self.states.lock().unwrap().insert(id.to_string(), status);
        self.signal.send_modify(|v| *v += 1);
    }
}

impl ThreadHost for FakeHost {
    fn spawn(&self, mut spawn: ThreadSpawn) -> HostFuture<'_, Result<SpawnedThread, String>> {
        Box::pin(async move {
            if let Some(model) = spawn.model.take() {
                spawn.header.provider = model.provider.unwrap_or(spawn.header.provider);
                spawn.header.model = model.model.unwrap_or(spawn.header.model);
            }
            ThreadStore::new(&self.root)
                .create(&spawn.header, &spawn.thread)
                .map_err(|err| err.to_string())?;
            self.states
                .lock()
                .unwrap()
                .insert(spawn.header.id.clone(), self.start);
            self.prompts.lock().unwrap().push(spawn.prompt);
            self.froms.lock().unwrap().push(spawn.from_branch);
            Ok(SpawnedThread {
                model: format!("{}/{}", spawn.header.provider, spawn.header.model),
                id: spawn.header.id,
                branch: None,
            })
        })
    }

    fn prompt(&self, id: &str, call: &str, prompt: String) -> HostFuture<'_, Result<(), String>> {
        let id = id.to_string();
        let call = call.to_string();
        Box::pin(async move {
            let store = ThreadStore::new(&self.root);
            let header = store.header(&id).map_err(|err| err.to_string())?;
            store
                .set_header(&ThreadHeader {
                    prompted_by_call: Some(call),
                    ..header
                })
                .map_err(|err| err.to_string())?;
            self.states.lock().unwrap().insert(id.clone(), self.start);
            self.prompts.lock().unwrap().push(format!("{id}: {prompt}"));
            Ok(())
        })
    }

    fn queue(
        &self,
        id: &str,
        call: &str,
        prompt: String,
    ) -> HostFuture<'_, Result<QueueOutcome, String>> {
        let store = ThreadStore::new(&self.root);
        let new = crate::agent::NewQueued {
            lead: Some("lead".to_string()),
            call: Some(call.to_string()),
            ..crate::agent::NewQueued::new(prompt, crate::agent::QueuedFrom::Lead)
        };
        let queue = ThreadQueue::open(&store);
        let result = queue
            .push(id, new)
            .and_then(|_| queue.items(id))
            .map(|items| QueueOutcome::Queued {
                position: items.len(),
            })
            .map_err(|err| err.to_string());
        Box::pin(async move { result })
    }

    /// A working thread's run ends at once (`idle`).
    fn cancel(&self, id: &str) -> bool {
        self.cancels.lock().unwrap().push(id.to_string());
        let working = self.states.lock().unwrap().get(id) == Some(&ThreadRunStatus::Working);
        if working {
            self.set(id, ThreadRunStatus::Idle);
        }
        working
    }

    fn rows(&self) -> Result<Vec<ThreadSummary>, String> {
        let mut rows = ThreadStore::new(&self.root)
            .summaries()
            .map_err(|err| err.to_string())?;
        let states = self.states.lock().unwrap();
        let costs = self.costs.lock().unwrap();
        for row in &mut rows {
            if let Some(status) = states.get(&row.header.id) {
                row.status = *status;
            }
            if let Some(micro) = costs.get(&row.header.id) {
                row.cost.micro_usd = Some(*micro);
            }
        }
        Ok(rows)
    }

    fn changes(&self) -> watch::Receiver<u64> {
        self.signal.subscribe()
    }

    fn pool(&self) -> Option<&crate::llm::ModelPool> {
        self.pool.as_ref()
    }

    fn runs_cli(&self) -> bool {
        self.cli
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
        wake_on_child_done: false,
        prompted_by_call: None,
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
        self.run(host, None, false).await.unwrap()
    }

    /// A run that saves the thread after each step, as `connor tui` does.
    async fn send_saved(&mut self, host: &dyn ThreadHost) -> RunEnd {
        let saver = ThreadSaver::new(ThreadStore::new(&self.root), 0);
        self.run(Some(host), Some(&saver), false).await.unwrap()
    }

    /// [`AgentRunner::resume_wait`]: the user's Resume after a restart.
    async fn resume(&mut self, host: &dyn ThreadHost) -> Result<RunEnd, AgentError> {
        self.run(Some(host), None, true).await
    }

    async fn run(
        &mut self,
        host: Option<&dyn ThreadHost>,
        saver: Option<&ThreadSaver>,
        resume: bool,
    ) -> Result<RunEnd, AgentError> {
        let runner = AgentRunner {
            client: &self.client,
            workspace_root: &self.root,
            config: &self.config,
            model: "m",
            limits: crate::agent::limits::RunLimits {
                max_tokens: 1000,
                max_steps: 4,
                compact_at_tokens: 0,
                permissions: crate::agent::PermissionMode::Ask,
            },
            saver,
            threads: host,
        };
        let events = &mut self.events;
        if resume {
            runner
                .resume_wait(&mut self.thread, &mut |e| events.push(e))
                .await
        } else {
            runner
                .send(&mut self.thread, "go", &mut |e| events.push(e))
                .await
        }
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

    /// Saves a thread on `scope` with branch `connor/<id>`, started by `parent`.
    fn child_on_branch(&self, id: &str, scope: &str, parent: &str) {
        let thread = AgentThread::new(id.to_string(), scope.to_string(), "g".to_string());
        let header = ThreadHeader {
            worktree: Some(crate::agent::ThreadWorktree {
                path: format!(".connor-state/worktrees/{id}"),
                branch: format!("connor/{id}"),
                base: "0".repeat(40),
            }),
            ..header(id, spawned(parent), false)
        };
        ThreadStore::new(&self.root)
            .create(&header, &thread)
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
    assert!(lead.results()[0].0.contains("only in `connor tui`"));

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

/// A child's run that ended, as its log says.
fn ended_child(lead: &Lead, id: &str, component: &str, event: RunEvent) {
    lead.child(id, component, None);
    let store = ThreadStore::new(&lead.root);
    let (_, mut thread, saved) = store.load(id).unwrap();
    thread.run.apply(RunEvent::Send).unwrap();
    thread.run.apply(event).unwrap();
    store.save(&mut thread, saved).unwrap();
}

#[tokio::test]
async fn a_lead_reads_how_a_child_ended_whether_or_not_the_user_saw_it() {
    let list = || ("l1".to_string(), "list_threads", json!({}));
    let mut lead = Lead::new(vec![
        calls(vec![list()]),
        text("ok"),
        calls(vec![list()]),
        text("ok"),
    ]);
    ended_child(&lead, "good", "a", RunEvent::EndTurn);
    ended_child(&lead, "bad", "b", RunEvent::ModelError);
    ended_child(&lead, "off", "c1", RunEvent::Cancel);
    ended_child(&lead, "long", "c2", RunEvent::StepLimit);
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    let states = |results: Vec<(String, bool)>| {
        for line in [
            "`good` done",
            "`bad` error",
            "`off` stopped on",
            "`long` stopped at the step limit",
        ] {
            let (last, _) = results.last().unwrap();
            assert!(last.contains(line), "{line}: {last}");
        }
    };
    lead.send(Some(&*host)).await;
    states(lead.results());
    std::thread::sleep(Duration::from_millis(5));
    let store = ThreadStore::new(&lead.root);
    for id in ["good", "bad", "off", "long"] {
        store.mark_seen(id);
    }
    lead.send(Some(&*host)).await;
    states(lead.results());
}

#[test]
fn a_thread_row_keeps_how_the_run_ended_and_its_speed_after_the_user_saw_it() {
    let lead = Lead::new(Vec::new());
    lead.child("new", "a", None);
    ended_child(&lead, "off", "b", RunEvent::Cancel);
    let store = ThreadStore::new(&lead.root);
    let (_, mut thread, saved) = store.load("off").unwrap();
    thread.speed.add(300, 10_000);
    store.save(&mut thread, saved).unwrap();
    std::thread::sleep(Duration::from_millis(5));
    store.mark_seen("off");
    let rows = store.summaries().unwrap();
    let row = |id: &str| rows.iter().find(|r| r.header.id == id).unwrap();
    assert_eq!(row("off").status, ThreadRunStatus::Idle);
    assert_eq!(row("off").ended, Some(RunOutcome::Cancelled));
    assert_eq!(row("off").speed.per_second(), Some(30.0));
    assert_eq!(row("new").ended, None);
    // The caps count what the lead's threads used.
    crate::agent::CliStates::new(&lead.root)
        .take_cli_run("lead", 10)
        .unwrap();
    let budget = AgentRunner::lead_budget(&lead.root, &rows, "lead");
    assert_eq!((budget.cli_runs, budget.cli_cap), (1, 10));
    assert_eq!(budget.cost_cap, Some(10_000_000));
}

/// A child whose run ended writes nothing more: its component is free, also before the
/// user looks at the child.
#[tokio::test]
async fn an_ended_child_does_not_hold_its_component() {
    let mut lead = Lead::new(vec![calls(vec![spawn_call("s1", "a")]), text("ok")]);
    ended_child(&lead, "good", "a", RunEvent::EndTurn);
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    lead.send(Some(&*host)).await;
    let results = lead.results();
    assert!(!results[0].1, "{}", results[0].0);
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
    let rows = store.summaries().unwrap();
    let status = |id: &str| rows.iter().find(|r| r.header.id == id).unwrap().status;
    assert_eq!(status("kid"), ThreadRunStatus::Blocked);
    assert_ne!(status("lead"), ThreadRunStatus::Blocked);
}

/// The user's message ends the wait by a signal; the threads go on.
#[tokio::test]
async fn a_message_of_the_user_ends_the_wait_and_the_model_reads_it() {
    use crate::agent::{NewQueued, QueuedFrom};
    let wait = json!({ "until": "all", "timeout_secs": 900 });
    let mut lead = Lead::new(vec![
        calls(vec![("w1".to_string(), "wait_threads", wait)]),
        text("ok"),
    ]);
    lead.child("kid", "a", None);
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    host.set("kid", ThreadRunStatus::Working);
    let store = ThreadStore::new(&lead.root);
    let id = lead.thread.id.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        ThreadQueue::open(&store)
            .push(&id, NewQueued::new("stop there", QueuedFrom::User))
            .unwrap();
    });
    let started = Instant::now();
    let saver = ThreadSaver::new(ThreadStore::new(&lead.root), 0).steered();
    lead.run(Some(&*host), Some(&saver), false).await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(4), "no 5 s tick");
    let results = lead.results();
    let (result, is_error) = &results[0];
    assert!(
        !is_error && result.contains("the user sent a message"),
        "{result}"
    );
    assert!(result.contains("`kid` working"), "{result}");
    assert!(host.cancels.lock().unwrap().is_empty(), "the child goes on");
    assert!(lead.thread.parked_wait.is_none());
    let sent = format!("{:?}", lead.requests()[1].messages.last());
    assert!(sent.contains("stop there"), "{sent}");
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
async fn prompt_thread_runs_a_stopped_child_queues_for_a_working_or_blocked_one_and_refuses_another_thread()
 {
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
    assert!(!results[1].1, "{}", results[1].0);
    assert!(
        results[1]
            .0
            .contains("is working; your prompt is queued (position 1)"),
        "{}",
        results[1].0
    );
    assert!(!results[2].1, "{}", results[2].0);
    assert!(
        results[2].0.contains("a write to `c1/x`")
            && results[2].0.contains("you cannot answer it")
            && results[2].0.contains("queued"),
        "{}",
        results[2].0
    );
    let store = ThreadStore::new(&lead.root);
    for child in ["busy", "asks"] {
        let queued = ThreadQueue::open(&store).items(child).unwrap();
        assert_eq!(queued.len(), 1, "{child}");
        assert_eq!(queued[0].text, "next");
        assert_eq!(queued[0].from, crate::agent::QueuedFrom::Lead);
    }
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

/// A lead whose saved run stopped inside `wait_threads` `w1` (a restart): the step also
/// had `spawn_thread` `s1`, and the wait on `kid` times out `deadline_in_ms` from now.
fn parked_lead(responses: Vec<ModelResponse>, deadline_in_ms: i64) -> Lead {
    let mut lead = Lead::new(responses);
    lead.child("kid", "a", None);
    lead.thread.messages = vec![
        Message {
            role: Role::User,
            content: vec![ContentBlock::Text {
                text: "go".to_string(),
            }],
            raw: None,
        },
        calls(vec![
            spawn_call("s1", "b"),
            (
                "w1".to_string(),
                "wait_threads",
                json!({ "ids": ["kid"], "timeout_secs": 600 }),
            ),
        ])
        .message,
    ];
    let now = now_ms();
    lead.thread.parked_wait = Some(ParkedWait {
        call_id: "w1".to_string(),
        ids: vec!["kid".to_string()],
        all: false,
        started_ms: now - 1_000,
        deadline_ms: now.saturating_add_signed(deadline_in_ms),
        timeout_secs: 600,
    });
    // Saved and opened again, as a restarted server finds it.
    let store = ThreadStore::new(&lead.root);
    store.save(&mut lead.thread, 0).unwrap();
    let (_, thread, _) = store.load("lead").unwrap();
    lead.thread = thread;
    lead
}

#[tokio::test]
async fn resume_continues_a_saved_wait_and_no_spawn_runs_again() {
    let mut lead = parked_lead(vec![text("all done")], 60_000);
    assert_eq!(
        AgentRunner::parked_wait_of(&lead.thread).map(|w| w.ids.clone()),
        Some(vec!["kid".to_string()]),
        "the wait is saved in the lead"
    );
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    host.set("kid", ThreadRunStatus::Working);
    let later = Arc::clone(&host);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        later.set("kid", ThreadRunStatus::Done);
    });
    let started = Instant::now();
    assert_eq!(
        lead.resume(&*host).await.unwrap(),
        RunEnd::Done(StopReason::EndTurn)
    );
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "woke on the change"
    );
    let results = lead.results();
    assert_eq!(results.len(), 2);
    assert!(results[0].1);
    assert!(results[0].0.starts_with("interrupted"), "{}", results[0].0);
    assert!(!results[1].1);
    assert!(results[1].0.starts_with("wait ended"), "{}", results[1].0);
    assert!(results[1].0.contains("`kid` done"), "{}", results[1].0);
    assert!(
        lead.children().iter().all(|h| h.id == "kid"),
        "the spawn did not run again"
    );
    assert!(host.prompts.lock().unwrap().is_empty());
    assert_eq!(lead.requests().len(), 1, "one model call, after the wait");
    assert!(lead.thread.parked_wait.is_none());
    assert!(lead.events.iter().any(|e| matches!(
        e,
        AgentEvent::Phase(view) if view.last.is_some_and(|t| t.event == RunEvent::ResumeWait)
    )));
}

#[tokio::test]
async fn a_restart_makes_no_model_call_and_a_message_instead_of_resume_ends_the_wait() {
    let mut lead = parked_lead(vec![text("ok")], 60_000);
    // Opened again after the restart: an interrupted wait, and no model call.
    let rows = ThreadStore::new(&lead.root).summaries().unwrap();
    let row = rows.iter().find(|r| r.header.id == "lead").unwrap();
    assert!(row.interrupted_wait);
    assert_ne!(row.status, ThreadRunStatus::Working);
    assert!(lead.requests().is_empty());
    // The user writes instead of resuming: the wait is answered "interrupted" and over.
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    host.set("kid", ThreadRunStatus::Working);
    let started = Instant::now();
    lead.send(Some(&*host)).await;
    assert!(started.elapsed() < Duration::from_secs(2), "no wait");
    assert!(lead.thread.parked_wait.is_none());
    assert!(
        !lead
            .events
            .iter()
            .any(|e| matches!(e, AgentEvent::ThreadsWaiting { .. }))
    );
    let request = &lead.requests()[0];
    assert!(
        format!("{:?}", request.messages).contains("interrupted"),
        "the open call has the interrupted result"
    );
    assert!(lead.children().iter().all(|h| h.id == "kid"));
}

#[tokio::test]
async fn a_resumed_wait_keeps_the_saved_deadline() {
    // The deadline passed while the server was down: the wait ends at once.
    let mut lead = parked_lead(vec![text("ok")], -1_000);
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    host.set("kid", ThreadRunStatus::Working);
    let started = Instant::now();
    lead.resume(&*host).await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(2));
    let (content, is_error) = &lead.results()[1];
    assert!(!is_error);
    assert!(content.starts_with("timed out after 600 s"), "{content}");
}

#[tokio::test]
async fn only_an_open_saved_wait_resumes() {
    // A wait whose call has a result is over: nothing resumes.
    let mut lead = parked_lead(vec![text("ok")], 60_000);
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    lead.thread.push_user_blocks(vec![ContentBlock::ToolResult {
        tool_use_id: "w1".to_string(),
        content: "x".to_string(),
        is_error: false,
    }]);
    assert!(AgentRunner::parked_wait_of(&lead.thread).is_none());
    let err = lead.resume(&*host).await.unwrap_err();
    assert!(matches!(err, AgentError::NothingParked), "{err:?}");
    assert!(lead.thread.parked_wait.is_none());
    assert!(lead.requests().is_empty(), "no model call");
}

#[tokio::test]
async fn a_wait_is_saved_while_it_waits_and_cleared_after() {
    let mut lead = Lead::new(vec![
        calls(vec![(
            "w1".to_string(),
            "wait_threads",
            json!({ "until": "all", "timeout_secs": 30 }),
        )]),
        text("ok"),
    ]);
    lead.child("kid", "a", None);
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    host.set("kid", ThreadRunStatus::Working);
    let later = Arc::clone(&host);
    let root = lead.root.clone();
    let seen = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let (_, saved, _) = ThreadStore::new(&root).load("lead").unwrap();
        later.set("kid", ThreadRunStatus::Done);
        saved.parked_wait
    });
    lead.send_saved(&*host).await;
    let wait = seen.await.unwrap().expect("saved while it waits");
    assert_eq!(
        (
            wait.call_id.as_str(),
            wait.ids.clone(),
            wait.all,
            wait.timeout_secs
        ),
        ("w1", vec!["kid".to_string()], true, 30)
    );
    assert_eq!(wait.deadline_ms - wait.started_ms, 30_000);
    let (_, saved, _) = ThreadStore::new(&lead.root).load("lead").unwrap();
    assert!(saved.parked_wait.is_none(), "cleared when the wait ended");
}

#[tokio::test]
async fn a_replayed_prompt_thread_sends_nothing_twice() {
    let mut lead = Lead::new(vec![
        calls(vec![prompt_call("p1", "kid"), prompt_call("p1", "kid")]),
        text("ok"),
    ]);
    lead.child("kid", "a", None);
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    host.set("kid", ThreadRunStatus::Done);
    lead.send(Some(&*host)).await;
    let results = lead.results();
    assert!(!results[0].1, "{}", results[0].0);
    assert!(!results[1].1, "{}", results[1].0);
    assert!(
        results[1].0.contains("already sent the prompt"),
        "{}",
        results[1].0
    );
    assert_eq!(*host.prompts.lock().unwrap(), ["kid: next"]);
    let saved = ThreadStore::new(&lead.root).header("kid").unwrap();
    assert_eq!(saved.prompted_by_call.as_deref(), Some("p1"));
}

#[tokio::test]
async fn a_replayed_prompt_thread_queues_once_on_a_working_child() {
    let mut lead = Lead::new(vec![
        calls(vec![prompt_call("p1", "kid"), prompt_call("p1", "kid")]),
        text("ok"),
    ]);
    lead.child("kid", "a", None);
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    host.set("kid", ThreadRunStatus::Working);
    lead.send(Some(&*host)).await;
    let results = lead.results();
    assert!(results[0].0.contains("queued"), "{}", results[0].0);
    assert!(
        results[1].0.contains("already sent the prompt"),
        "{}",
        results[1].0
    );
    let store = ThreadStore::new(&lead.root);
    let queued = ThreadQueue::open(&store).items("kid").unwrap();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].call.as_deref(), Some("p1"));
}

#[test]
fn the_cost_cap_is_ten_dollars_unless_the_user_sets_it() {
    assert_eq!(ThreadTools::cost_cap(None), Some(10_000_000));
    assert_eq!(ThreadTools::cost_cap(Some("2.5")), Some(2_500_000));
    assert_eq!(ThreadTools::cost_cap(Some("off")), None);
    for bad in ["-1", "0", "lots", "NaN"] {
        assert_eq!(ThreadTools::cost_cap(Some(bad)), Some(10_000_000), "{bad}");
    }
    // A user-level key: a repo file cannot set it.
    let home = crate::scope::TestRepo::new("lead-cap-home");
    let root = crate::scope::TestRepo::new("lead-cap-repo");
    std::fs::create_dir_all(home.join(".connor")).unwrap();
    std::fs::create_dir_all(root.join(".connor")).unwrap();
    std::fs::write(
        root.join(".connor.jsonc"),
        r#"{ "threads": { "costCap": 1000 } }"#,
    )
    .unwrap();
    std::fs::write(
        root.join(".connor/settings.local.jsonc"),
        r#"{ "threads": { "costCap": "off" } }"#,
    )
    .unwrap();
    let key = LayeredSettings::key_of_env(COST_CAP_ENV).unwrap();
    let resolve = || {
        LayeredSettings::load(Some(&home), &root)
            .unwrap()
            .resolve(key, &|_| None)
            .value
    };
    assert_eq!(resolve(), None, "repo files are ignored");
    std::fs::write(
        home.join(".connor/settings.jsonc"),
        r#"{ "threads": { "costCap": 3 } }"#,
    )
    .unwrap();
    assert_eq!(resolve().as_deref(), Some("3"));
}

#[tokio::test]
async fn the_cost_cap_refuses_spawns_and_prompts() {
    let mut lead = Lead::new(vec![
        calls(vec![
            ("l1".to_string(), "list_threads", json!({})),
            spawn_call("s1", "b"),
            prompt_call("p1", "kid"),
        ]),
        text("ok"),
    ]);
    lead.child("kid", "a", None);
    lead.child("old", "c1", None);
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    host.set("kid", ThreadRunStatus::Done);
    host.set("old", ThreadRunStatus::Done);
    // $6 + $4 = the default cap of $10.
    host.costs.lock().unwrap().extend([
        ("kid".to_string(), 6_000_000),
        ("old".to_string(), 4_000_000),
    ]);
    lead.send(Some(&*host)).await;
    let results = lead.results();
    assert!(
        results[0]
            .0
            .contains("spent by your threads: about $10.00 of the user's cap of $10.00"),
        "{}",
        results[0].0
    );
    for refused in &results[1..] {
        assert!(refused.1);
        assert!(refused.0.contains("cost cap reached"), "{}", refused.0);
    }
    assert_eq!(lead.children().len(), 2, "no new child");
    assert!(host.prompts.lock().unwrap().is_empty());

    // Under the cap, both run.
    let mut lead = Lead::new(vec![
        calls(vec![spawn_call("s1", "b"), prompt_call("p1", "kid")]),
        text("ok"),
    ]);
    lead.child("kid", "a", None);
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    host.set("kid", ThreadRunStatus::Done);
    host.costs
        .lock()
        .unwrap()
        .insert("kid".to_string(), 9_990_000);
    lead.send(Some(&*host)).await;
    let results = lead.results();
    assert!(results.iter().all(|(_, err)| !err), "{results:?}");
}

#[test]
fn a_child_model_is_checked_against_the_managed_locks() {
    let home = crate::scope::TestRepo::new("lead-lock-home");
    let root = crate::scope::TestRepo::new("lead-lock-repo");
    std::fs::create_dir_all(home.join(".connor")).unwrap();
    std::fs::write(
        home.join(".connor/settings.managed.jsonc"),
        r#"{ "model": { "provider": "anthropic", "name": "m" } }"#,
    )
    .unwrap();
    let settings = LayeredSettings::load(Some(&home), &root).unwrap();
    let choose = |input: Value| ThreadTools::child_model(&input, Some(&settings));
    assert_eq!(choose(json!({})), Ok(None), "the lead's model");
    assert_eq!(
        choose(json!({ "provider": "anthropic", "model": "m" })),
        Ok(Some(ChildModel {
            provider: Some("anthropic".to_string()),
            model: Some("m".to_string()),
        }))
    );
    let err = choose(json!({ "model": "other" })).unwrap_err();
    assert!(err.contains("`model.name` is locked to `m`"), "{err}");
    let err = choose(json!({ "provider": "openai" })).unwrap_err();
    assert!(err.contains("`model.provider` is locked"), "{err}");
    // A CLI instance (#783) passes the same locks.
    let err = choose(json!({ "provider": "cli:claude" })).unwrap_err();
    assert!(err.contains("`model.provider` is locked"), "{err}");
    assert_eq!(
        ThreadTools::child_model(&json!({ "provider": "cli:claude" }), None),
        Ok(Some(ChildModel {
            provider: Some("cli:claude".to_string()),
            model: None,
        }))
    );
    // No managed file: any API model.
    assert!(ThreadTools::child_model(&json!({ "model": "other" }), None).is_ok());
}

#[tokio::test]
async fn spawn_thread_takes_a_model_for_the_child() {
    let mut lead = Lead::new(vec![
        calls(vec![(
            "s1".to_string(),
            "spawn_thread",
            json!({ "component": "a", "goal": "g", "prompt": "p", "provider": "openai", "model": "gpt-x" }),
        )]),
        text("ok"),
    ]);
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    lead.send(Some(&*host)).await;
    let (content, is_error) = &lead.results()[0];
    assert!(!is_error, "{content}");
    assert!(content.contains("with model `openai/gpt-x`"), "{content}");
    let child = &lead.children()[0];
    assert_eq!(
        (child.provider.as_str(), child.model.as_str()),
        ("openai", "gpt-x")
    );
}

/// #783: a child on a CLI instance needs a host that runs CLI threads, and each of its
/// runs (spawn or prompt) counts toward the user's CLI run cap (default 10).
#[tokio::test]
async fn cli_children_run_only_on_a_cli_host_and_count_toward_the_run_cap() {
    let cli = json!({ "provider": "cli:fake" });
    let mut lead = Lead::new(vec![
        calls(vec![spawn_with("s1", "b", cli.clone())]),
        text("ok"),
    ]);
    let tui = FakeHost::new(&lead.root, ThreadRunStatus::Done);
    lead.send(Some(&*tui)).await;
    let (content, is_error) = &lead.results()[0];
    assert!(
        *is_error && content.contains("does not run CLI threads"),
        "{content}"
    );
    assert!(lead.children().is_empty());

    let mut lead = Lead::new(vec![
        calls(vec![
            spawn_with("s1", "b", cli.clone()),
            spawn_with("s2", "c1", cli.clone()),
            prompt_call("p1", "kid"),
            spawn_with("s3", "c2", json!({})),
        ]),
        text("ok"),
    ]);
    lead.child("kid", "a", None);
    let mut kid = ThreadStore::new(&lead.root).header("kid").unwrap();
    kid.provider = "cli:fake".to_string();
    ThreadStore::new(&lead.root).set_header(&kid).unwrap();
    let states = crate::agent::CliStates::new(&lead.root);
    for _ in 0..8 {
        states.take_cli_run("lead", 10).unwrap();
    }
    let host = FakeHost::with_cli(&lead.root);
    lead.send(Some(&*host)).await;
    let results = lead.results();
    assert!(!results[0].1, "{}", results[0].0);
    assert!(!results[1].1, "{}", results[1].0);
    assert!(
        results[2].1 && results[2].0.contains("CLI run cap reached"),
        "{}",
        results[2].0
    );
    assert!(
        !results[3].1,
        "an API child does not count: {}",
        results[3].0
    );
    assert_eq!(states.cli_runs("lead"), 10);
    let providers: Vec<String> = lead.children().into_iter().map(|h| h.provider).collect();
    assert_eq!(
        providers.iter().filter(|p| *p == "cli:fake").count(),
        3,
        "kid and two new CLI children: {providers:?}"
    );
}

#[test]
fn the_cli_run_cap_is_ten_unless_the_user_sets_it() {
    assert_eq!(ThreadTools::cli_run_cap(None), 10);
    assert_eq!(ThreadTools::cli_run_cap(Some("3")), 3);
    assert_eq!(ThreadTools::cli_run_cap(Some("0")), 0);
    for bad in ["-1", "lots", "2.5", "off"] {
        assert_eq!(ThreadTools::cli_run_cap(Some(bad)), 10, "{bad}");
    }
    // A user-level key: a repo file cannot set it.
    let home = crate::scope::TestRepo::new("lead-cli-cap-home");
    let root = crate::scope::TestRepo::new("lead-cli-cap-repo");
    std::fs::create_dir_all(home.join(".connor")).unwrap();
    std::fs::create_dir_all(root.join(".connor")).unwrap();
    std::fs::write(
        root.join(".connor.jsonc"),
        r#"{ "threads": { "cliRuns": 1000 } }"#,
    )
    .unwrap();
    std::fs::write(
        root.join(".connor/settings.local.jsonc"),
        r#"{ "threads": { "cliRuns": 500 } }"#,
    )
    .unwrap();
    let key = LayeredSettings::key_of_env(CLI_RUNS_ENV).unwrap();
    let resolve = || {
        LayeredSettings::load(Some(&home), &root)
            .unwrap()
            .resolve(key, &|_| None)
            .value
    };
    assert_eq!(resolve(), None, "repo files are ignored");
    std::fs::write(
        home.join(".connor/settings.jsonc"),
        r#"{ "threads": { "cliRuns": 4 } }"#,
    )
    .unwrap();
    assert_eq!(resolve().as_deref(), Some("4"));
}

fn spawn_with(id: &str, component: &str, extra: Value) -> (String, &'static str, Value) {
    let mut input = json!({ "component": component, "goal": "g", "prompt": "p" });
    for (key, value) in extra.as_object().unwrap() {
        input[key] = value.clone();
    }
    (id.to_string(), "spawn_thread", input)
}

#[tokio::test]
async fn spawn_thread_from_a_stopped_child_starts_at_its_branch() {
    let mut lead = Lead::new(vec![
        calls(vec![
            spawn_with("s1", "b", json!({ "from": "done" })),
            spawn_with("s2", "c1", json!({ "from": "busy" })),
            spawn_with("s3", "c2", json!({ "from": "stranger" })),
            spawn_with("s4", "c3", json!({ "from": "nobody" })),
            spawn_call("s5", "c4"),
        ]),
        text("ok"),
    ]);
    lead.child_on_branch("done", "a", "lead");
    lead.child_on_branch("busy", "c5", "lead");
    lead.child_on_branch("stranger", "c6", "other-lead");
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    host.set("done", ThreadRunStatus::Done);
    host.set("busy", ThreadRunStatus::Working);
    lead.send(Some(&*host)).await;
    let results = lead.results();
    assert!(!results[0].1, "{}", results[0].0);
    assert!(
        results[0].0.contains("from thread `done`"),
        "{}",
        results[0].0
    );
    assert!(results[1].1);
    assert!(
        results[1].0.contains("`busy` is working"),
        "{}",
        results[1].0
    );
    for refused in &results[2..4] {
        assert!(refused.1);
        assert!(
            refused.0.contains("not a thread you started"),
            "{}",
            refused.0
        );
    }
    assert!(!results[4].1, "{}", results[4].0);
    // B starts at A's branch tip; without `from`, at the lead's (no worktree here).
    assert_eq!(
        *host.froms.lock().unwrap(),
        [Some("connor/done".to_string()), None]
    );
}

#[tokio::test]
async fn a_plan_lead_spawns_only_read_only_children_and_they_overlap_nothing() {
    let mut lead = Lead::new(vec![
        calls(vec![
            spawn_with("s1", "a", json!({ "plan": true })),
            spawn_call("s2", "b"),
            ("o1".to_string(), "thread_options", json!({})),
        ]),
        text("ok"),
    ]);
    lead.thread.plan = true;
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    lead.send(Some(&*host)).await;
    let results = lead.results();
    assert!(!results[0].1, "{}", results[0].0);
    assert!(results[0].0.starts_with("started read-only thread"));
    assert!(results[1].1);
    assert!(results[1].0.contains("plan mode is on"), "{}", results[1].0);
    assert!(!results[2].1, "thread_options runs in plan mode");
    assert!(
        results[2].0.contains("only `plan: true`"),
        "{}",
        results[2].0
    );
    let children = lead.children();
    assert_eq!(children.len(), 1);
    let (_, kid, _) = ThreadStore::new(&lead.root).load(&children[0].id).unwrap();
    assert!(kid.plan && kid.plan_locked);

    // Out of plan mode: a writer may start on the read-only child's component.
    let mut lead2 = Lead::new(vec![
        calls(vec![
            spawn_with("s1", "a", json!({ "plan": true })),
            spawn_call("s2", "a"),
            ("l1".to_string(), "list_threads", json!({})),
        ]),
        text("ok"),
    ]);
    let host = FakeHost::new(&lead2.root, ThreadRunStatus::Working);
    lead2.send(Some(&*host)).await;
    let results = lead2.results();
    assert!(results.iter().all(|(_, err)| !err), "{results:?}");
    assert!(results[2].0.contains(", read-only"), "{}", results[2].0);
}

#[tokio::test]
async fn a_read_only_child_cannot_write_or_run_an_unlisted_command() {
    let mut kid = Lead::with_header(
        vec![
            calls(vec![
                (
                    "w1".to_string(),
                    "write_file",
                    json!({ "path": "a/x", "content": "x" }),
                ),
                (
                    "c1".to_string(),
                    "run_command",
                    json!({ "argv": ["touch", "a/y"] }),
                ),
                (
                    "r1".to_string(),
                    "read_file",
                    json!({ "path": "a/.connor.jsonc" }),
                ),
            ]),
            text("ok"),
        ],
        header("kid", spawned("lead"), false),
    );
    // Even with plan mode off on the thread, the lock turns it back on for the run.
    kid.thread.plan_locked = true;
    kid.send(None).await;
    let results = kid.results();
    for refused in &results[..2] {
        assert!(refused.1);
        assert!(refused.0.contains("plan mode is on"), "{}", refused.0);
    }
    assert!(!results[2].1, "{}", results[2].0);
    assert!(!kid.root.join("a/x").exists() && !kid.root.join("a/y").exists());
    assert!(kid.thread.plan);
    // The user's `/plan off` is refused too.
    let err = kid.thread.set_plan(false).unwrap_err();
    assert!(err.contains("read-only"), "{err}");
    assert!(kid.thread.plan);
}

#[tokio::test]
async fn thread_options_lists_providers_with_a_key_and_why_others_are_refused() {
    let mut lead = Lead::new(vec![
        calls(vec![("o1".to_string(), "thread_options", json!({}))]),
        text("ok"),
    ]);
    lead.child("kid", "a", None);
    let host = FakeHost::with_anthropic_key(&lead.root);
    host.set("kid", ThreadRunStatus::Working);
    lead.send(Some(&*host)).await;
    let (content, is_error) = &lead.results()[0];
    assert!(!is_error, "{content}");
    assert!(content.contains("default (no `provider` / `model`): `anthropic/m`"));
    assert!(content.contains("providers you may pick"), "{content}");
    assert!(content.contains("- `anthropic`: `"), "{content}");
    assert!(content.contains("- `openai`: no key"), "{content}");
    assert!(content.contains("CLI instances"), "{content}");
    assert!(
        content.contains("working threads: 1 of 5 (4 more may start)"),
        "{content}"
    );
    assert!(content.contains("spent by your threads"), "{content}");
}

#[test]
fn thread_options_follows_the_managed_locks_and_the_cost_cap() {
    let home = crate::scope::TestRepo::new("lead-options-home");
    let root = crate::scope::TestRepo::new("lead-options-repo");
    std::fs::create_dir_all(home.join(".connor")).unwrap();
    std::fs::write(
        home.join(".connor/settings.managed.jsonc"),
        r#"{ "model": { "provider": "anthropic", "name": "m" } }"#,
    )
    .unwrap();
    let settings = LayeredSettings::load(Some(&home), &root).unwrap();
    let pool = crate::llm::ModelPool::offline();
    for provider in [
        crate::llm::Provider::Anthropic,
        crate::llm::Provider::OpenAi,
    ] {
        let client = ModelClient::Scripted(ScriptedClient::new(Vec::new()));
        pool.insert(provider, Arc::new(client));
    }
    let lead = header("lead", ThreadOrigin::Root, true);
    let kid = header("kid", spawned("lead"), false);
    let thread = AgentThread::new("kid".to_string(), "a".to_string(), "g".to_string());
    ThreadStore::new(&root).create(&kid, &thread).unwrap();
    let mut rows = ThreadStore::new(&root).summaries().unwrap();
    rows[0].cost.micro_usd = Some(3_000_000);
    let children: Vec<&ThreadSummary> = rows.iter().collect();
    let locks = settings.managed_locks();
    let options_with = |cap: Option<u64>, settings: Option<&LayeredSettings>, cli_runs| {
        ThreadTools::options(&OptionsInput {
            lead: &lead,
            pool: Some(&pool),
            settings,
            locked_model: locks
                .iter()
                .find(|l| l.key == "model.name")
                .map(|l| l.value.as_str()),
            children: &children,
            cap,
            cli_runs,
            plan: false,
        })
    };
    let options = |cap: Option<u64>| options_with(cap, Some(&settings), Some((0, 10)));
    assert!(!options(None).contains("without a price"));
    let text = options(Some(10_000_000));
    // The managed provider lock refuses CLI instances too (#783).
    assert!(
        text.contains("- CLI instances (`cli:<id>`): `model.provider` is locked"),
        "{text}"
    );
    // Without a lock: the CLI run cap, or a host that runs no CLI threads.
    let text = options_with(None, None, Some((3, 10)));
    assert!(text.contains("3 of the user's 10 CLI runs used"), "{text}");
    let text = options_with(None, None, Some((10, 10)));
    assert!(
        text.contains("CLI run cap reached (10 of the user's 10 runs)"),
        "{text}"
    );
    let text = options_with(None, None, None);
    assert!(text.contains("this frontend does not run them"), "{text}");
    let text = options(Some(10_000_000));
    assert!(
        text.contains("- `anthropic`: only `m` (managed lock)"),
        "{text}"
    );
    assert!(
        text.contains("- `openai`: `model.provider` is locked"),
        "{text}"
    );
    assert!(
        text.contains("about $3.00 of the user's cap of $10.00 ($7.00 left)"),
        "{text}"
    );
    let text = options(Some(2_000_000));
    assert!(text.contains("cost cap reached"), "{text}");
    assert!(options(None).contains("(no cost cap)"));
}

fn stop_call(id: &str, child: &str, reason: Option<&str>) -> (String, &'static str, Value) {
    let mut input = json!({ "id": child });
    if let Some(reason) = reason {
        input["reason"] = json!(reason);
    }
    (id.to_string(), "stop_thread", input)
}

#[tokio::test]
async fn stop_thread_stops_a_working_child_and_its_wait_returns() {
    let mut lead = Lead::new(vec![
        calls(vec![stop_call("x1", "kid", Some("wrong approach"))]),
        calls(vec![
            (
                "w1".to_string(),
                "wait_threads",
                json!({ "ids": ["kid"], "timeout_secs": 5 }),
            ),
            ("l1".to_string(), "list_threads", json!({})),
            ("r1".to_string(), "read_thread", json!({ "id": "kid" })),
            // A replay finds it stopped and changes nothing.
            stop_call("x2", "kid", None),
        ]),
        text("ok"),
    ]);
    lead.child("kid", "a", None);
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    host.set("kid", ThreadRunStatus::Working);
    lead.send(Some(&*host)).await;
    let results = lead.results();
    assert!(!results[0].1, "{}", results[0].0);
    assert!(
        results[0].0.starts_with("stopped thread `kid`"),
        "{}",
        results[0].0
    );
    assert!(results[1].0.starts_with("wait ended"), "{}", results[1].0);
    assert!(
        results[2].0.contains("stopped by lead: wrong approach"),
        "{}",
        results[2].0
    );
    assert!(
        results[3]
            .0
            .contains("idle (stopped by lead: wrong approach)"),
        "{}",
        results[3].0
    );
    assert!(results[4].0.contains("not working"), "{}", results[4].0);
    assert_eq!(*host.cancels.lock().unwrap(), ["kid"]);
    // The reason is a `[context]` note of the child's next turn.
    let (_, kid, _) = ThreadStore::new(&lead.root).load("kid").unwrap();
    assert_eq!(
        kid.pending_context().as_deref(),
        Some("stopped by lead: wrong approach")
    );
}

#[tokio::test]
async fn stop_thread_refuses_other_threads_and_a_blocked_child_keeps_its_request() {
    let mut lead = Lead::new(vec![
        calls(vec![
            stop_call("x1", "user", None),
            stop_call("x2", "theirs", None),
            stop_call("x3", "asks", None),
        ]),
        text("ok"),
    ]);
    let store = ThreadStore::new(&lead.root);
    let user = AgentThread::new("user".to_string(), "b".to_string(), "g".to_string());
    store
        .create(&header("user", ThreadOrigin::Root, false), &user)
        .unwrap();
    let theirs = AgentThread::new("theirs".to_string(), "c1".to_string(), "g".to_string());
    store
        .create(&header("theirs", spawned("other-lead"), false), &theirs)
        .unwrap();
    let approval = Approval::Write {
        path: "c2/x".to_string(),
        reason: "r".to_string(),
    };
    lead.child("asks", "c2", Some(approval));
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    host.set("user", ThreadRunStatus::Working);
    host.set("theirs", ThreadRunStatus::Working);
    host.set("asks", ThreadRunStatus::Blocked);
    lead.send(Some(&*host)).await;
    let results = lead.results();
    for result in &results[..2] {
        assert!(result.1);
        assert!(
            result.0.contains("not a thread you started"),
            "{}",
            result.0
        );
    }
    assert!(results[2].1);
    assert!(
        results[2]
            .0
            .contains("waiting for the user's approval of a write to `c2/x`; ask the user"),
        "{}",
        results[2].0
    );
    assert!(host.cancels.lock().unwrap().is_empty(), "nothing cancelled");
    let (_, asks, _) = ThreadStore::new(&lead.root).load("asks").unwrap();
    assert!(asks.pending.is_some(), "the request stays the user's");
    assert!(asks.pending_context().is_none());
}

#[tokio::test]
async fn plan_mode_allows_stop_thread() {
    let mut lead = Lead::new(vec![calls(vec![stop_call("x1", "kid", None)]), text("ok")]);
    lead.thread.plan = true;
    lead.child("kid", "a", None);
    let host = FakeHost::new(&lead.root, ThreadRunStatus::Working);
    host.set("kid", ThreadRunStatus::Working);
    lead.send(Some(&*host)).await;
    let results = lead.results();
    assert!(!results[0].1, "{}", results[0].0);
    assert!(results[0].0.starts_with("stopped thread `kid`"));
    assert_eq!(*host.cancels.lock().unwrap(), ["kid"]);
}
