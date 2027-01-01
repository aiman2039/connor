use std::path::PathBuf;

use serde_json::json;

use super::*;
use crate::llm::{Message, ModelResponse, Provider, RawTurn, Role, ScriptedClient, Usage};

fn repo() -> crate::scope::TestRepo {
    let dir = crate::scope::TestRepo::new("runner-test").canonical();
    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::fs::create_dir_all(dir.join("b")).unwrap();
    std::fs::write(dir.join("AGENTS.md"), "Root rule.\n").unwrap();
    std::fs::write(dir.join("a/f.txt"), "hello\n").unwrap();
    dir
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

fn call(id: &str, name: &str, input: serde_json::Value) -> ModelResponse {
    reply(
        vec![ContentBlock::ToolUse {
            id: id.to_string(),
            name: name.to_string(),
            input,
        }],
        StopReason::ToolUse,
    )
}

fn runner<'a>(
    client: &'a ModelClient,
    root: &'a Path,
    config: &'a HarnessConfig,
) -> AgentRunner<'a> {
    AgentRunner {
        client,
        workspace_root: root,
        config,
        model: "m",
        limits: RunLimits {
            max_tokens: 1000,
            max_steps: 4,
            compact_at_tokens: 0,
            permissions: crate::agent::PermissionMode::Ask,
        },
        saver: None,
        threads: None,
    }
}

struct Fixture {
    root: PathBuf,
    /// Removes the temp repo when the fixture goes.
    _dir: crate::scope::TestRepo,
    client: ModelClient,
    config: HarnessConfig,
    thread: AgentThread,
    events: Vec<AgentEvent>,
}

impl Fixture {
    fn new(responses: Vec<ModelResponse>) -> Self {
        let dir = repo();
        Self {
            root: dir.to_path_buf(),
            _dir: dir,
            client: ModelClient::Scripted(ScriptedClient::new(responses)),
            config: HarnessConfig::default(),
            thread: AgentThread::new("t1".to_string(), "a".to_string(), "Fix a".to_string()),
            events: Vec::new(),
        }
    }

    async fn send(&mut self, text: &str) -> RunEnd {
        let runner = runner(&self.client, &self.root, &self.config);
        let events = &mut self.events;
        runner
            .send(&mut self.thread, text, &mut |e| events.push(e))
            .await
            .unwrap()
    }

    async fn resume(&mut self, decision: Decision) -> RunEnd {
        let runner = runner(&self.client, &self.root, &self.config);
        let events = &mut self.events;
        runner
            .resume(&mut self.thread, decision, &mut |e| events.push(e))
            .await
            .unwrap()
    }

    fn requests(&self) -> Vec<crate::llm::RecordedRequest> {
        match &self.client {
            ModelClient::Scripted(s) => s.requests(),
            _ => unreachable!(),
        }
    }
}

fn tool_results(message: &Message) -> Vec<(String, bool)> {
    message
        .content
        .iter()
        .filter_map(|b| match b {
            ContentBlock::ToolResult {
                content, is_error, ..
            } => Some((content.clone(), *is_error)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn attached_images_reach_the_model_and_compact_as_labels() {
    use crate::agent::attachments::{AttachmentStore, NewImage, tests};
    let mut f = Fixture::new(vec![text("a png"), text("still a png")]);
    let bytes = tests::png();
    let store = AttachmentStore::new(&f.root);
    let image = NewImage {
        name: Some("shot.png"),
        bytes: &bytes,
    };
    store
        .attach(&mut f.thread, std::slice::from_ref(&image))
        .unwrap();
    // As after a reload: the bytes are not in the thread log.
    if let ContentBlock::Image(i) = &mut f.thread.messages[0].content[0] {
        i.data = None;
    }
    f.send("what is this?").await;
    let requests = f.requests();
    match &requests[0].messages[0].content[..] {
        [ContentBlock::Image(i), ContentBlock::Text { text }] => {
            assert!(i.data.is_some());
            assert_eq!(text, "what is this?");
        }
        other => panic!("unexpected blocks: {other:?}"),
    }
    let transcript = AgentRunner::transcript(None, &f.thread.messages);
    assert!(
        transcript.starts_with("User: [image: shot.png, 2x3]\nUser: what is this?\n"),
        "{transcript}"
    );
    // Images only: no empty text block.
    store
        .attach(&mut f.thread, std::slice::from_ref(&image))
        .unwrap();
    f.send("  ").await;
    let requests = f.requests();
    let last = &requests[1].messages[2];
    assert_eq!(last.content.len(), 1);
    assert!(matches!(last.content[0], ContentBlock::Image(_)));
}

#[tokio::test]
async fn tools_run_and_prompt_is_rebuilt_identically() {
    let mut f = Fixture::new(vec![
        call("c1", "read_file", json!({ "path": "a/f.txt" })),
        text("done"),
    ]);
    assert_eq!(f.send("read it").await, RunEnd::Done(StopReason::EndTurn));
    let requests = f.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].system, requests[1].system);
    assert!(requests[0].system.contains("Root rule."));
    assert!(requests[0].system.contains("ACTIVE SCOPE: `a`"));
    assert!(requests[0].system.contains("GOAL: Fix a"));
    assert!(!requests[0].system.contains("structured JSON"));
    assert_eq!(requests[0].tool_names.len(), 16);
    assert_eq!(f.thread.messages.len(), 4);
    assert_eq!(
        tool_results(&f.thread.messages[2]),
        [("     1\thello\n".to_string(), false)]
    );
    // The second request saw the first one's history unchanged (append-only).
    assert_eq!(requests[1].messages[..1], requests[0].messages[..]);
}

#[tokio::test]
async fn a_run_follows_the_table_across_a_pause_and_replays_from_its_log() {
    use crate::agent::{RunEvent, RunMachine, RunPhase};
    let mut f = Fixture::new(vec![
        call(
            "c1",
            "write_file",
            json!({ "path": "b/new.txt", "content": "x" }),
        ),
        text("written"),
    ]);
    f.send("write b").await;
    assert_eq!(f.thread.run.phase(), RunPhase::Paused);
    f.resume(Decision::AllowOnce).await;
    assert_eq!(f.thread.run.phase(), RunPhase::Ended);
    let events: Vec<RunEvent> = f.thread.run.unsaved().iter().map(|t| t.event).collect();
    assert_eq!(
        events,
        [
            RunEvent::Send,
            RunEvent::ToolUse,
            RunEvent::NeedsApproval,
            RunEvent::Decision,
            RunEvent::Results,
            RunEvent::Finish,
            RunEvent::EndTurn,
        ]
    );
    assert_eq!(RunMachine::replay(f.thread.run.unsaved()), Ok(7));
    // The stream gets one `phase` event per transition, with the transition.
    let phases: Vec<(RunPhase, Option<RunEvent>)> = f
        .events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Phase(view) => Some((view.phase, view.last.map(|t| t.event))),
            _ => None,
        })
        .collect();
    assert_eq!(phases.len(), 7);
    assert_eq!(phases[2], (RunPhase::Paused, Some(RunEvent::NeedsApproval)));
    assert_eq!(phases[6], (RunPhase::Ended, Some(RunEvent::EndTurn)));
}

#[tokio::test]
async fn a_decision_without_a_pending_call_is_refused_by_the_table() {
    let mut f = Fixture::new(vec![text("hi")]);
    let err = runner(&f.client, &f.root, &f.config)
        .resume(&mut f.thread, Decision::AllowOnce, &mut |_| {})
        .await
        .unwrap_err();
    assert!(matches!(err, AgentError::NothingPending), "{err:?}");
    assert!(f.thread.run.unsaved().is_empty());
}

#[tokio::test]
async fn a_cancelled_run_ends_cancelled_not_blocked() {
    let mut f = Fixture::new(vec![text("never reached")]);
    let cancel = RunCancel::new();
    cancel.cancel();
    f.thread.cancel = Some(cancel);
    assert_eq!(f.send("go").await, RunEnd::Cancelled);
    assert_eq!(f.thread.run.phase(), crate::agent::RunPhase::Ended);
}

/// Cancels `cancel` after a short wait, while the run is busy.
fn cancel_soon(cancel: &RunCancel) {
    let cancel = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        cancel.cancel();
    });
}

/// Cancels `cancel` once the command wrote its pid to `file`: after a fixed wait, a busy
/// machine could stop the command before it did.
fn cancel_when_written(cancel: &RunCancel, file: std::path::PathBuf) {
    let cancel = cancel.clone();
    tokio::spawn(async move {
        while !std::fs::read_to_string(&file).is_ok_and(|pid| pid.ends_with('\n')) {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        cancel.cancel();
    });
}

/// True when the pid in `file` is gone within a few seconds.
async fn process_ends(file: &Path) -> bool {
    for _ in 0..100 {
        if let Ok(pid) = std::fs::read_to_string(file) {
            let alive = std::process::Command::new("kill")
                .args(["-0", pid.trim()])
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            if !alive {
                return true;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    false
}

#[tokio::test]
async fn a_cancel_stops_a_slow_model_call_and_keeps_the_message() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    // Accepts the request and never answers.
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for stream in listener.incoming().flatten() {
            held.push(stream);
        }
    });
    let client = ModelClient::Anthropic(
        crate::llm::AnthropicClient::from_vars("low", &|name| match name {
            "ANTHROPIC_API_KEY" => Some("k".to_string()),
            "ANTHROPIC_BASE_URL" => Some(base.clone()),
            _ => None,
        })
        .unwrap(),
    );
    let mut f = Fixture::new(Vec::new());
    let cancel = RunCancel::new();
    f.thread.cancel = Some(cancel.clone());
    cancel_soon(&cancel);
    let started = std::time::Instant::now();
    let end = AgentRunner {
        client: &client,
        ..runner(&f.client, &f.root, &f.config)
    }
    .send(&mut f.thread, "go", &mut |_| {})
    .await
    .unwrap();
    assert_eq!(end, RunEnd::Cancelled);
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    assert_eq!(f.thread.run.phase(), crate::agent::RunPhase::Ended);
    // The prompt stays as the unsent tail; the next message joins it.
    assert_eq!(f.thread.messages.len(), 1);
    assert_eq!(f.thread.messages[0].role, Role::User);
}

/// A piece of a model call that streams: shown live, never kept after the call.
fn is_stream_piece(event: &AgentEvent) -> bool {
    matches!(
        event,
        AgentEvent::MessageDelta { .. }
            | AgentEvent::ReasoningDelta { .. }
            | AgentEvent::StreamReset
    )
}

/// The pieces of a streamed call reach the frontend in order, before the full message.
/// They are not saved: the thread and the next request are the same as without them.
#[tokio::test]
async fn stream_pieces_are_shown_live_and_never_saved_or_sent_to_the_model() {
    use crate::llm::ModelDelta;
    let replies = || vec![call("c1", "list_dir", json!({ "path": "a" })), text("done")];
    let mut plain = Fixture::new(replies());
    assert_eq!(plain.send("go").await, RunEnd::Done(StopReason::EndTurn));

    let mut f = Fixture::new(Vec::new());
    f.client = ModelClient::Scripted(ScriptedClient::with_deltas(
        replies(),
        vec![
            vec![
                ModelDelta::Reasoning("look ".to_string()),
                ModelDelta::Reasoning(String::new()),
                ModelDelta::Text("par".to_string()),
                ModelDelta::Reset,
            ],
            vec![
                ModelDelta::Text("do".to_string()),
                ModelDelta::Text("ne".to_string()),
            ],
        ],
    ));
    assert_eq!(f.send("go").await, RunEnd::Done(StopReason::EndTurn));

    let pieces: Vec<&AgentEvent> = f.events.iter().filter(|e| is_stream_piece(e)).collect();
    let piece = |text: &str| AgentEvent::MessageDelta {
        text: text.to_string(),
    };
    assert_eq!(
        pieces,
        [
            &AgentEvent::ReasoningDelta {
                text: "look ".to_string()
            },
            &piece("par"),
            &AgentEvent::StreamReset,
            &piece("do"),
            &piece("ne"),
        ]
    );
    let at = |event: &AgentEvent| f.events.iter().position(|e| e == event).unwrap();
    assert!(
        at(&piece("ne"))
            < at(&AgentEvent::Message {
                text: "done".to_string()
            })
    );
    assert!(f.thread.notices.iter().all(|n| !is_stream_piece(&n.event)));
    // Without the pieces, the run is the run of a client that does not stream.
    let rest: Vec<&AgentEvent> = f.events.iter().filter(|e| !is_stream_piece(e)).collect();
    assert_eq!(rest, plain.events.iter().collect::<Vec<_>>());
    assert_eq!(f.thread.messages, plain.thread.messages);
    assert_eq!(f.thread.notices, plain.thread.notices);
    let sent = |f: &Fixture| -> Vec<Vec<Message>> {
        f.requests().into_iter().map(|r| r.messages).collect()
    };
    assert_eq!(sent(&f), sent(&plain));
}

/// The server sends the start of a stream and then nothing: the pieces are shown, a cancel
/// ends the run at once, and the half reply is not kept.
#[tokio::test]
async fn a_cancel_stops_a_model_call_in_the_middle_of_its_stream() {
    use std::io::{Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for mut stream in listener.incoming().flatten() {
            let _ = stream.read(&mut [0u8; 8192]);
            let events = [
                json!({ "type": "message_start", "message": { "model": "m", "content": [], "usage": { "input_tokens": 1 } } }),
                json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
                json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "half a re" } }),
            ];
            let body = events.iter().fold(String::new(), |mut out, e| {
                out.push_str(&format!("data: {e}\n\n"));
                out
            });
            let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n";
            let _ = stream.write_all(format!("{head}{body}").as_bytes());
            let _ = stream.flush();
            // Kept open: the stream never ends.
            held.push(stream);
        }
    });
    let client = ModelClient::Anthropic(
        crate::llm::AnthropicClient::from_vars("low", &|name| match name {
            "ANTHROPIC_API_KEY" => Some("k".to_string()),
            "ANTHROPIC_BASE_URL" => Some(base.clone()),
            _ => None,
        })
        .unwrap(),
    );
    let mut f = Fixture::new(Vec::new());
    let cancel = RunCancel::new();
    f.thread.cancel = Some(cancel.clone());
    let started = std::time::Instant::now();
    let mut events = Vec::new();
    // The cancel comes when the piece is on screen, so it is in the middle of the stream.
    let stop = cancel.clone();
    let end = AgentRunner {
        client: &client,
        ..runner(&f.client, &f.root, &f.config)
    }
    .send(&mut f.thread, "go", &mut |event| {
        if matches!(event, AgentEvent::MessageDelta { .. }) {
            stop.cancel();
        }
        events.push(event);
    })
    .await
    .unwrap();
    assert_eq!(end, RunEnd::Cancelled);
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    assert!(events.contains(&AgentEvent::MessageDelta {
        text: "half a re".to_string()
    }));
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AgentEvent::Message { .. }))
    );
    assert_eq!(f.thread.run.phase(), crate::agent::RunPhase::Ended);
    // Only the user's prompt: no part of the half reply is in the thread.
    assert_eq!(f.thread.messages.len(), 1);
    assert_eq!(f.thread.messages[0].role, Role::User);
}

#[tokio::test]
async fn a_rate_limit_ends_the_run_with_its_reset_time_in_the_thread_and_its_list_row() {
    use std::io::{Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    // One 429 that asks for an hour: over the retry cap, so it is not retried.
    std::thread::spawn(move || {
        let body =
            r#"{"type":"error","error":{"type":"rate_limit_error","message":"per-minute limit"}}"#;
        if let Some(mut stream) = listener.incoming().flatten().next() {
            let mut seen = [0u8; 8192];
            let _ = stream.read(&mut seen);
            let reply = format!(
                "HTTP/1.1 429 Too Many Requests\r\nretry-after: 3600\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes());
        }
    });
    let client = ModelClient::Anthropic(
        crate::llm::AnthropicClient::from_vars("low", &|name| match name {
            "ANTHROPIC_API_KEY" => Some("k".to_string()),
            "ANTHROPIC_BASE_URL" => Some(base.clone()),
            _ => None,
        })
        .unwrap(),
    );
    let mut f = Fixture::new(Vec::new());
    let mut events = Vec::new();
    let err = AgentRunner {
        client: &client,
        ..runner(&f.client, &f.root, &f.config)
    }
    .send(&mut f.thread, "go", &mut |e| events.push(e))
    .await
    .unwrap_err();
    assert!(
        matches!(&err, AgentError::Llm(LlmError::RateLimited { .. })),
        "{err}"
    );
    assert!(
        err.to_string()
            .contains("rate limit hit (HTTP 429), resets at")
    );
    let limit = f.thread.rate_limit.clone().expect("the limit is kept");
    assert_eq!(limit.reset_ms, Some(limit.at_ms + 3_600_000));
    assert_eq!(limit.message, "per-minute limit");
    let notice = |e: &AgentEvent| matches!(e, AgentEvent::Notice { text } if text.starts_with("Rate limit hit (HTTP 429)") && text.contains("(in 1 h 0 min)"));
    assert!(events.iter().any(notice), "{events:?}");
    assert!(f.thread.notices.iter().any(|n| notice(&n.event)));
    // Saved, the thread list shows the error and the limit.
    let store = crate::agent::ThreadStore::new(&f.root);
    let header = crate::agent::ThreadHeader {
        id: f.thread.id.clone(),
        goal: String::new(),
        title: None,
        provider: "anthropic".into(),
        model: "m".into(),
        effort: None,
        created_ms: 1,
        origin: crate::agent::ThreadOrigin::Root,
        worktree: None,
        archived: false,
        orchestrate: false,
        wake_on_child_done: false,
        prompted_by_call: None,
    };
    store
        .create(
            &header,
            &AgentThread::new(f.thread.id.clone(), ".".into(), String::new()),
        )
        .unwrap();
    store.save(&mut f.thread, 0).unwrap();
    let row = store.summaries().unwrap().remove(0);
    assert_eq!(row.status, crate::agent::ThreadRunStatus::Error);
    assert_eq!(row.rate_limit, Some(limit));
    // The next run clears it.
    f.thread.run = Default::default();
    let _ = AgentRunner {
        client: &client,
        ..runner(&f.client, &f.root, &f.config)
    }
    .send(&mut f.thread, "again", &mut |_| {})
    .await;
    assert_eq!(f.thread.rate_limit, None);
}

#[tokio::test]
async fn a_cancel_stops_a_running_tool_and_answers_every_call() {
    let script = "sleep 60 & echo $! > pid; wait";
    let mut f = Fixture::new(vec![reply(
        vec![
            ContentBlock::ToolUse {
                id: "c1".to_string(),
                name: "run_command".to_string(),
                input: json!({ "argv": ["sh", "-c", script] }),
            },
            ContentBlock::ToolUse {
                id: "c2".to_string(),
                name: "read_file".to_string(),
                input: json!({ "path": "a/f.txt" }),
            },
        ],
        StopReason::ToolUse,
    )]);
    f.thread
        .allowed_commands
        .insert(vec!["sh".to_string(), "-c".to_string(), script.to_string()]);
    let cancel = RunCancel::new();
    f.thread.cancel = Some(cancel.clone());
    cancel_when_written(&cancel, f.root.join("pid"));
    let started = std::time::Instant::now();
    assert_eq!(f.send("go").await, RunEnd::Cancelled);
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    assert!(process_ends(&f.root.join("pid")).await);
    // The history is valid for the next request: both calls have a result.
    let results: Vec<(String, bool)> = f.thread.messages[2]
        .content
        .iter()
        .filter_map(|b| match b {
            ContentBlock::ToolResult {
                tool_use_id,
                is_error,
                ..
            } => Some((tool_use_id.clone(), *is_error)),
            _ => None,
        })
        .collect();
    assert_eq!(
        results,
        [("c1".to_string(), true), ("c2".to_string(), true)]
    );
}

#[tokio::test]
async fn a_cancelled_command_ends_cancelled() {
    let argv: Vec<String> = ["sh", "-c", "sleep 60 & echo $! > pid; wait"]
        .map(str::to_string)
        .to_vec();
    let mut f = Fixture::new(Vec::new());
    f.thread.allowed_commands.insert(argv.clone());
    let cancel = RunCancel::new();
    f.thread.cancel = Some(cancel.clone());
    cancel_when_written(&cancel, f.root.join("pid"));
    let end = runner(&f.client, &f.root, &f.config)
        .command(&mut f.thread, argv, &mut |_| {})
        .await
        .unwrap();
    assert_eq!(end, RunEnd::Cancelled);
    assert!(process_ends(&f.root.join("pid")).await);
    let log = f.thread.run.unsaved();
    assert_eq!(log[log.len() - 1].event, crate::agent::RunEvent::Cancel);
}

/// The thread of a fixture under a new store, saved mid-step: its last message is a tool
/// call and no result was saved.
fn interrupted_thread(f: &mut Fixture) -> crate::agent::ThreadStore {
    let store = crate::agent::ThreadStore::new(&f.root);
    let header = crate::agent::ThreadHeader {
        id: f.thread.id.clone(),
        goal: String::new(),
        title: None,
        provider: "anthropic".to_string(),
        model: "m".to_string(),
        effort: None,
        created_ms: 1,
        origin: crate::agent::ThreadOrigin::Root,
        worktree: None,
        archived: false,
        orchestrate: false,
        wake_on_child_done: false,
        prompted_by_call: None,
    };
    store.create(&header, &f.thread).unwrap();
    f.thread.run.start(false);
    f.thread.run.apply(RunEvent::Send).unwrap();
    f.thread.push_user_blocks(vec![ContentBlock::Text {
        text: "go".to_string(),
    }]);
    f.thread.messages.push(Message {
        role: Role::Assistant,
        content: vec![ContentBlock::ToolUse {
            id: "c1".to_string(),
            name: "read_file".to_string(),
            input: json!({ "path": "a/f.txt" }),
        }],
        raw: None,
    });
    f.thread.run.apply(RunEvent::ToolUse).unwrap();
    store.save(&mut f.thread, 0).unwrap();
    store
}

#[tokio::test]
async fn decide_logs_the_answer_and_resumes() {
    use crate::agent::DecideInput;
    let mut f = Fixture::new(vec![
        call(
            "c1",
            "write_file",
            json!({ "path": "b/new.txt", "content": "x" }),
        ),
        text("written"),
    ]);
    assert!(matches!(f.send("write b").await, RunEnd::Paused(_)));
    let header = saved_header("t1", None, None);
    let events = &mut f.events;
    let end = runner(&f.client, &f.root, &f.config)
        .decide(
            DecideInput {
                header: &header,
                thread: &mut f.thread,
                decision: Decision::Deny,
            },
            &mut |e| events.push(e),
        )
        .await
        .unwrap();
    assert_eq!(end, RunEnd::Done(StopReason::EndTurn));
    let log = std::fs::read_to_string(crate::feedback::FeedbackLog::path(&f.root)).unwrap();
    assert!(log.contains("\"deny\""), "{log}");
}

#[tokio::test]
async fn a_run_that_stopped_mid_step_resumes_with_every_call_answered() {
    let mut f = Fixture::new(vec![text("resumed")]);
    let store = interrupted_thread(&mut f);
    let (_, loaded, saved) = store.load(&f.thread.id).unwrap();
    assert_eq!(loaded.run.phase(), RunPhase::RunningTools);
    f.thread = loaded;
    assert_eq!(f.send("carry on").await, RunEnd::Done(StopReason::EndTurn));
    let ModelClient::Scripted(scripted) = &f.client else {
        panic!("scripted client");
    };
    let request = scripted.requests().remove(0);
    // The request history has a result for the interrupted call, then the new text.
    let last = request.messages.last().unwrap();
    assert!(matches!(
        &last.content[0],
        ContentBlock::ToolResult { tool_use_id, is_error: true, content, .. }
            if tool_use_id == "c1" && content.starts_with("interrupted")
    ));
    assert!(matches!(&last.content[1], ContentBlock::Text { text } if text == "carry on"));
    store.save(&mut f.thread, saved).unwrap();
    let log = store.transitions(&f.thread.id).unwrap();
    assert_eq!(
        log.iter()
            .map(|t| t.event)
            .filter(|e| *e == RunEvent::Interrupted)
            .count(),
        1
    );
    assert_eq!(crate::agent::RunMachine::replay(&log), Ok(log.len()));
}

/// A restart right after the user allowed a call: the log no longer asks for it, and
/// keeps the results the step already had.
#[tokio::test]
async fn a_restart_after_a_decision_keeps_the_known_results_and_asks_nothing_again() {
    use crate::agent::{ThreadSaver, ThreadStore};
    let mut f = Fixture::new(vec![
        calls(&[
            ("c1", "todo", json!({ "items": [] })),
            (
                "c2",
                "write_file",
                json!({ "path": "b/new.txt", "content": "x" }),
            ),
        ]),
        text("never saved"),
        text("carried on"),
    ]);
    let store = ThreadStore::new(&f.root);
    store
        .create(&saved_header("t1", None, None), &f.thread)
        .unwrap();
    assert!(matches!(f.send("go").await, RunEnd::Paused(_)));
    let known = f.thread.pending.as_ref().unwrap().known_results();
    assert_eq!(known.len(), 1);
    let saved = store.save(&mut f.thread, 0).unwrap();
    let saver = ThreadSaver::new(ThreadStore::new(&f.root), saved);
    // What a process that dies while the call runs leaves behind.
    let mut left = None;
    AgentRunner {
        saver: Some(&saver),
        ..runner(&f.client, &f.root, &f.config)
    }
    .resume(&mut f.thread, Decision::AllowOnce, &mut |event| {
        if matches!(&event, AgentEvent::ToolResult { id, .. } if id == "c2") {
            left = Some(store.load("t1").unwrap().1);
        }
    })
    .await
    .unwrap();
    let left = left.unwrap();
    assert!(
        left.pending.is_none(),
        "the allowed call is not asked again"
    );
    f.thread = left;
    f.send("carry on").await;
    assert_valid_history(&f.thread.messages);
    assert_eq!(f.thread.messages[2].content[0], known[0]);
    let results = tool_results(&f.thread.messages[2]);
    assert!(results[1].0.starts_with("interrupted"), "{results:?}");
    assert!(f.thread.step_results.is_empty());
}

#[tokio::test]
async fn session_trace_matches_the_sent_system_prompt() {
    use crate::agent::{ThreadSaver, ThreadStore};
    let mut f = Fixture::new(vec![text("reply")]);
    let store = ThreadStore::new(&f.root);
    store
        .create(&saved_header("t1", None, None), &f.thread)
        .unwrap();
    let saver = ThreadSaver::new(store, 0);
    AgentRunner {
        saver: Some(&saver),
        ..runner(&f.client, &f.root, &f.config)
    }
    .send(&mut f.thread, "inspect this", &mut |_| {})
    .await
    .unwrap();
    let path = crate::scope::UserState::dir(&f.root).join("threads/t1.trace.ndjson");
    let call: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let ModelClient::Scripted(client) = &f.client else {
        unreachable!()
    };
    assert_eq!(call["system"], client.requests()[0].system);
    assert!(call["sections"].as_array().is_some_and(|v| !v.is_empty()));
    assert!(call["input"].to_string().contains("inspect this"));
    assert!(call["output"].to_string().contains("reply"));
}

#[tokio::test]
async fn a_paused_thread_keeps_its_call_open() {
    let mut f = Fixture::new(vec![call(
        "c1",
        "write_file",
        json!({ "path": "b/new.txt", "content": "x" }),
    )]);
    assert!(matches!(f.send("write b").await, RunEnd::Paused(_)));
    let mut copy = f.thread.clone();
    copy.close_interrupted();
    assert_eq!(copy.messages, f.thread.messages, "pending: no repair");
}

#[tokio::test]
async fn a_failed_step_is_saved_by_the_step_before_it() {
    // The second model call fails; the caller saves nothing.
    let mut f = Fixture::new(vec![call("c1", "read_file", json!({ "path": "a/f.txt" }))]);
    let store = crate::agent::ThreadStore::new(&f.root);
    let header = crate::agent::ThreadHeader {
        id: f.thread.id.clone(),
        goal: String::new(),
        title: None,
        provider: "anthropic".to_string(),
        model: "m".to_string(),
        effort: None,
        created_ms: 1,
        origin: crate::agent::ThreadOrigin::Root,
        worktree: None,
        archived: false,
        orchestrate: false,
        wake_on_child_done: false,
        prompted_by_call: None,
    };
    store.create(&header, &f.thread).unwrap();
    let saver = crate::agent::ThreadSaver::new(crate::agent::ThreadStore::new(&f.root), 0);
    let events = &mut f.events;
    let run = AgentRunner {
        saver: Some(&saver),
        ..runner(&f.client, &f.root, &f.config)
    }
    .send(&mut f.thread, "go", &mut |e| events.push(e))
    .await;
    assert!(run.is_err());
    let (_, loaded, _) = store.load(&f.thread.id).unwrap();
    assert_eq!(loaded.messages.len(), 3, "{:?}", loaded.messages);
    assert!(matches!(
        &loaded.messages[2].content[0],
        ContentBlock::ToolResult { .. }
    ));
}

#[tokio::test]
async fn auto_permissions_run_out_of_scope_and_spec_writes() {
    let mut f = Fixture::new(vec![
        call(
            "c1",
            "write_file",
            json!({ "path": "b/new.txt", "content": "x" }),
        ),
        call(
            "c2",
            "write_file",
            json!({ "path": "a/.connor.md", "content": "notes" }),
        ),
        text("written"),
    ]);
    let auto = AgentRunner {
        limits: RunLimits {
            permissions: crate::agent::PermissionMode::Auto,
            ..runner(&f.client, &f.root, &f.config).limits
        },
        ..runner(&f.client, &f.root, &f.config)
    };
    let events = &mut f.events;
    let end = auto
        .send(&mut f.thread, "write b, then the spec", &mut |e| {
            events.push(e);
        })
        .await
        .unwrap();
    assert!(
        f.root.join("b/new.txt").exists(),
        "the write outside the scope ran without asking"
    );
    assert_eq!(end, RunEnd::Done(StopReason::EndTurn));
    assert_eq!(
        std::fs::read_to_string(f.root.join("a/.connor.md")).unwrap(),
        "notes"
    );
}

#[tokio::test]
async fn auto_permissions_ask_before_a_command_leaves_the_sandbox() {
    if crate::agent::Sandbox::detect() == crate::agent::Sandbox::None {
        crate::scope::test_skip::skipped("no OS sandbox");
        return;
    }
    let mut f = Fixture::new(vec![
        call("c1", "run_command", json!({ "argv": ["touch", "b/x"] })),
        text("done"),
    ]);
    f.root = crate::agent::tools::tests::repo_outside_temp("runner-auto");
    let auto = AgentRunner {
        limits: RunLimits {
            permissions: crate::agent::PermissionMode::Auto,
            ..runner(&f.client, &f.root, &f.config).limits
        },
        ..runner(&f.client, &f.root, &f.config)
    };
    let events = &mut f.events;
    let end = auto
        .send(&mut f.thread, "touch b", &mut |e| events.push(e))
        .await
        .unwrap();
    assert!(
        matches!(end, RunEnd::Paused(Approval::Unsandboxed { .. })),
        "{end:?}"
    );
    assert!(!f.root.join("b/x").exists());
    assert_eq!(
        f.resume(Decision::AllowOnce).await,
        RunEnd::Done(StopReason::EndTurn)
    );
    assert!(f.root.join("b/x").exists());
}

#[tokio::test]
async fn out_of_scope_write_pauses_then_allow_once_runs_it() {
    let mut f = Fixture::new(vec![
        call(
            "c1",
            "write_file",
            json!({ "path": "b/new.txt", "content": "x" }),
        ),
        text("written"),
    ]);
    let end = f.send("write b").await;
    assert!(matches!(end, RunEnd::Paused(Approval::Write { .. })));
    assert!(!f.root.join("b/new.txt").exists());
    assert!(f.thread.pending.is_some());
    let err = runner(&f.client, &f.root, &f.config)
        .send(&mut f.thread.clone(), "again", &mut |_| {})
        .await
        .unwrap_err();
    assert!(matches!(err, AgentError::AwaitingApproval));

    assert_eq!(
        f.resume(Decision::AllowOnce).await,
        RunEnd::Done(StopReason::EndTurn)
    );
    assert_eq!(
        std::fs::read_to_string(f.root.join("b/new.txt")).unwrap(),
        "x"
    );
    assert_eq!(f.thread.scope, "a");
    assert!(f.thread.pending.is_none());
}

#[tokio::test]
async fn allow_always_widens_scope_to_common_ancestor() {
    let mut f = Fixture::new(vec![
        call(
            "c1",
            "write_file",
            json!({ "path": "b/new.txt", "content": "x" }),
        ),
        text("ok"),
    ]);
    f.send("write b").await;
    f.resume(Decision::AllowAlways).await;
    assert_eq!(f.thread.scope, ".");
    assert!(f.events.contains(&AgentEvent::ScopeChanged {
        scope: ".".to_string()
    }));
}

#[tokio::test]
async fn deny_returns_an_error_result_and_continues() {
    let mut f = Fixture::new(vec![
        call("c1", "run_command", json!({ "argv": ["touch", "a/x"] })),
        text("understood"),
    ]);
    f.send("touch").await;
    assert_eq!(
        f.resume(Decision::Deny).await,
        RunEnd::Done(StopReason::EndTurn)
    );
    assert!(!f.root.join("a/x").exists());
    assert_eq!(
        tool_results(&f.thread.messages[2]),
        [("denied by the user".to_string(), true)]
    );
}

#[tokio::test]
async fn allow_always_command_is_remembered() {
    let argv = json!({ "argv": ["touch", "a/x"] });
    let mut f = Fixture::new(vec![
        call("c1", "run_command", argv.clone()),
        call("c2", "run_command", argv),
        text("ok"),
    ]);
    f.send("touch twice").await;
    assert_eq!(
        f.resume(Decision::AllowAlways).await,
        RunEnd::Done(StopReason::EndTurn)
    );
    assert!(f.root.join("a/x").exists());
}

#[tokio::test]
async fn step_limit_stops_the_run() {
    let responses = (0..5)
        .map(|i| call(&format!("c{i}"), "list_dir", json!({ "path": "a" })))
        .collect();
    let mut f = Fixture::new(responses);
    assert_eq!(f.send("loop").await, RunEnd::StepLimit);
    assert_eq!(f.requests().len(), 4);
}

#[tokio::test]
async fn a_cut_off_reply_closes_its_calls_and_goes_on() {
    let mut truncated = call("c1", "list_dir", json!({ "path": "a" }));
    truncated.stop = StopReason::MaxTokens;
    let mut f = Fixture::new(vec![truncated, text("ok")]);
    assert_eq!(f.send("go").await, RunEnd::Done(StopReason::EndTurn));
    let results = tool_results(&f.thread.messages[2]);
    assert_eq!(results.len(), 1);
    assert!(results[0].1);
    // The note is in the same message, and it starts no user turn.
    assert_eq!(f.thread.messages[2].content.len(), 2);
    assert_eq!(f.thread.turn_start(), 0);
}

#[tokio::test]
async fn replies_that_are_always_cut_off_end_the_run() {
    let cut = || {
        let mut reply = text("part");
        reply.stop = StopReason::MaxTokens;
        reply
    };
    let mut f = Fixture::new((0..20).map(|_| cut()).collect());
    let mut runner = runner(&f.client, &f.root, &f.config);
    runner.limits.max_steps = 10;
    let end = runner.send(&mut f.thread, "go", &mut |_| {}).await.unwrap();
    assert_eq!(end, RunEnd::Done(StopReason::MaxTokens));
    assert_eq!(f.requests().len(), 6);
}

fn full(mut reply: ModelResponse) -> ModelResponse {
    reply.stop = StopReason::ContextFull;
    reply
}

#[tokio::test]
async fn a_reply_that_fills_the_context_window_compacts_and_goes_on() {
    let cut = full(call("c1", "list_dir", json!({ "path": "a" })));
    let mut f = Fixture::new(vec![text("one"), cut, text("SUMMARY"), text("ok")]);
    f.send("first").await;
    assert_eq!(f.send("second").await, RunEnd::Done(StopReason::EndTurn));
    let requests = f.requests();
    assert_eq!(requests.len(), 4);
    assert!(requests[2].tool_names.is_empty(), "the summary call");
    assert!(requests[3].system.contains("SUMMARY"));
    let last = &requests[3].messages;
    assert!(!format!("{last:?}").contains("first"));
    assert_valid_history(last);
    assert!(
        tool_results(last.last().unwrap())[0].1,
        "the call did not run"
    );
    assert!(format!("{:?}", last.last()).contains("filled the context window"));
}

#[tokio::test]
async fn a_full_context_window_inside_a_long_turn_compacts_its_earlier_steps() {
    let mut f = long_turn(
        6,
        0,
        vec![full(text("part")), text("SUMMARY"), text("done")],
    );
    send_with_threshold(&mut f, "do the task", 0).await;
    let requests = f.requests();
    assert_eq!(requests.len(), 9);
    let last = &requests[8].messages;
    assert!(last.len() < requests[6].messages.len());
    assert!(format!("{:?}", last[0]).contains("do the task"));
    assert_valid_history(last);
}

#[tokio::test]
async fn a_full_context_window_with_nothing_to_compact_ends_the_run_as_cut_off() {
    let mut f = Fixture::new(vec![full(text("part"))]);
    assert_eq!(f.send("go").await, RunEnd::Done(StopReason::ContextFull));
    assert_eq!(f.requests().len(), 1);
}

#[tokio::test]
async fn rule_change_adds_a_note_to_the_next_user_turn() {
    let mut f = Fixture::new(vec![text("one"), text("two")]);
    f.send("first").await;
    std::fs::write(f.root.join("AGENTS.md"), "Changed rule.\n").unwrap();
    f.send("second").await;
    let requests = f.requests();
    assert!(requests[1].system.contains("Changed rule."));
    let last_user = requests[1].messages.last().unwrap();
    assert!(
        matches!(&last_user.content[1], ContentBlock::Text { text } if text.contains("Rules changed"))
    );
}

/// Writes `script` as a hook and lists it in the root `.connor.jsonc`.
fn add_hook(root: &Path, event: &str, tools: &[&str], script: &str) {
    let name = format!("hook-{event}.sh");
    std::fs::write(root.join(&name), script).unwrap();
    let path = root.join(crate::scope::META_FILE);
    let mut meta: serde_json::Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| json!({ "title": "R", "oneLiner": "r", "hooks": [] }));
    meta["hooks"].as_array_mut().unwrap().push(json!({
        "event": event,
        "command": ["sh", root.join(&name).display().to_string()],
        "tools": tools,
    }));
    std::fs::write(path, meta.to_string()).unwrap();
}

fn hook_outcomes(events: &[AgentEvent]) -> Vec<(String, String)> {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Hook { event, outcome, .. } => {
                Some((event.as_str().to_string(), outcome.clone()))
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn pre_tool_hook_blocks_with_a_reason_the_model_sees() {
    let mut f = Fixture::new(vec![
        call(
            "c1",
            "write_file",
            json!({ "path": "a/new.txt", "content": "x" }),
        ),
        text("ok"),
    ]);
    add_hook(
        &f.root,
        "pre_tool",
        &["write_file"],
        "echo 'no writes here' >&2; exit 2",
    );
    assert_eq!(f.send("write").await, RunEnd::Done(StopReason::EndTurn));
    assert!(!f.root.join("a/new.txt").exists());
    assert_eq!(
        tool_results(&f.thread.messages[2]),
        [("blocked by hook: no writes here".to_string(), true)]
    );
    assert_eq!(
        hook_outcomes(&f.events),
        [("pre_tool".to_string(), "block".to_string())]
    );
}

#[tokio::test]
async fn post_tool_hook_context_is_appended_to_the_result() {
    let mut f = Fixture::new(vec![
        call("c1", "read_file", json!({ "path": "a/f.txt" })),
        text("ok"),
    ]);
    add_hook(&f.root, "post_tool", &[], "echo 'remember the tests'");
    f.send("read").await;
    let results = tool_results(&f.thread.messages[2]);
    assert!(
        results[0].0.ends_with("\n[hook] remember the tests"),
        "{results:?}"
    );
}

#[tokio::test]
async fn a_read_in_a_nested_component_adds_its_local_rules_once() {
    let mut f = Fixture::new(vec![
        calls(&[
            ("c1", "read_file", json!({ "path": "a/b/x.rs" })),
            ("c2", "read_file", json!({ "path": "a/b/y.rs" })),
        ]),
        text("ok"),
    ]);
    std::fs::create_dir_all(f.root.join("a/b")).unwrap();
    std::fs::write(f.root.join("a/b/.connor.jsonc"), r#"{ "title": "B" }"#).unwrap();
    std::fs::write(
        f.root.join("a/b/.connor.md"),
        "```connor\ncomponent a/b\nnever a/c\n```\n",
    )
    .unwrap();
    std::fs::write(f.root.join("a/b/x.rs"), "fn x() {}\n").unwrap();
    std::fs::write(f.root.join("a/b/y.rs"), "fn y() {}\n").unwrap();
    assert_eq!(f.send("read").await, RunEnd::Done(StopReason::EndTurn));
    let results = tool_results(&f.thread.messages[2]);
    assert!(
        results[0]
            .0
            .contains("[context] LOCAL RULES for component `a/b`"),
        "{results:?}"
    );
    assert!(results[0].0.contains("never a/c"), "{results:?}");
    assert!(
        !results[1].0.contains("LOCAL RULES"),
        "once per thread: {results:?}"
    );
    assert!(f.thread.loaded_components.contains("a/b"));
}

fn calls(items: &[(&str, &str, serde_json::Value)]) -> ModelResponse {
    let blocks = items
        .iter()
        .map(|(id, name, input)| ContentBlock::ToolUse {
            id: (*id).to_string(),
            name: (*name).to_string(),
            input: input.clone(),
        })
        .collect();
    reply(blocks, StopReason::ToolUse)
}

#[tokio::test]
async fn read_only_calls_keep_call_order_and_their_hooks() {
    let mut f = Fixture::new(vec![
        calls(&[
            ("c1", "read_file", json!({ "path": "a/f.txt" })),
            ("c2", "list_dir", json!({ "path": "a" })),
            ("c3", "read_file", json!({ "path": "a/missing.txt" })),
            (
                "c4",
                "write_file",
                json!({ "path": "a/new.txt", "content": "x" }),
            ),
            ("c5", "load_rules", json!({ "path": "a" })),
        ]),
        text("ok"),
    ]);
    add_hook(
        &f.root,
        "pre_tool",
        &["list_dir"],
        "echo 'no listing' >&2; exit 2",
    );
    add_hook(&f.root, "post_tool", &[], "echo seen");
    assert_eq!(f.send("read").await, RunEnd::Done(StopReason::EndTurn));
    let results = tool_results(&f.thread.messages[2]);
    let ids: Vec<String> = f.thread.messages[2]
        .content
        .iter()
        .filter_map(|b| match b {
            ContentBlock::ToolResult { tool_use_id, .. } => Some(tool_use_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(ids, ["c1", "c2", "c3", "c4", "c5"]);
    assert!(results[0].0.contains("hello") && results[0].0.ends_with("[hook] seen"));
    assert_eq!(
        results[1],
        ("blocked by hook: no listing".to_string(), true)
    );
    assert!(
        results[2].1 && results[2].0.ends_with("[hook] seen"),
        "{results:?}"
    );
    assert!(!results[3].1 && results[3].0.ends_with("[hook] seen"));
    assert!(f.root.join("a/new.txt").exists());
    // Pre hooks in call order (c2 blocked: no post hook for it), then post hooks.
    let outcomes = hook_outcomes(&f.events);
    let pre: Vec<&str> = outcomes
        .iter()
        .filter(|(e, _)| e == "pre_tool")
        .map(|(_, o)| o.as_str())
        .collect();
    assert_eq!(pre, ["block"]);
    let post = outcomes.iter().filter(|(e, _)| e == "post_tool").count();
    assert_eq!(post, 4);
}

/// Each read waits on a FIFO that a writer fills in reverse order: run one after the
/// other, the first read would wait forever.
#[cfg(unix)]
#[tokio::test]
async fn read_only_calls_run_at_the_same_time() {
    let mut f = Fixture::new(vec![
        calls(&[
            ("c1", "read_file", json!({ "path": "a/p1" })),
            ("c2", "read_file", json!({ "path": "a/p2" })),
        ]),
        text("ok"),
    ]);
    for pipe in ["a/p1", "a/p2"] {
        let status = std::process::Command::new("mkfifo")
            .arg(f.root.join(pipe))
            .status()
            .unwrap();
        assert!(status.success());
    }
    let root = f.root.clone();
    std::thread::spawn(move || {
        std::fs::write(root.join("a/p2"), "two\n").unwrap();
        std::fs::write(root.join("a/p1"), "one\n").unwrap();
    });
    let end = tokio::time::timeout(std::time::Duration::from_secs(20), f.send("read")).await;
    let Ok(end) = end else {
        // Free the waiting read so the runtime can shut down, then fail.
        let p1 = f.root.join("a/p1");
        std::thread::spawn(move || std::fs::write(p1, ""));
        panic!("the reads ran one after the other");
    };
    assert_eq!(end, RunEnd::Done(StopReason::EndTurn));
    let results = tool_results(&f.thread.messages[2]);
    assert!(
        results[0].0.contains("one") && results[1].0.contains("two"),
        "{results:?}"
    );
}

#[tokio::test]
async fn turn_end_hook_sends_the_agent_back_once() {
    let mut f = Fixture::new(vec![text("done"), text("checked")]);
    add_hook(
        &f.root,
        "turn_end",
        &[],
        "if [ -f marker ]; then exit 0; fi; touch marker; echo 'run connor check first' >&2; exit 2",
    );
    assert_eq!(f.send("finish").await, RunEnd::Done(StopReason::EndTurn));
    let requests = f.requests();
    assert_eq!(requests.len(), 2);
    let last_user = requests[1].messages.last().unwrap();
    assert!(
        matches!(&last_user.content[0], ContentBlock::Text { text } if text == "[hook] run connor check first")
    );
    assert_eq!(
        hook_outcomes(&f.events),
        [("turn_end".to_string(), "block".to_string())]
    );
}

const VALID_META: &str = "{ \"title\": \"T\", \"oneLiner\": \"O\" }\n";

/// A root and an `a` component; `a/sub/Cargo.toml` then is a C0001 finding in `a`.
fn gated_repo(f: &Fixture) {
    std::fs::write(f.root.join(".connor.jsonc"), VALID_META).unwrap();
    std::fs::write(f.root.join("a/.connor.jsonc"), VALID_META).unwrap();
}

fn write_manifest() -> ModelResponse {
    call(
        "w1",
        "write_file",
        json!({ "path": "a/sub/Cargo.toml", "content": "[package]\nname = \"x\"\n" }),
    )
}

#[tokio::test]
async fn turn_gate_sends_the_model_back_then_lets_the_user_override() {
    let mut f = Fixture::new(vec![write_manifest(), text("done"), text("still done")]);
    gated_repo(&f);
    let end = f.send("add a package").await;
    let RunEnd::Paused(Approval::TurnGate { reason }) = end else {
        panic!("the gate should hold the turn: {end:?}");
    };
    assert!(reason.contains("C0001"), "{reason}");
    let requests = f.requests();
    assert_eq!(requests.len(), 3, "the model went back once");
    let note = requests[2].messages.last().unwrap();
    assert!(
        matches!(&note.content[0], ContentBlock::Text { text } if text.starts_with("[gate]") && text.contains("C0001"))
    );
    assert!(f.thread.pending.is_some());
    assert_eq!(f.thread.run.phase(), RunPhase::Paused);
    let end = f.resume(Decision::AllowOnce).await;
    assert_eq!(end, RunEnd::Done(StopReason::EndTurn));
    assert_eq!(f.thread.run.phase(), RunPhase::Ended);
    assert!(f.thread.pending.is_none());
}

#[tokio::test]
async fn denying_the_gate_sends_the_model_back_and_asks_again() {
    let mut f = Fixture::new(vec![
        write_manifest(),
        text("done"),
        text("still done"),
        text("and again"),
    ]);
    gated_repo(&f);
    assert!(matches!(
        f.send("add a package").await,
        RunEnd::Paused(Approval::TurnGate { .. })
    ));
    assert!(matches!(
        f.resume(Decision::Deny).await,
        RunEnd::Paused(Approval::TurnGate { .. })
    ));
    assert_eq!(f.requests().len(), 4);
}

/// The step limit stops a run before its gate: "continue" is still held for what that run
/// wrote.
#[tokio::test]
async fn a_turn_after_the_step_limit_is_checked_against_the_old_baseline() {
    let list = |id: &str| call(id, "list_dir", json!({ "path": "a" }));
    let mut f = Fixture::new(vec![
        write_manifest(),
        list("c2"),
        list("c3"),
        list("c4"),
        // This turn writes a clean file, which would else take a new baseline.
        call(
            "w2",
            "write_file",
            json!({ "path": "a/note.txt", "content": "x" }),
        ),
        text("done"),
        text("still done"),
        text("ok"),
    ]);
    gated_repo(&f);
    assert_eq!(f.send("add a package").await, RunEnd::StepLimit);
    let end = f.send("continue").await;
    let RunEnd::Paused(Approval::TurnGate { reason }) = end else {
        panic!("the gate should hold the turn: {end:?}");
    };
    assert!(reason.contains("C0001"), "{reason}");
    // The turn after a checked turn starts new.
    f.resume(Decision::AllowOnce).await;
    assert_eq!(f.send("thanks").await, RunEnd::Done(StopReason::EndTurn));
    assert!(f.thread.turn_files().is_empty());
    assert!(f.thread.turn_gate.is_none());
}

#[tokio::test]
async fn a_finding_from_before_the_turn_is_not_new() {
    let mut f = Fixture::new(vec![
        call(
            "w1",
            "write_file",
            json!({ "path": "a/note.txt", "content": "x" }),
        ),
        text("done"),
    ]);
    gated_repo(&f);
    std::fs::create_dir_all(f.root.join("a/sub")).unwrap();
    std::fs::write(f.root.join("a/sub/Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
    assert_eq!(
        f.send("write a note").await,
        RunEnd::Done(StopReason::EndTurn)
    );
    assert_eq!(f.requests().len(), 2, "no gate note");
}

#[tokio::test]
async fn component_checks_warn_the_next_turn_without_blocking() {
    let mut f = Fixture::new(vec![
        call(
            "c1",
            "write_file",
            json!({ "path": "a/x.rs", "content": "bad" }),
        ),
        text("done"),
        call(
            "c2",
            "write_file",
            json!({ "path": "a/x.rs", "content": "good" }),
        ),
        text("fixed"),
    ]);
    std::fs::write(
        f.root.join("a/.connor.jsonc"),
        json!({ "title": "A", "oneLiner": "a", "checks": [ { "command":
                ["sh", "-c", "grep -q good a/x.rs || { echo 'x.rs is bad'; exit 1; }"] } ] })
        .to_string(),
    )
    .unwrap();
    let checks = |events: &[AgentEvent]| -> Vec<bool> {
        events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::Check { run } => Some(run.ok),
                _ => None,
            })
            .collect()
    };
    assert_eq!(f.send("write").await, RunEnd::Done(StopReason::EndTurn));
    assert_eq!(checks(&f.events), [false]);
    assert_eq!(
        f.requests().len(),
        2,
        "a failed check does not send the agent back"
    );
    f.events.clear();
    assert_eq!(f.send("fix it").await, RunEnd::Done(StopReason::EndTurn));
    let sent = &f.requests()[2].messages;
    let user = &sent[sent.len() - 1].content;
    assert!(
        matches!(&user[0], ContentBlock::Text { text }
                if text.starts_with("[check]") && text.contains("x.rs is bad") && text.contains("in `a`")),
        "{user:?}"
    );
    assert!(matches!(&user[1], ContentBlock::Text { text } if text == "fix it"));
    assert_eq!(checks(&f.events), [true]);
    assert!(matches!(
        f.thread.messages.last().unwrap().role,
        Role::Assistant
    ));
}

#[test]
fn preview_shows_the_wrapped_message_without_changing_the_thread() {
    let f = Fixture::new(vec![]);
    std::fs::write(
            f.root.join(META_FILE),
            json!({ "title": "R", "oneLiner": "r", "prompt": { "userPrefix": "Be brief.", "systemSuffix": "Run checks." } }).to_string(),
        )
        .unwrap();
    std::fs::write(
        f.root.join("a").join(META_FILE),
        json!({ "title": "A", "oneLiner": "a", "prompt": { "userSuffix": "Stay in a." },
                "hooks": [ { "event": "user_prompt_submit", "command": ["guard.sh"] } ] })
        .to_string(),
    )
    .unwrap();
    let before = f.thread.clone();
    let p = AgentRunner::preview(&f.root, &f.thread, "fix it");
    assert_eq!(p.user_message, "Be brief.\n\nfix it\n\nStay in a.");
    assert_eq!(
        p.wraps
            .iter()
            .map(|w| w.folder.as_str())
            .collect::<Vec<_>>(),
        [".", "a"]
    );
    assert!(p.system.ends_with("Run checks."), "{}", p.system);
    assert!(p.items.iter().any(|i| i.source == "goal"));
    assert_eq!(
        p.total_tokens,
        p.items.iter().map(|i| i.tokens).sum::<u64>()
    );
    assert_eq!(p.prompt_hooks, ["guard.sh"]);
    assert_eq!(
        serde_json::to_value(&f.thread).unwrap(),
        serde_json::to_value(&before).unwrap(),
        "preview changes nothing"
    );
}

#[tokio::test]
async fn prompt_hook_blocks_or_adds_context() {
    let mut f = Fixture::new(vec![text("ok")]);
    add_hook(
        &f.root,
        "user_prompt_submit",
        &[],
        r#"case "$(cat)" in *secret*) echo 'no secrets' >&2; exit 2;; *) echo 'scope is a';; esac"#,
    );
    assert_eq!(
        f.send("my secret").await,
        RunEnd::Blocked("no secrets".to_string())
    );
    assert!(f.thread.messages.is_empty());
    assert!(f.requests().is_empty());
    f.send("hello").await;
    let sent = &f.requests()[0].messages[0];
    assert!(matches!(&sent.content[1], ContentBlock::Text { text } if text == "[hook] scope is a"));
}

#[path = "runner_hooks_test.rs"]
mod hook_runs;

#[tokio::test]
async fn failing_hook_is_reported_and_does_not_block() {
    let mut f = Fixture::new(vec![
        call("c1", "list_dir", json!({ "path": "a" })),
        text("ok"),
    ]);
    add_hook(&f.root, "pre_tool", &[], "exit 7");
    assert_eq!(f.send("list").await, RunEnd::Done(StopReason::EndTurn));
    assert!(!tool_results(&f.thread.messages[2])[0].1);
    assert_eq!(
        hook_outcomes(&f.events),
        [("pre_tool".to_string(), "failed".to_string())]
    );
}

#[tokio::test]
async fn approved_command_blocked_by_sandbox_asks_again_then_runs_unsandboxed() {
    if crate::agent::Sandbox::detect() == crate::agent::Sandbox::None {
        crate::scope::test_skip::skipped("no OS sandbox");
        return;
    }
    let mut f = Fixture::new(vec![
        call("c1", "run_command", json!({ "argv": ["touch", "b/x"] })),
        text("done"),
    ]);
    f.root = crate::agent::tools::tests::repo_outside_temp("runner");
    assert!(matches!(
        f.send("touch b").await,
        RunEnd::Paused(Approval::Command { .. })
    ));
    assert!(matches!(
        f.resume(Decision::AllowOnce).await,
        RunEnd::Paused(Approval::Unsandboxed { .. })
    ));
    assert!(!f.root.join("b/x").exists());
    assert_eq!(
        f.resume(Decision::AllowOnce).await,
        RunEnd::Done(StopReason::EndTurn)
    );
    assert!(f.root.join("b/x").exists());
}

#[tokio::test]
async fn compaction_replaces_old_turns_with_a_summary_in_the_system_prompt() {
    let mut f = Fixture::new(vec![
        call("c1", "read_file", json!({ "path": "a/f.txt" })),
        text("read it"),
        text("SUMMARY: read a/f.txt"),
        text("second answer"),
    ]);
    f.send("first task").await;
    assert_eq!(f.thread.messages.len(), 4);
    f.thread.context_tokens = 1_000;
    // A pin stays in the system prompt and is not summarised again (#728).
    f.thread.prompt_parts.pins.push(crate::agent::PinnedFile {
        path: "a/pin.txt".into(),
        text: "PINNED_TEXT".into(),
    });
    let parts = f.thread.prompt_parts.clone();
    let runner = AgentRunner {
        client: &f.client,
        workspace_root: &f.root,
        config: &f.config,
        model: "m",
        limits: RunLimits {
            max_tokens: 1000,
            max_steps: 4,
            compact_at_tokens: 500,
            permissions: crate::agent::PermissionMode::Ask,
        },
        saver: None,
        threads: None,
    };
    let events = &mut f.events;
    runner
        .send(&mut f.thread, "second task", &mut |e| events.push(e))
        .await
        .unwrap();
    // The summary call saw the old turns; the old turns are gone from history.
    let requests = f.requests();
    let summary_request = &requests[2];
    assert!(summary_request.tool_names.is_empty());
    assert!(format!("{:?}", summary_request.messages).contains("read_file"));
    assert!(
        format!("{:?} {}", summary_request.messages, summary_request.system)
            .contains("pinned files) stays as it is: do not repeat it")
    );
    assert!(requests[3].system.contains("PINNED_TEXT"));
    assert_eq!(f.thread.prompt_parts, parts);
    assert_eq!(f.thread.summary.as_deref(), Some("SUMMARY: read a/f.txt"));
    assert!(
        matches!(&f.thread.messages[0].content[0], ContentBlock::Text { text } if text == "second task")
    );
    assert!(
        requests[3]
            .system
            .contains("EARLIER CONVERSATION (summary of compacted turns):\nSUMMARY: read a/f.txt")
    );
    assert!(f.events.iter().any(|e| matches!(
        e,
        AgentEvent::Compacted {
            removed_messages: 4,
            ..
        }
    )));
}

#[tokio::test]
async fn a_summary_that_was_cut_off_is_asked_again_and_never_used() {
    let cut = |stop: StopReason| {
        let mut reply = text("SUMMARY: the goal is");
        reply.stop = stop;
        reply
    };
    let mut f = Fixture::new(vec![
        text("one"),
        text("two"),
        cut(StopReason::MaxTokens),
        text("SHORT SUMMARY"),
    ]);
    f.send("first").await;
    f.send("second").await;
    let compacted = runner(&f.client, &f.root, &f.config)
        .compact(&mut f.thread, None, &mut |_| {})
        .await
        .unwrap();
    assert!(compacted);
    assert_eq!(f.thread.summary.as_deref(), Some("SHORT SUMMARY"));
    assert!(format!("{:?}", f.requests()[3].messages).contains("at most 600 words"));

    for stops in [
        vec![StopReason::ContextFull, StopReason::MaxTokens],
        vec![StopReason::Refusal("no".to_string())],
    ] {
        let mut replies = vec![text("one"), text("two")];
        replies.extend(stops.into_iter().map(cut));
        let mut f = Fixture::new(replies);
        f.send("first").await;
        f.send("second").await;
        let before = f.thread.messages.clone();
        let err = runner(&f.client, &f.root, &f.config)
            .compact(&mut f.thread, None, &mut |_| {})
            .await
            .unwrap_err();
        assert!(err.to_string().contains("no summary"), "{err}");
        assert!(f.thread.summary.is_none());
        assert_eq!(f.thread.messages, before);
    }
}

#[tokio::test]
async fn nothing_to_compact_with_a_single_prompt() {
    let mut f = Fixture::new(vec![text("one")]);
    f.send("only").await;
    let runner = runner(&f.client, &f.root, &f.config);
    let compacted = runner
        .compact(&mut f.thread, None, &mut |_| {})
        .await
        .unwrap();
    assert!(!compacted);
    assert_eq!(f.thread.messages.len(), 2);
}

#[tokio::test]
async fn compact_now_passes_the_focus_and_reports_tokens() {
    let mut f = Fixture::new(vec![
        text("first answer with many words in it"),
        text("second answer"),
        text("S"),
    ]);
    f.send("first task, a long prompt about the API").await;
    f.send("second task").await;
    let runner = runner(&f.client, &f.root, &f.config);
    let events = &mut f.events;
    let compacted = runner
        .compact(&mut f.thread, Some("keep the API decisions"), &mut |e| {
            events.push(e);
        })
        .await
        .unwrap();
    assert!(compacted);
    let requests = f.requests();
    let prompt = format!("{:?}", requests[2].messages);
    assert!(
        prompt.contains("FOCUS (from the user): keep the API decisions"),
        "{prompt}"
    );
    assert_eq!(f.thread.summary.as_deref(), Some("S"));
    let (before, after) = f
        .events
        .iter()
        .find_map(|e| match e {
            AgentEvent::Compacted {
                tokens_before,
                tokens_after,
                ..
            } => Some((*tokens_before, *tokens_after)),
            _ => None,
        })
        .unwrap();
    assert!(after < before, "{before} -> {after}");
    // Without a focus the prompt has no focus line.
    assert!(!AgentRunner::summary_prompt(None).contains("FOCUS"));
    assert!(!AgentRunner::summary_prompt(Some("  ")).contains("FOCUS"));
}

/// A long single turn: `steps` reads of a 200-line file; the last read reports
/// `last_input` tokens. Then `tail` responses.
fn long_turn(steps: usize, last_input: u64, tail: Vec<ModelResponse>) -> Fixture {
    let mut responses: Vec<ModelResponse> = (0..steps)
        .map(|i| {
            call(
                &format!("c{i}"),
                "read_file",
                json!({ "path": "a/big.txt" }),
            )
        })
        .collect();
    if let Some(last) = responses.last_mut() {
        last.usage.input_tokens = last_input;
    }
    responses.extend(tail);
    let f = Fixture::new(responses);
    let big = (0..200)
        .map(|i| format!("line {i} of the output"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(f.root.join("a/big.txt"), big).unwrap();
    f
}

async fn send_with_threshold(f: &mut Fixture, text: &str, compact_at_tokens: u64) {
    let runner = AgentRunner {
        limits: RunLimits {
            max_tokens: 1000,
            max_steps: 10,
            compact_at_tokens,
            permissions: crate::agent::PermissionMode::Ask,
        },
        ..runner(&f.client, &f.root, &f.config)
    };
    let events = &mut f.events;
    runner
        .send(&mut f.thread, text, &mut |e| events.push(e))
        .await
        .unwrap();
}

/// Starts with a user text, roles alternate, and every tool result answers a call of
/// the message before it (valid for Anthropic and OpenAI).
fn assert_valid_history(messages: &[Message]) {
    assert_eq!(messages[0].role, Role::User);
    assert!(matches!(messages[0].content[0], ContentBlock::Text { .. }));
    for pair in messages.windows(2) {
        assert_ne!(pair[0].role, pair[1].role);
    }
    for (i, message) in messages.iter().enumerate() {
        for block in &message.content {
            if let ContentBlock::ToolResult { tool_use_id, .. } = block {
                assert!(
                    messages[i - 1].content.iter().any(
                        |b| matches!(b, ContentBlock::ToolUse { id, .. } if id == tool_use_id)
                    )
                );
            }
        }
    }
}

fn pruned_event(events: &[AgentEvent]) -> Option<usize> {
    events.iter().find_map(|e| match e {
        AgentEvent::Pruned { results, .. } => Some(*results),
        _ => None,
    })
}

#[tokio::test]
async fn long_turn_over_the_threshold_prunes_old_results_without_a_model_call() {
    let mut f = long_turn(6, 3_500, vec![text("done")]);
    send_with_threshold(&mut f, "do the task", 3_000).await;
    // 6 steps, the last 4 stay: 2 results pruned, which is enough; no summary call.
    assert_eq!(pruned_event(&f.events), Some(2));
    assert!(
        !f.events
            .iter()
            .any(|e| matches!(e, AgentEvent::Compacted { .. }))
    );
    let requests = f.requests();
    assert_eq!(requests.len(), 7);
    let last = &requests[6].messages;
    assert!(tool_results(&last[2])[0].0.contains("pruned by Connor"));
    assert!(tool_results(&last[4])[0].0.contains("pruned by Connor"));
    assert!(!tool_results(&last[6])[0].0.contains("pruned by Connor"));
    assert_valid_history(last);
    assert_eq!(
        f.thread
            .rewritten_messages
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        vec![2, 4]
    );
}

/// `long_turn` whose first read is in the component `a/b`, with rules longer than what a
/// pruned result keeps at its end.
fn long_turn_with_local_rules(last_input: u64, tail: Vec<ModelResponse>) -> Fixture {
    let mut f = long_turn(0, 0, vec![]);
    let read = |id: &str, path: &str| call(id, "read_file", json!({ "path": path }));
    let mut responses = vec![read("c0", "a/b/x.rs")];
    responses.extend((1..6).map(|i| read(&format!("c{i}"), "a/big.txt")));
    responses[5].usage.input_tokens = last_input;
    responses.extend(tail);
    f.client = ModelClient::Scripted(ScriptedClient::new(responses));
    std::fs::create_dir_all(f.root.join("a/b")).unwrap();
    std::fs::write(f.root.join("a/b/.connor.jsonc"), r#"{ "title": "B" }"#).unwrap();
    let rules = (0..60)
        .map(|i| format!("- Rule {i}: keep this in mind."))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(f.root.join("a/b/AGENTS.md"), rules).unwrap();
    std::fs::write(f.root.join("a/b/x.rs"), "fn x() {}\n").unwrap();
    f
}

fn has_local_rules(message: &Message) -> bool {
    let results = tool_results(message);
    results[0].0.contains("LOCAL RULES for component `a/b`") && results[0].0.contains("- Rule 30:")
}

#[tokio::test]
async fn local_rules_that_pruning_cut_come_again_on_the_next_access() {
    let again = call("c6", "read_file", json!({ "path": "a/b/x.rs" }));
    let mut f = long_turn_with_local_rules(3_500, vec![again, text("done")]);
    send_with_threshold(&mut f, "do the task", 3_000).await;
    assert!(pruned_event(&f.events).is_some());
    let requests = f.requests();
    assert!(has_local_rules(&requests[1].messages[2]));
    let last = &requests[7].messages;
    assert!(!has_local_rules(&last[2]), "pruned");
    assert!(has_local_rules(last.last().unwrap()), "added again");
}

#[tokio::test]
async fn local_rules_that_compaction_dropped_come_again_on_the_next_access() {
    let again = call("c6", "read_file", json!({ "path": "a/b/x.rs" }));
    let mut f = long_turn_with_local_rules(0, vec![text("done"), text("S"), again, text("ok")]);
    send_with_threshold(&mut f, "do the task", 0).await;
    assert!(f.thread.loaded_components.contains("a/b"));
    let compacted = runner(&f.client, &f.root, &f.config)
        .compact(&mut f.thread, None, &mut |_| {})
        .await
        .unwrap();
    assert!(compacted);
    assert!(f.thread.loaded_components.is_empty());
    send_with_threshold(&mut f, "go on", 0).await;
    let requests = f.requests();
    assert!(has_local_rules(
        requests.last().unwrap().messages.last().unwrap()
    ));
}

#[test]
fn local_rules_still_whole_in_the_history_stay_loaded() {
    let result = |content: &str| ContentBlock::ToolResult {
        tool_use_id: "c1".into(),
        content: content.into(),
        is_error: false,
    };
    let rules = "[context] LOCAL RULES for component `a/b` (…)\n- keep";
    let mark = "[… 9 lines / 900 chars pruned by Connor to save context …]";
    for (content, kept) in [
        (format!("fn x() {{}}\n\n{rules}"), true),
        (format!("fn x() {{}}\n{mark}\n{rules}"), true),
        (format!("fn x() {{}}\n\n{rules}\n{mark}\nend"), false),
        (format!("fn x() {{}}\n{mark}\nend"), false),
    ] {
        let mut thread = AgentThread::new("t".into(), "a".into(), String::new());
        thread.loaded_components.insert("a/b".into());
        thread.push_user_blocks(vec![result(&content)]);
        thread.forget_cut_rules();
        assert_eq!(thread.loaded_components.contains("a/b"), kept, "{content}");
    }
}

#[tokio::test]
async fn cached_tokens_count_once_against_the_threshold() {
    // 2,000 cached tokens: inside the 2,500 input of the Responses API, apart from
    // Anthropic's.
    for (provider, context, pruned) in [
        (Provider::OpenAi, 2_500, None),
        (Provider::OpenRouter, 2_500, None),
        (Provider::Anthropic, 4_500, Some(2)),
    ] {
        let cached = |mut response: ModelResponse| {
            response.usage.input_tokens = 2_500;
            response.usage.output_tokens = 0;
            response.usage.cache_read_tokens = 2_000;
            response.message.raw = Some(RawTurn {
                provider,
                items: Vec::new(),
            });
            response
        };
        let mut f = long_turn(0, 0, vec![]);
        let mut responses: Vec<ModelResponse> = (0..6)
            .map(|i| {
                call(
                    &format!("c{i}"),
                    "read_file",
                    json!({ "path": "a/big.txt" }),
                )
            })
            .collect();
        responses.push(text("done"));
        let responses = responses.into_iter().enumerate();
        // Only the last read and the answer report tokens.
        let responses = responses.map(|(i, r)| if i < 5 { r } else { cached(r) });
        f.client = ModelClient::Scripted(ScriptedClient::new(responses.collect()));
        send_with_threshold(&mut f, "do the task", 3_000).await;
        assert_eq!(pruned_event(&f.events), pruned, "{provider:?}");
        assert_eq!(f.thread.context_tokens, context, "{provider:?}");
    }
}

#[tokio::test]
async fn long_turn_still_over_after_pruning_is_compacted_inside_the_turn() {
    let mut f = long_turn(6, 9_000, vec![text("SUMMARY mid"), text("done")]);
    let store = ThreadStore::new(&f.root);
    store
        .create(&saved_header("t1", None, None), &f.thread)
        .unwrap();
    send_with_threshold(&mut f, "do the task", 3_000).await;
    assert_eq!(pruned_event(&f.events), Some(2));
    assert!(f.events.iter().any(|e| matches!(
        e,
        AgentEvent::Compacted {
            removed_messages: 4,
            ..
        }
    )));
    let requests = f.requests();
    let summary = format!("{:?}", requests[6].messages);
    assert!(summary.contains("middle of the current turn"), "{summary}");
    assert!(
        summary.contains("<prompt>\\ndo the task\\n</prompt>"),
        "{summary}"
    );
    assert!(summary.contains("Assistant called read_file"));
    // The model continues from the note (with the prompt), then the last 4 steps.
    let last = &requests[7].messages;
    assert_valid_history(last);
    assert_eq!(last.len(), 1 + 4 * 2);
    assert!(matches!(
        &last[0].content[0],
        ContentBlock::Text { text } if text.starts_with(super::super::prune::MID_TURN_NOTE)
            && text.ends_with("do the task")
    ));
    assert!(requests[7].system.contains("SUMMARY mid"));
    assert_eq!(f.thread.compacted_messages, 4);
    // Saved after the run (the cut messages were never saved), then loaded.
    let saved = store.save(&mut f.thread, 0).unwrap();
    let (_, loaded, loaded_saved) = store.load("t1").unwrap();
    assert_eq!(loaded_saved, saved);
    assert_eq!(loaded.messages, f.thread.messages);
    assert_eq!(loaded.compacted_messages, 4);
    assert_eq!(loaded.summary.as_deref(), Some("SUMMARY mid"));
}

/// The prompt after the step limit joins the last results: compaction cuts there, and
/// takes those results along.
#[tokio::test]
async fn compaction_cuts_at_a_prompt_that_joined_tool_results() {
    let mut f = long_turn(10, 9_000, vec![text("SUMMARY old"), text("done")]);
    let store = ThreadStore::new(&f.root);
    store
        .create(&saved_header("t1", None, None), &f.thread)
        .unwrap();
    send_with_threshold(&mut f, "old task", 0).await;
    assert_eq!(
        f.thread.run.outcome(),
        Some(crate::agent::run_phase::RunOutcome::StepLimit)
    );
    let saved = store.save(&mut f.thread, 0).unwrap();
    send_with_threshold(&mut f, "new task", 3_000).await;
    let requests = f.requests();
    let summary = format!("{:?}", requests[10].messages);
    assert!(!summary.contains("middle of the current turn"), "{summary}");
    let last = &requests[11].messages;
    assert_valid_history(last);
    assert_eq!(last.len(), 1);
    let sent = format!("{last:?}");
    assert!(
        sent.contains("new task") && !sent.contains("old task"),
        "{sent}"
    );
    store.save(&mut f.thread, saved).unwrap();
    let (_, loaded, _) = store.load("t1").unwrap();
    assert_eq!(loaded.messages, f.thread.messages);
}

#[tokio::test]
async fn manual_compact_of_a_single_long_turn_cuts_inside_it() {
    let mut f = long_turn(6, 0, vec![text("done"), text("S")]);
    send_with_threshold(&mut f, "do the task", 0).await;
    let runner = runner(&f.client, &f.root, &f.config);
    let compacted = runner
        .compact(&mut f.thread, None, &mut |_| {})
        .await
        .unwrap();
    assert!(compacted);
    assert_eq!(f.thread.summary.as_deref(), Some("S"));
    assert_eq!(f.thread.compacted_messages, 4);
    assert_valid_history(&f.thread.messages);
    // Too few steps left for another cut.
    let compacted = runner
        .compact(&mut f.thread, None, &mut |_| {})
        .await
        .unwrap();
    assert!(!compacted);
}

#[tokio::test]
async fn context_receipt_lists_prompt_parts_and_warns_over_budget() {
    let mut f = Fixture::new(vec![text("ok"), text("ok")]);
    f.send("go").await;
    let context = f.events.iter().find_map(|e| match e {
        AgentEvent::Context {
            items,
            total_tokens,
        } => Some((items.clone(), *total_tokens)),
        _ => None,
    });
    let (items, total) = context.unwrap();
    let sources: Vec<&str> = items.iter().map(|i| i.source.as_str()).collect();
    assert_eq!(sources.first(), Some(&"instructions"));
    assert!(
        sources.contains(&"AGENTS.md") && sources.contains(&"goal"),
        "{sources:?}"
    );
    assert_eq!(total, items.iter().map(|i| i.tokens).sum::<u64>());
    assert!(
        !f.events
            .iter()
            .any(|e| matches!(e, AgentEvent::Notice { text } if text.contains("budget")))
    );
    std::fs::write(f.root.join("AGENTS.md"), "x".repeat(600_000)).unwrap();
    f.events.clear();
    f.send("again").await;
    assert!(f.events.iter().any(
        |e| matches!(e, AgentEvent::Notice { text } if text.contains("over the budget of 128000"))
    ));
}

#[tokio::test]
async fn prompt_wrap_applies_to_requests_not_history() {
    let mut f = Fixture::new(vec![text("ok")]);
    std::fs::write(
            f.root.join(".connor.jsonc"),
            r#"{ "title": "R", "oneLiner": "r", "prompt": { "systemPrefix": "SYS-PRE", "systemSuffix": "SYS-SUF", "userPrefix": "U-PRE", "userSuffix": "Answer briefly." } }"#,
        )
        .unwrap();
    std::fs::write(
        f.root.join("a/.connor.jsonc"),
        r#"{ "title": "A", "oneLiner": "a", "prompt": { "userSuffix": "Stay in a/." } }"#,
    )
    .unwrap();
    f.send("do it").await;
    let request = &f.requests()[0];
    assert!(request.system.starts_with("SYS-PRE\n\n"));
    assert!(request.system.ends_with("\n\nSYS-SUF"));
    assert!(matches!(
        &request.messages[0].content[0],
        ContentBlock::Text { text } if text == "U-PRE\n\ndo it\n\nAnswer briefly.\n\nStay in a/."
    ));
    assert!(
        matches!(&f.thread.messages[0].content[0], ContentBlock::Text { text } if text == "do it")
    );
    assert!(f.events.iter().any(|e| matches!(e, AgentEvent::Context { items, .. } if items.iter().any(|i| i.source == "system prefix"))));
}

/// A minimal stdio MCP server (one JSON-RPC message per line): tools `echo` and
/// `other`; each `echo` call appends "<pid> <text>" to `calls.log` in its folder.
const FAKE_MCP: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      ver=$(printf '%s\n' "$line" | sed -n 's/.*"protocolVersion":"\([^"]*\)".*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"%s","capabilities":{"tools":{}},"serverInfo":{"name":"fake","version":"1"}}}\n' "$id" "$ver" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"echo","description":"Echo the text.","inputSchema":{"type":"object","properties":{"text":{"type":"string"}}}},{"name":"other","inputSchema":{"type":"object"}}]}}\n' "$id" ;;
    *'"method":"tools/call"'*)
      text=$(printf '%s\n' "$line" | sed -n 's/.*"text":"\([^"]*\)".*/\1/p')
      echo "$$ $text" >> calls.log
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"echo: %s"},{"type":"image","data":"AA==","mimeType":"image/png"}]}}\n' "$id" "$text" ;;
    *'"id":'*)
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"no such method"}}\n' "$id" ;;
  esac
done
"#;

/// Lists the fake server (or `command`) as MCP server `fake` in the root `.connor.jsonc`.
fn add_mcp(root: &Path, command: Option<Vec<String>>) {
    std::fs::write(root.join("fake-mcp.sh"), FAKE_MCP).unwrap();
    let command = command.unwrap_or_else(|| {
        vec![
            "sh".to_string(),
            root.join("fake-mcp.sh").display().to_string(),
        ]
    });
    std::fs::write(
        root.join(META_FILE),
        json!({ "title": "R", "oneLiner": "r", "hooks": [],
                "mcp": { "fake": { "command": command, "tools": ["echo"] } } })
        .to_string(),
    )
    .unwrap();
}

fn mcp_calls(root: &Path) -> Vec<String> {
    std::fs::read_to_string(root.join("calls.log"))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

#[tokio::test]
async fn mcp_tools_are_offered_with_a_prefix_and_need_approval() {
    let input = json!({ "text": "hi" });
    let mut f = Fixture::new(vec![
        call("c1", "mcp__fake__echo", input.clone()),
        text("ok"),
    ]);
    add_mcp(&f.root, None);
    let end = f.send("echo").await;
    assert_eq!(
        end,
        RunEnd::Paused(Approval::Mcp {
            server: "fake".to_string(),
            tool: "echo".to_string(),
            input,
        })
    );
    let names = &f.requests()[0].tool_names;
    assert_eq!(names.len(), 17, "{names:?}");
    assert_eq!(
        names.last().map(String::as_str),
        Some("mcp__fake__echo"),
        "`other` is not on the allowlist"
    );
    assert!(mcp_calls(&f.root).is_empty());
    assert_eq!(
        f.resume(Decision::AllowOnce).await,
        RunEnd::Done(StopReason::EndTurn)
    );
    assert_eq!(
        tool_results(&f.thread.messages[2]),
        [("echo: hi\n[image omitted]".to_string(), false)]
    );
    assert_eq!(mcp_calls(&f.root).len(), 1);
    assert!(f.thread.allowed_mcp_tools.is_empty());
}

#[tokio::test]
async fn mcp_allow_always_remembers_the_tool_and_reuses_the_server() {
    let mut f = Fixture::new(vec![
        call("c1", "mcp__fake__echo", json!({ "text": "one" })),
        call("c2", "mcp__fake__echo", json!({ "text": "two" })),
        text("ok"),
    ]);
    add_mcp(&f.root, None);
    f.send("echo twice").await;
    assert_eq!(
        f.resume(Decision::AllowAlways).await,
        RunEnd::Done(StopReason::EndTurn)
    );
    assert!(
        f.thread
            .allowed_mcp_tools
            .contains(&("fake".to_string(), "echo".to_string()))
    );
    let calls = mcp_calls(&f.root);
    let pids: Vec<&str> = calls.iter().filter_map(|c| c.split(' ').next()).collect();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(pids[0], pids[1], "one server process for the thread");
}

/// The addresses are private, so an allowed fetch ends with an error and no request.
fn fetches(id: &str, hosts: &[&str]) -> ModelResponse {
    let calls = hosts.iter().enumerate().map(|(at, host)| {
        let input = json!({ "url": format!("http://{host}/page") });
        ContentBlock::ToolUse {
            id: format!("{id}{at}"),
            name: "web_fetch".to_string(),
            input,
        }
    });
    reply(calls.collect(), StopReason::ToolUse)
}

fn fetch_of(host: &str) -> RunEnd {
    RunEnd::Paused(Approval::Fetch {
        host: host.to_string(),
        url: format!("http://{host}/page"),
    })
}

#[tokio::test]
async fn web_fetch_asks_once_for_each_new_host_in_ask_mode() {
    let mut f = Fixture::new(vec![
        fetches("a", &["10.0.0.1", "10.0.0.1", "10.0.0.2"]),
        fetches("b", &["10.0.0.1", "10.0.0.2"]),
        text("ok"),
    ]);
    assert_eq!(f.send("read").await, fetch_of("10.0.0.1"));
    assert_eq!(f.resume(Decision::AllowOnce).await, fetch_of("10.0.0.2"));
    // A denied host is asked again.
    assert_eq!(f.resume(Decision::Deny).await, fetch_of("10.0.0.2"));
    assert_eq!(
        f.resume(Decision::AllowAlways).await,
        RunEnd::Done(StopReason::EndTurn)
    );
    let ran: Vec<bool> = [2, 4]
        .iter()
        .flat_map(|at| tool_results(&f.thread.messages[*at]))
        .map(|(content, _)| content.contains("not a public address"))
        .collect();
    assert_eq!(ran, [true, true, false, true, true]);
}

#[tokio::test]
async fn web_fetch_asks_nothing_in_plan_mode_and_in_auto() {
    let calls = || vec![fetches("a", &["10.0.0.1", "10.0.0.2"]), text("ok")];
    let mut plan = Fixture::new(calls());
    plan.thread.plan = true;
    assert_eq!(plan.send("read").await, RunEnd::Done(StopReason::EndTurn));
    let mut auto = Fixture::new(calls());
    let mut runner = runner(&auto.client, &auto.root, &auto.config);
    runner.limits.permissions = crate::agent::PermissionMode::Auto;
    let end = runner.send(&mut auto.thread, "read", &mut |_| {}).await;
    assert_eq!(end.unwrap(), RunEnd::Done(StopReason::EndTurn));
    for thread in [&plan.thread, &auto.thread] {
        for (content, _) in tool_results(&thread.messages[2]) {
            assert!(content.contains("not a public address"), "{content}");
        }
    }
}

#[tokio::test]
async fn mcp_pre_tool_hook_blocks_before_the_approval() {
    let mut f = Fixture::new(vec![
        call("c1", "mcp__fake__echo", json!({ "text": "x" })),
        text("ok"),
    ]);
    add_mcp(&f.root, None);
    add_hook(
        &f.root,
        "pre_tool",
        &["mcp__fake__echo"],
        "echo 'no MCP' >&2; exit 2",
    );
    assert_eq!(f.send("echo").await, RunEnd::Done(StopReason::EndTurn));
    assert_eq!(
        tool_results(&f.thread.messages[2]),
        [("blocked by hook: no MCP".to_string(), true)]
    );
    assert!(mcp_calls(&f.root).is_empty());
}

#[tokio::test]
async fn mcp_server_that_fails_is_a_notice_and_the_run_continues() {
    let mut f = Fixture::new(vec![text("ok")]);
    add_mcp(
        &f.root,
        Some(vec![
            "sh".to_string(),
            "-c".to_string(),
            "echo 'bad token' >&2; exit 3".to_string(),
        ]),
    );
    assert_eq!(f.send("go").await, RunEnd::Done(StopReason::EndTurn));
    assert_eq!(f.requests()[0].tool_names.len(), 16);
    let notice = f.events.iter().find_map(|e| match e {
        AgentEvent::Notice { text } if text.contains("MCP server `fake`") => Some(text),
        _ => None,
    });
    assert!(
        notice.is_some_and(|t| t.contains("bad token")),
        "{:?}",
        f.events
    );
}

// --- delegate ---

use crate::agent::store::{ThreadHeader, ThreadStore};
use crate::agent::thread::DelegationStatus;

fn saved_header(id: &str, parent: Option<&str>, call: Option<&str>) -> ThreadHeader {
    ThreadHeader {
        title: None,
        id: id.to_string(),
        goal: "g".to_string(),
        provider: "anthropic".to_string(),
        model: "m".to_string(),
        effort: None,
        created_ms: 1,
        origin: crate::agent::ThreadOrigin::from_fields(
            parent.map(str::to_string),
            call.map(str::to_string),
        ),
        worktree: None,
        archived: false,
        orchestrate: false,
        wake_on_child_done: false,
        prompted_by_call: None,
    }
}

/// `a/c` is a child component of the scope `a`; `b` is another component.
fn delegate_fixture(responses: Vec<ModelResponse>) -> Fixture {
    let f = Fixture::new(responses);
    std::fs::create_dir_all(f.root.join("a/c")).unwrap();
    std::fs::write(f.root.join("a/c/.connor.jsonc"), "{}\n").unwrap();
    std::fs::write(f.root.join("b/.connor.jsonc"), "{}\n").unwrap();
    ThreadStore::new(&f.root)
        .create(&saved_header("t1", None, None), &f.thread)
        .unwrap();
    f
}

fn delegate_call(id: &str, component: &str) -> ModelResponse {
    call(
        id,
        "delegate",
        json!({ "component": component, "task": "add x" }),
    )
}

fn delegated(events: &[AgentEvent]) -> Vec<(String, DelegationStatus)> {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Delegated {
                component, status, ..
            } => Some((component.clone(), *status)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn delegate_runs_a_child_thread_and_returns_its_summary() {
    let mut f = delegate_fixture(vec![
        delegate_call("d1", "a/c"),
        call(
            "c1",
            "write_file",
            json!({ "path": "a/c/x.txt", "content": "x" }),
        ),
        text("child added x"),
        text("parent done"),
    ]);
    // The parent's title and archived flag are not the child's.
    ThreadStore::new(&f.root)
        .set_header(&ThreadHeader {
            title: Some("Parent".to_string()),
            archived: true,
            ..saved_header("t1", None, None)
        })
        .unwrap();
    assert_eq!(f.send("go").await, RunEnd::Done(StopReason::EndTurn));
    let results = tool_results(&f.thread.messages[2]);
    assert_eq!(results.len(), 1);
    let (content, is_error) = &results[0];
    assert!(!is_error, "{content}");
    assert!(content.starts_with("child added x\n\n[delegated] thread `"));
    assert!(content.contains("on `a/c`: done; 2 model calls; files written: a/c/x.txt"));
    assert_eq!(
        std::fs::read_to_string(f.root.join("a/c/x.txt")).unwrap(),
        "x"
    );
    assert_eq!(
        delegated(&f.events),
        [
            ("a/c".to_string(), DelegationStatus::Started),
            ("a/c".to_string(), DelegationStatus::Done)
        ]
    );
    // The child's events stay in its own thread.
    assert!(
        !f.events
            .iter()
            .any(|e| matches!(e, AgentEvent::Message { text } if text == "child added x"))
    );
    assert!(
        !f.events
            .iter()
            .any(|e| matches!(e, AgentEvent::ToolCall { name, .. } if name == "write_file"))
    );
    // The caller's stream gets the child's compact progress, between started and done.
    let progress: Vec<(usize, crate::agent::RunPhase, Option<&str>)> = f
        .events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::DelegateProgress {
                tool_call_id,
                component,
                progress,
                ..
            } => {
                assert_eq!((tool_call_id.as_str(), component.as_str()), ("d1", "a/c"));
                Some((progress.steps, progress.phase, progress.tool.as_deref()))
            }
            _ => None,
        })
        .collect();
    use crate::agent::RunPhase::{CallingModel, Ended, Finishing, RunningTools};
    assert_eq!(
        progress,
        [
            (1, CallingModel, None),
            (1, CallingModel, Some("write_file")),
            (1, RunningTools, Some("write_file")),
            (1, RunningTools, None),
            (2, CallingModel, None),
            (2, Finishing, None),
            (2, Ended, None),
        ]
    );
    let at = |want: &dyn Fn(&AgentEvent) -> bool| f.events.iter().position(want).unwrap();
    let started = at(&|e| {
        matches!(
            e,
            AgentEvent::Delegated {
                status: DelegationStatus::Started,
                ..
            }
        )
    });
    let done = at(&|e| {
        matches!(
            e,
            AgentEvent::Delegated {
                status: DelegationStatus::Done,
                ..
            }
        )
    });
    let first = at(&|e| matches!(e, AgentEvent::DelegateProgress { .. }));
    assert!(started < first && first < done);
    // Progress is for display only: it is not a saved notice, and the caller's model gets
    // the child's last message and summary line, nothing else of the child.
    assert!(
        !f.thread
            .notices
            .iter()
            .any(|n| matches!(n.event, AgentEvent::DelegateProgress { .. }))
    );
    assert_eq!(f.thread.notices.len(), 2);
    let sent = &f.requests()[3].messages;
    assert_eq!(sent.len(), 3);
    assert_eq!(tool_results(&sent[2]), results);
    let requests = f.requests();
    assert!(requests[1].system.contains("ACTIVE SCOPE: `a/c`"));
    assert!(requests[1].system.contains("GOAL: add x"));

    let store = ThreadStore::new(&f.root);
    let child = store
        .list()
        .unwrap()
        .into_iter()
        .find(|h| h.id != "t1")
        .unwrap();
    assert_eq!(
        child.origin,
        crate::agent::ThreadOrigin::Delegated {
            parent: "t1".to_string(),
            call: "d1".to_string(),
        }
    );
    assert_eq!(
        child.title, None,
        "the parent's title stays with the parent"
    );
    assert!(
        !child.archived,
        "the parent's archive flag stays with the parent"
    );
    assert_eq!(
        (child.provider.as_str(), child.model.as_str()),
        ("anthropic", "m")
    );
    let (_, thread, _) = store.load(&child.id).unwrap();
    assert_eq!(thread.scope, "a/c");
    assert_eq!(thread.messages.len(), 4);
}

#[tokio::test]
async fn delegate_outside_the_scope_points_to_request_change() {
    let mut f = delegate_fixture(vec![
        delegate_call("d1", "b"),
        delegate_call("d2", "a"),
        text("ok"),
    ]);
    assert_eq!(f.send("go").await, RunEnd::Done(StopReason::EndTurn));
    let outside = tool_results(&f.thread.messages[2]);
    assert!(outside[0].1);
    assert!(outside[0].0.contains("request_change"), "{}", outside[0].0);
    let own = tool_results(&f.thread.messages[4]);
    assert!(own[0].1);
    assert!(own[0].0.contains("your own scope"), "{}", own[0].0);
    assert_eq!(ThreadStore::new(&f.root).list().unwrap().len(), 1);
    assert!(delegated(&f.events).is_empty());
}

#[tokio::test]
async fn child_approval_pauses_the_parent_and_resume_continues_the_child() {
    let mut f = delegate_fixture(vec![
        delegate_call("d1", "a/c"),
        call(
            "c1",
            "write_file",
            json!({ "path": "a/outside.txt", "content": "y" }),
        ),
        text("child wrote it"),
        text("parent done"),
    ]);
    let end = f.send("go").await;
    assert!(
        matches!(&end, RunEnd::Paused(Approval::Write { path, .. }) if path == "a/outside.txt")
    );
    let pending = f.thread.pending.clone().unwrap();
    let child_id = pending.child_thread().unwrap().to_string();
    assert_eq!(pending.head().id, "d1");
    assert!(f.events.iter().any(|e| matches!(
        e,
        AgentEvent::PermissionRequest { tool_call_id, child_thread: Some(c), .. }
            if tool_call_id == "d1" && *c == child_id
    )));
    assert_eq!(
        delegated(&f.events).last().map(|d| d.1),
        Some(DelegationStatus::Paused)
    );

    // A restart: the parent is reloaded from the store and still points at the child.
    let store = ThreadStore::new(&f.root);
    store.save(&mut f.thread, 0).unwrap();
    let (_, reloaded, _) = store.load("t1").unwrap();
    assert_eq!(reloaded.pending, f.thread.pending);
    f.thread = reloaded;

    assert_eq!(
        f.resume(Decision::AllowOnce).await,
        RunEnd::Done(StopReason::EndTurn)
    );
    assert_eq!(
        std::fs::read_to_string(f.root.join("a/outside.txt")).unwrap(),
        "y"
    );
    let results = tool_results(&f.thread.messages[2]);
    assert!(!results[0].1, "{}", results[0].0);
    assert!(results[0].0.starts_with("child wrote it"));
    assert_eq!(f.thread.scope, "a");
    let (_, child, _) = store.load(&child_id).unwrap();
    assert!(child.pending.is_none());
    assert_eq!(child.scope, "a/c");
    assert_eq!(
        delegated(&f.events).last().map(|d| d.1),
        Some(DelegationStatus::Done)
    );
    // The resumed child streams its progress too, and none of it is saved.
    let last = f.events.iter().rev().find_map(|e| match e {
        AgentEvent::DelegateProgress {
            child_thread,
            progress,
            ..
        } => Some((child_thread.clone(), progress.phase)),
        _ => None,
    });
    assert_eq!(last, Some((child_id, crate::agent::RunPhase::Ended)));
    assert!(
        !f.thread
            .notices
            .iter()
            .any(|n| matches!(n.event, AgentEvent::DelegateProgress { .. }))
    );
}

#[tokio::test]
async fn an_answer_on_the_parent_reaches_the_child_that_asked() {
    let ask = json!({ "question": "Which?", "choices": [{ "label": "A" }, { "label": "B" }] });
    let mut f = delegate_fixture(vec![
        delegate_call("d1", "a/c"),
        call("c1", "ask_user", ask),
        text("child done"),
        text("parent done"),
    ]);
    assert!(matches!(
        f.send("go").await,
        RunEnd::Paused(Approval::Question { .. })
    ));
    let pending = f.thread.pending.clone().unwrap();
    let child_id = pending.child_thread().unwrap().to_string();
    f.thread.pending_answer = Some(crate::agent::QuestionAnswer {
        choice: 1,
        note: None,
    });
    assert_eq!(
        f.resume(Decision::AllowOnce).await,
        RunEnd::Done(StopReason::EndTurn)
    );
    assert!(f.thread.pending_answer.is_none());
    let (_, child, _) = ThreadStore::new(&f.root).load(&child_id).unwrap();
    let said = child.messages.iter().flat_map(tool_results).next().unwrap();
    assert!(said.0.starts_with("The user chose: B"), "{}", said.0);
}

/// Paused on a request `write` by the child of a delegated `d1` call: the fixture of
/// the two race tests below.
async fn paused_on_child(extra: Vec<ModelResponse>) -> (Fixture, String) {
    let mut responses = vec![
        delegate_call("d1", "a/c"),
        call(
            "c1",
            "write_file",
            json!({ "path": "a/one.txt", "content": "1" }),
        ),
    ];
    responses.extend(extra);
    let mut f = delegate_fixture(responses);
    f.send("go").await;
    let child_id = f
        .thread
        .pending
        .as_ref()
        .unwrap()
        .child_thread()
        .unwrap()
        .to_string();
    (f, child_id)
}

#[tokio::test]
async fn a_parent_decision_for_an_old_request_is_not_applied_to_the_childs_new_one() {
    let (mut f, child_id) = paused_on_child(vec![
        call(
            "c2",
            "write_file",
            json!({ "path": "a/two.txt", "content": "2" }),
        ),
        text("child done"),
        text("parent done"),
    ])
    .await;
    // The user answers in the child itself: it moves on to a new request.
    let store = ThreadStore::new(&f.root);
    let (_, mut child, saved) = store.load(&child_id).unwrap();
    runner(&f.client, &f.root, &f.config)
        .resume(&mut child, Decision::AllowOnce, &mut |_| {})
        .await
        .unwrap();
    assert_eq!(
        child.pending.as_ref().unwrap().head().id,
        "c2",
        "the child asks about two.txt now"
    );
    store.save(&mut child, saved).unwrap();

    // The parent's "allow" was for one.txt; two.txt stays unwritten and the parent
    // now shows the child's new request.
    let end = f.resume(Decision::AllowOnce).await;
    assert!(
        matches!(&end, RunEnd::Paused(Approval::Write { path, .. }) if path == "a/two.txt"),
        "{end:?}"
    );
    assert!(!f.root.join("a/two.txt").exists());
    let (_, child, _) = store.load(&child_id).unwrap();
    assert_eq!(child.pending.as_ref().unwrap().head().id, "c2");

    // Allowing the shown request applies it.
    assert_eq!(
        f.resume(Decision::AllowOnce).await,
        RunEnd::Done(StopReason::EndTurn)
    );
    assert_eq!(
        std::fs::read_to_string(f.root.join("a/two.txt")).unwrap(),
        "2"
    );
}

/// The user answered in the child itself, and its run did not end done: the parent's model
/// must not hear "done".
#[tokio::test]
async fn a_parent_hears_how_the_run_of_a_child_answered_elsewhere_ended() {
    for (event, says) in [
        (Some(RunEvent::Cancel), "stopped"),
        // The process stopped inside the child's run.
        (None, "interrupted"),
    ] {
        let (mut f, child_id) = paused_on_child(vec![text("parent done")]).await;
        let store = ThreadStore::new(&f.root);
        let (_, mut child, saved) = store.load(&child_id).unwrap();
        child.run.apply(RunEvent::Decision).unwrap();
        if let Some(event) = event {
            child.run.apply(event).unwrap();
        }
        child.drop_pending("not run");
        store.save(&mut child, saved).unwrap();
        assert_eq!(
            f.resume(Decision::AllowOnce).await,
            RunEnd::Done(StopReason::EndTurn)
        );
        let results = tool_results(&f.thread.messages[2]);
        assert!(results[0].1, "{results:?}");
        assert!(results[0].0.contains(says), "{results:?}");
        assert_eq!(
            delegated(&f.events).last().map(|d| d.1),
            Some(DelegationStatus::Failed)
        );
    }
}

#[tokio::test]
async fn a_child_held_by_another_writer_keeps_the_parent_waiting() {
    let (mut f, child_id) = paused_on_child(vec![text("child done"), text("parent done")]).await;
    let store = ThreadStore::new(&f.root);
    let held = store.lock(&child_id).unwrap();
    let end = f.resume(Decision::AllowOnce).await;
    assert!(
        matches!(&end, RunEnd::Paused(Approval::Write { path, .. }) if path == "a/one.txt"),
        "{end:?}"
    );
    assert!(!f.root.join("a/one.txt").exists());
    assert!(f.thread.pending.is_some());
    drop(held);
    assert_eq!(
        f.resume(Decision::AllowOnce).await,
        RunEnd::Done(StopReason::EndTurn)
    );
    assert_eq!(
        std::fs::read_to_string(f.root.join("a/one.txt")).unwrap(),
        "1"
    );
}

#[tokio::test]
async fn resume_of_a_lost_child_is_an_error_result() {
    let mut f = delegate_fixture(vec![
        delegate_call("d1", "a/c"),
        call("c1", "run_command", json!({ "argv": ["touch", "a/c/y"] })),
        text("parent sees the error"),
    ]);
    f.send("go").await;
    let child_id = f
        .thread
        .pending
        .as_ref()
        .unwrap()
        .child_thread()
        .unwrap()
        .to_string();
    std::fs::remove_file(
        crate::scope::UserState::dir(&f.root).join(format!("threads/{child_id}.jsonl")),
    )
    .unwrap();
    assert_eq!(
        f.resume(Decision::AllowOnce).await,
        RunEnd::Done(StopReason::EndTurn)
    );
    assert_eq!(
        tool_results(&f.thread.messages[2]),
        [(
            format!("delegation interrupted; open thread {child_id}"),
            true
        )]
    );
}

#[tokio::test]
async fn delegation_depth_is_limited() {
    let mut f = Fixture::new(vec![delegate_call("d1", "a/c"), text("ok")]);
    std::fs::create_dir_all(f.root.join("a/c")).unwrap();
    std::fs::write(f.root.join("a/c/.connor.jsonc"), "{}\n").unwrap();
    let store = ThreadStore::new(&f.root);
    let empty = AgentThread::new("x".to_string(), ".".to_string(), String::new());
    store
        .create(&saved_header("root", None, None), &empty)
        .unwrap();
    store
        .create(&saved_header("mid", Some("root"), Some("x1")), &empty)
        .unwrap();
    store
        .create(&saved_header("t1", Some("mid"), Some("x2")), &empty)
        .unwrap();
    assert_eq!(f.send("go").await, RunEnd::Done(StopReason::EndTurn));
    let results = tool_results(&f.thread.messages[2]);
    assert!(results[0].1);
    assert!(results[0].0.contains("depth limit (2)"), "{}", results[0].0);
    assert_eq!(store.list().unwrap().len(), 3);
}

#[tokio::test]
async fn delegations_per_turn_are_limited() {
    let calls = (1..=4)
        .map(|i| ContentBlock::ToolUse {
            id: format!("d{i}"),
            name: "delegate".to_string(),
            input: json!({ "component": "a/c", "task": format!("task {i}") }),
        })
        .collect();
    let mut f = delegate_fixture(vec![
        reply(calls, StopReason::ToolUse),
        text("one"),
        text("two"),
        text("three"),
        text("done"),
    ]);
    assert_eq!(f.send("go").await, RunEnd::Done(StopReason::EndTurn));
    let results = tool_results(&f.thread.messages[2]);
    assert_eq!(results.len(), 4);
    assert!(results[..3].iter().all(|r| !r.1));
    assert!(results[3].1);
    assert!(results[3].0.contains("at most 3"), "{}", results[3].0);
    assert_eq!(ThreadStore::new(&f.root).list().unwrap().len(), 4);
}

#[tokio::test]
async fn plan_mode_refuses_writes_and_other_commands_without_asking() {
    let use_tool = |id: &str, name: &str, input: serde_json::Value| ContentBlock::ToolUse {
        id: id.to_string(),
        name: name.to_string(),
        input,
    };
    let mut f = Fixture::new(vec![
        reply(
            vec![
                use_tool(
                    "c1",
                    "write_file",
                    json!({ "path": "a/new.txt", "content": "x" }),
                ),
                use_tool("c2", "run_command", json!({ "argv": ["touch", "a/x"] })),
                use_tool("c3", "run_command", json!({ "argv": ["ls", "a"] })),
                use_tool("c4", "read_file", json!({ "path": "a/f.txt" })),
                use_tool(
                    "c5",
                    "request_change",
                    json!({ "component": "b", "title": "t", "details": "d" }),
                ),
                use_tool("c6", "run_command", json!({ "argv": ["cargo", "test"] })),
            ],
            StopReason::ToolUse,
        ),
        text("here is the plan"),
    ]);
    f.thread.plan = true;
    // "Allow always" from before does not bypass plan mode.
    f.thread
        .allowed_commands
        .insert(vec!["touch".to_string(), "a/x".to_string()]);
    assert_eq!(f.send("plan it").await, RunEnd::Done(StopReason::EndTurn));
    assert!(f.thread.pending.is_none(), "nothing asks for approval");
    assert!(!f.root.join("a/new.txt").exists() && !f.root.join("a/x").exists());
    let results = tool_results(&f.thread.messages[2]);
    let refused: Vec<bool> = results
        .iter()
        .map(|(content, is_error)| *is_error && content.contains("plan mode is on"))
        .collect();
    assert_eq!(refused, [true, true, false, false, true, true]);
    assert!(results[2].0.contains("f.txt"), "{}", results[2].0);
    assert!(results[0].0.contains("git status") && results[0].0.contains("/plan off"));

    let system = &f.requests()[0].system;
    assert!(system.contains("PLAN MODE is on"), "{system}");
    assert!(system.contains("`todo` tool"));
    f.thread.plan = false;
    let preview = AgentRunner::preview(&f.root, &f.thread, "");
    assert!(!preview.system.contains("PLAN MODE"));
    assert!(preview.items.iter().all(|i| i.source != "plan mode"));
}

#[test]
fn plan_commands_are_a_read_only_subset_of_the_allowlist() {
    let argv = |words: &[&str]| json!({ "argv": words });
    for ok in [
        &["git", "status"][..],
        &["git", "diff", "--stat"],
        &["rg", "fn main"],
        &["ls", "-la"],
        &["cargo", "fmt", "--check"],
    ] {
        assert_eq!(
            ToolHelpers::plan_refusal("run_command", &argv(ok)),
            None,
            "{ok:?}"
        );
    }
    for refused in [
        &["cargo", "test"][..],
        &["cargo", "build"],
        &["cargo", "clippy", "--fix"],
        &["cargo", "check", "-p", "x"],
        &["cargo", "clippy"],
        &["connor", "check"],
        &["git", "diff", "--output=x"],
        &["rm", "-rf", "a"],
        &["git", "commit"],
    ] {
        assert!(
            ToolHelpers::plan_refusal("run_command", &argv(refused)).is_some(),
            "{refused:?}"
        );
    }
    for tool in [
        "read_file",
        "list_dir",
        "glob",
        "grep",
        "load_rules",
        "todo",
        "scip_query",
        "web_fetch",
    ] {
        assert_eq!(ToolHelpers::plan_refusal(tool, &json!({})), None);
    }
    // A fresh index runs the indexers; the index on disk does not.
    let refresh = ToolHelpers::plan_refusal("scip_query", &json!({ "refresh": true }));
    assert!(refresh.is_some_and(|text| text.contains("without `refresh`")));
    for tool in [
        "write_file",
        "edit_file",
        "request_change",
        "delegate",
        "mcp__docs__search",
    ] {
        assert!(
            ToolHelpers::plan_refusal(tool, &json!({})).is_some(),
            "{tool}"
        );
    }
}

#[tokio::test]
async fn propose_plan_tool_replaces_the_plan_in_plan_mode() {
    let step = |text: &str| json!({ "text": text, "files": ["a/src/lib.rs"] });
    let mut f = Fixture::new(vec![
        call(
            "c1",
            "propose_plan",
            json!({ "title": "first", "steps": [step("read"), step("fix")] }),
        ),
        call(
            "c2",
            "propose_plan",
            json!({ "title": "second", "steps": [step("fix")], "verify": "cargo test" }),
        ),
        call(
            "c3",
            "propose_plan",
            json!({ "title": "bad", "steps": [{ "text": "x", "files": [] }] }),
        ),
        text("done"),
    ]);
    f.thread.plan = true;
    assert_eq!(f.send("go").await, RunEnd::Done(StopReason::EndTurn));
    let plan = f.thread.proposal.clone().expect("a plan is saved");
    assert_eq!(plan.title, "second", "the second call replaced the plan");
    assert_eq!(plan.steps.len(), 1, "the bad third call changed nothing");
    let plans: Vec<usize> = f
        .events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Proposal { proposal } => {
                Some(proposal.as_ref().map_or(0, |p| p.steps.len()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(plans, [2, 1]);
    assert_eq!(ToolHelpers::plan_refusal("propose_plan", &json!({})), None);
}

#[tokio::test]
async fn todo_tool_replaces_the_list_and_reports_it() {
    let items = |list: serde_json::Value| json!({ "items": list });
    let mut f = Fixture::new(vec![
        call(
            "c1",
            "todo",
            items(json!([
                { "text": "read", "status": "in_progress" },
                { "text": "fix", "status": "pending" },
            ])),
        ),
        call(
            "c2",
            "todo",
            items(json!([{ "text": "read", "status": "done" }])),
        ),
        call(
            "c3",
            "todo",
            items(json!([{ "text": "", "status": "done" }])),
        ),
        text("done"),
    ]);
    f.thread.plan = true;
    assert_eq!(f.send("go").await, RunEnd::Done(StopReason::EndTurn));
    assert_eq!(
        f.thread.todos,
        [crate::agent::TodoItem {
            text: "read".to_string(),
            status: crate::agent::TodoStatus::Done,
        }],
        "the second call replaced the list; the bad third call changed nothing"
    );
    let lists: Vec<usize> = f
        .events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Todo { items } => Some(items.len()),
            _ => None,
        })
        .collect();
    assert_eq!(lists, [2, 1]);
    assert_eq!(
        tool_results(&f.thread.messages[4]),
        [("todo list saved (1 of 1 done)\n[x] read".to_string(), false)]
    );
    assert!(tool_results(&f.thread.messages[6])[0].1);
}

#[tokio::test]
async fn a_todo_item_left_in_progress_is_pending_when_the_run_ends() {
    let mut f = Fixture::new(vec![
        call(
            "c1",
            "todo",
            json!({ "items": [
                { "text": "read", "status": "done" },
                { "text": "fix", "status": "in_progress" },
            ] }),
        ),
        text("done"),
    ]);
    assert_eq!(f.send("go").await, RunEnd::Done(StopReason::EndTurn));
    assert_eq!(
        f.thread.todos[1].status,
        crate::agent::TodoStatus::Pending,
        "the run ended: no item is in progress"
    );
    let last = f.events.iter().rev().find_map(|event| match event {
        AgentEvent::Todo { items } => Some(items.clone()),
        _ => None,
    });
    assert_eq!(
        last.expect("the UI hears the lowered list")[1].status,
        crate::agent::TodoStatus::Pending
    );
}

#[tokio::test]
async fn a_paused_run_keeps_its_todo_item_in_progress() {
    let mut f = Fixture::new(vec![
        call(
            "c1",
            "todo",
            json!({ "items": [{ "text": "write", "status": "in_progress" }] }),
        ),
        call(
            "c2",
            "write_file",
            json!({ "path": "b/new.txt", "content": "x" }),
        ),
        text("written"),
    ]);
    assert!(matches!(f.send("write b").await, RunEnd::Paused(_)));
    assert_eq!(
        f.thread.todos[0].status,
        crate::agent::TodoStatus::InProgress,
        "a run that waits still works on its step"
    );
    assert_eq!(
        f.resume(Decision::Deny).await,
        RunEnd::Done(StopReason::EndTurn)
    );
    assert_eq!(f.thread.todos[0].status, crate::agent::TodoStatus::Pending);
}

#[tokio::test]
async fn a_command_run_lowers_a_stale_todo_item() {
    let mut f = Fixture::new(Vec::new());
    f.thread.todos = vec![crate::agent::TodoItem {
        text: "read".to_string(),
        status: crate::agent::TodoStatus::InProgress,
    }];
    assert_eq!(
        f.command(&["ls", "a"]).await,
        RunEnd::Done(StopReason::EndTurn)
    );
    assert_eq!(f.thread.todos[0].status, crate::agent::TodoStatus::Pending);
}

#[tokio::test]
async fn a_gate_override_lowers_the_todo_item_of_the_run() {
    let mut f = Fixture::new(vec![
        call(
            "c1",
            "todo",
            json!({ "items": [{ "text": "add", "status": "in_progress" }] }),
        ),
        write_manifest(),
        text("done"),
        text("still done"),
    ]);
    gated_repo(&f);
    assert!(matches!(
        f.send("add a package").await,
        RunEnd::Paused(Approval::TurnGate { .. })
    ));
    assert_eq!(
        f.thread.todos[0].status,
        crate::agent::TodoStatus::InProgress
    );
    assert_eq!(
        f.resume(Decision::AllowOnce).await,
        RunEnd::Done(StopReason::EndTurn)
    );
    assert_eq!(f.thread.todos[0].status, crate::agent::TodoStatus::Pending);
}

#[tokio::test]
async fn a_todo_item_in_progress_in_a_saved_thread_is_pending_on_its_next_run() {
    let mut f = Fixture::new(vec![text("ok")]);
    f.thread.todos = vec![crate::agent::TodoItem {
        text: "read".to_string(),
        status: crate::agent::TodoStatus::InProgress,
    }];
    assert_eq!(f.send("go on").await, RunEnd::Done(StopReason::EndTurn));
    assert_eq!(f.thread.todos[0].status, crate::agent::TodoStatus::Pending);
    let told: Vec<usize> = f
        .events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Todo { items } => Some(items.len()),
            _ => None,
        })
        .collect();
    assert_eq!(told, [1], "the UI hears the lowered list at the start");
}

impl Fixture {
    async fn command(&mut self, argv: &[&str]) -> RunEnd {
        let runner = runner(&self.client, &self.root, &self.config);
        let events = &mut self.events;
        runner
            .command(
                &mut self.thread,
                argv.iter().map(|s| (*s).to_string()).collect(),
                &mut |e| events.push(e),
            )
            .await
            .unwrap()
    }

    fn note(&self) -> String {
        match self.thread.messages.last().map(|m| &m.content[..]) {
            Some([.., ContentBlock::Text { text }]) => text.clone(),
            other => panic!("no note: {other:?}"),
        }
    }
}

#[tokio::test]
async fn user_command_runs_through_the_gate_and_becomes_a_note() {
    let mut f = Fixture::new(vec![text("seen")]);
    // Allowlisted: runs at once, no model call, the output waits as a note.
    assert_eq!(
        f.command(&["ls", "a"]).await,
        RunEnd::Done(StopReason::EndTurn)
    );
    assert!(f.requests().is_empty());
    let note = f.note();
    assert!(note.starts_with("[command] $ ls a\n"), "{note}");
    assert!(note.contains("exit 0") && note.contains("f.txt"), "{note}");
    if super::super::sandbox::Sandbox::detect() == super::super::sandbox::Sandbox::None {
        assert!(note.contains("no OS sandbox available"), "{note}");
    }
    let shown: Vec<&AgentEvent> = f
        .events
        .iter()
        .filter(|e| !matches!(e, AgentEvent::Phase(_)))
        .collect();
    assert!(matches!(
        &shown[..],
        [AgentEvent::ToolCall { name, .. }, AgentEvent::ToolResult { is_error: false, .. }]
            if name == "run_command"
    ));

    // Not allowlisted: pauses like an agent call; allow once runs it, no model call.
    let end = f.command(&["touch", "a/x"]).await;
    assert!(matches!(end, RunEnd::Paused(Approval::Command { .. })));
    assert!(matches!(
        f.thread.pending,
        Some(Pending::UserCommand { .. })
    ));
    assert!(!f.root.join("a/x").exists());
    assert_eq!(
        f.resume(Decision::AllowOnce).await,
        RunEnd::Done(StopReason::EndTurn)
    );
    assert!(f.root.join("a/x").exists());
    assert!(f.requests().is_empty());
    assert!(f.note().starts_with("[command] $ touch a/x\n"));

    // Deny: no note.
    f.command(&["touch", "a/y"]).await;
    let before = f.thread.messages.clone();
    f.resume(Decision::Deny).await;
    assert_eq!(f.thread.messages, before);
    assert!(!f.root.join("a/y").exists());

    // The notes go with the next message, before its text.
    f.send("what do you see?").await;
    let sent = &f.requests()[0].messages[0].content;
    let texts: Vec<&str> = sent
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts.len(), 3, "{texts:?}");
    assert!(texts[0].starts_with("[command] $ ls a"));
    assert!(texts[1].starts_with("[command] $ touch a/x"));
    assert_eq!(texts[2], "what do you see?");
}

#[tokio::test]
async fn user_command_in_plan_mode_is_refused_without_a_note() {
    let mut f = Fixture::new(vec![]);
    f.thread.plan = true;
    assert_eq!(
        f.command(&["touch", "a/x"]).await,
        RunEnd::Done(StopReason::EndTurn)
    );
    assert!(f.thread.pending.is_none() && f.thread.messages.is_empty());
    assert!(f.events.iter().any(|e| matches!(
            e,
            AgentEvent::ToolResult { content, is_error: true, .. } if content.contains("plan mode is on")
        )));
    f.command(&["ls", "a"]).await;
    assert!(f.note().starts_with("[command] $ ls a"));
}

// --- parallel delegate ---

/// Adds the child components `a/<name>` to a delegate fixture.
fn components(f: &Fixture, names: &[&str]) {
    for name in names {
        std::fs::create_dir_all(f.root.join("a").join(name)).unwrap();
        std::fs::write(f.root.join("a").join(name).join(".connor.jsonc"), "{}\n").unwrap();
    }
}

fn delegates(targets: &[(&str, &str)]) -> ModelResponse {
    let calls = targets
        .iter()
        .map(|(id, component)| ContentBlock::ToolUse {
            id: id.to_string(),
            name: "delegate".to_string(),
            input: json!({ "component": component, "task": format!("work in {component}") }),
        })
        .collect();
    reply(calls, StopReason::ToolUse)
}

/// The `delegated` events as (call id, status).
fn delegated_calls(events: &[AgentEvent]) -> Vec<(String, DelegationStatus)> {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Delegated {
                tool_call_id,
                status,
                ..
            } => Some((tool_call_id.clone(), *status)),
            _ => None,
        })
        .collect()
}

#[test]
fn delegate_targets_overlap_when_one_is_the_other_or_inside_it() {
    use super::delegates::DelegateBatch;
    assert!(DelegateBatch::overlap("a/c", "a/c"));
    assert!(DelegateBatch::overlap("a/c", "a/c/e"));
    assert!(DelegateBatch::overlap("a/c/e", "a/c"));
    assert!(!DelegateBatch::overlap("a/c", "a/cd"));
    assert!(!DelegateBatch::overlap("a/c", "a/d"));
}

#[tokio::test]
async fn disjoint_delegates_run_at_the_same_time_and_answer_in_call_order() {
    use DelegationStatus::{Done, Started};
    let mut f = delegate_fixture(vec![
        delegates(&[("d1", "a/c"), ("d2", "a/d")]),
        // The child of d1 runs a command; while it waits, the child of d2 runs.
        call("c1", "run_command", json!({ "argv": ["ls", "a/c"] })),
        text("d finished"),
        text("c finished"),
        text("parent done"),
    ]);
    components(&f, &["d"]);
    assert_eq!(f.send("go").await, RunEnd::Done(StopReason::EndTurn));
    let s = |id: &str, status| (id.to_string(), status);
    assert_eq!(
        delegated_calls(&f.events),
        [
            s("d1", Started),
            s("d2", Started),
            s("d2", Done),
            s("d1", Done)
        ]
    );
    // The results keep call order, whatever order the children ended in.
    let results = tool_results(&f.thread.messages[2]);
    assert!(results[0].0.starts_with("c finished"), "{results:?}");
    assert!(results[1].0.starts_with("d finished"), "{results:?}");
    assert!(results.iter().all(|r| !r.1));
    let ids: Vec<&str> = f
        .events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::ToolResult { id, .. } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(ids, ["d1", "d2"]);
    // Each progress event names its call and child.
    let children: std::collections::BTreeSet<(String, String)> = f
        .events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::DelegateProgress {
                tool_call_id,
                component,
                ..
            } => Some((tool_call_id.clone(), component.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        children.into_iter().collect::<Vec<_>>(),
        [
            ("d1".to_string(), "a/c".to_string()),
            ("d2".to_string(), "a/d".to_string())
        ]
    );
}

#[tokio::test]
async fn overlapping_delegates_run_one_after_the_other() {
    use DelegationStatus::{Done, Started};
    let mut f = delegate_fixture(vec![
        delegates(&[("d1", "a/c"), ("d2", "a/c/e")]),
        call("c1", "run_command", json!({ "argv": ["ls", "a/c"] })),
        text("c finished"),
        text("e finished"),
        text("parent done"),
    ]);
    components(&f, &["c/e"]);
    assert_eq!(f.send("go").await, RunEnd::Done(StopReason::EndTurn));
    let s = |id: &str, status| (id.to_string(), status);
    assert_eq!(
        delegated_calls(&f.events),
        [
            s("d1", Started),
            s("d1", Done),
            s("d2", Started),
            s("d2", Done)
        ]
    );
    let results = tool_results(&f.thread.messages[2]);
    assert!(results[0].0.starts_with("c finished"), "{results:?}");
    assert!(results[1].0.starts_with("e finished"), "{results:?}");
}

#[tokio::test]
async fn parallel_children_that_ask_are_asked_in_call_order_across_restarts() {
    let mut f = delegate_fixture(vec![
        delegates(&[("d1", "a/c"), ("d2", "a/d"), ("d3", "a/e")]),
        call(
            "c1",
            "write_file",
            json!({ "path": "a/one.txt", "content": "1" }),
        ),
        text("d finished"),
        call(
            "e1",
            "write_file",
            json!({ "path": "a/three.txt", "content": "3" }),
        ),
        text("c finished"),
        text("e finished"),
        text("parent done"),
    ]);
    components(&f, &["d", "e"]);
    let end = f.send("go").await;
    assert!(
        matches!(&end, RunEnd::Paused(Approval::Write { path, .. }) if path == "a/one.txt"),
        "{end:?}"
    );
    // The caller asks for the first child; the second is done, the third waits.
    let pending = f.thread.pending.clone().unwrap();
    assert_eq!(pending.head().id, "d1");
    let Pending::Child { step, .. } = &pending else {
        panic!("{pending:?}")
    };
    assert!(
        matches!(&step.ahead[..], [Ahead::Done { .. }, Ahead::Waiting { call, .. }] if call == "d3")
    );

    let restart = |f: &mut Fixture| {
        let store = ThreadStore::new(&f.root);
        let saved = store.load("t1").unwrap().2;
        store.save(&mut f.thread, saved).unwrap();
        let (_, reloaded, _) = store.load("t1").unwrap();
        assert_eq!(reloaded.pending, f.thread.pending);
        f.thread = reloaded;
    };
    restart(&mut f);
    // Allowing the first request finishes that child; the caller then asks the third.
    let end = f.resume(Decision::AllowOnce).await;
    assert!(
        matches!(&end, RunEnd::Paused(Approval::Write { path, .. }) if path == "a/three.txt"),
        "{end:?}"
    );
    let pending = f.thread.pending.clone().unwrap();
    assert_eq!(pending.head().id, "d3");
    let child = pending.child_thread().unwrap().to_string();
    let (_, waiting, _) = ThreadStore::new(&f.root).load(&child).unwrap();
    assert_eq!(waiting.scope, "a/e");
    assert!(f.events.iter().any(|e| matches!(
        e,
        AgentEvent::PermissionRequest { tool_call_id, child_thread: Some(c), .. }
            if tool_call_id == "d3" && *c == child
    )));

    restart(&mut f);
    assert_eq!(
        f.resume(Decision::AllowOnce).await,
        RunEnd::Done(StopReason::EndTurn)
    );
    let results = tool_results(&f.thread.messages[2]);
    let starts: Vec<&str> = results.iter().map(|r| &r.0[..10]).collect();
    assert_eq!(starts, ["c finished", "d finished", "e finished"]);
    assert_eq!(
        std::fs::read_to_string(f.root.join("a/one.txt")).unwrap(),
        "1"
    );
    assert_eq!(
        std::fs::read_to_string(f.root.join("a/three.txt")).unwrap(),
        "3"
    );
}

#[tokio::test]
async fn ask_user_pauses_until_the_user_picks_and_the_pick_is_the_result() {
    let question = json!({ "question": "For whom?", "choices": [{ "label": "Just me" }, { "label": "Everyone" }], "allow_note": true });
    let results = |t: &AgentThread| t.messages.iter().flat_map(tool_results).collect::<Vec<_>>();
    let mut f = Fixture::new(vec![call("c1", "ask_user", question.clone()), text("ok")]);
    let end = f.send("go").await;
    assert!(
        matches!(&end, RunEnd::Paused(Approval::Question { choices, .. }) if choices.len() == 2),
        "{end:?}"
    );
    f.thread.pending_answer = Some(crate::agent::QuestionAnswer {
        choice: 1,
        note: Some("all".into()),
    });
    assert_eq!(
        f.resume(Decision::AllowOnce).await,
        RunEnd::Done(StopReason::EndTurn)
    );
    assert_eq!(
        results(&f.thread),
        vec![(
            "The user chose: Everyone. Their note: all".to_string(),
            false
        )]
    );
    // Plan mode may ask; no answer (Deny) lets the agent decide.
    let mut f = Fixture::new(vec![call("c1", "ask_user", question), text("I chose")]);
    f.thread.plan = true;
    assert!(matches!(
        f.send("go").await,
        RunEnd::Paused(Approval::Question { .. })
    ));
    assert_eq!(
        f.resume(Decision::Deny).await,
        RunEnd::Done(StopReason::EndTurn)
    );
    assert!(
        results(&f.thread)[0]
            .0
            .starts_with("The user chose not to answer")
    );
}

/// Messages that the user sends while a run goes on.
mod steering {
    use super::hook_runs::{SLOW, cancel_when_started};
    use super::*;
    use crate::agent::{NewQueued, QueuedFrom, ThreadQueue};

    fn read(id: &str) -> ModelResponse {
        call(id, "read_file", json!({ "path": "a/f.txt" }))
    }

    fn saved(responses: Vec<ModelResponse>) -> (Fixture, ThreadStore) {
        let f = Fixture::new(responses);
        let store = ThreadStore::new(&f.root);
        store
            .create(&saved_header("t1", None, None), &f.thread)
            .unwrap();
        (f, store)
    }

    fn push(store: &ThreadStore, from: QueuedFrom, text: &str) {
        ThreadQueue::open(store)
            .push("t1", NewQueued::new(text, from))
            .unwrap();
    }

    fn waiting(store: &ThreadStore) -> Vec<String> {
        let items = ThreadQueue::open(store).items("t1").unwrap();
        items.into_iter().map(|q| q.text).collect()
    }

    /// Sends `text` as `connor tui` does; `during` sees each event as it comes.
    async fn send(
        f: &mut Fixture,
        text: &str,
        during: impl Fn(&AgentEvent) + Send + Sync,
    ) -> RunEnd {
        let saver = ThreadSaver::new(ThreadStore::new(&f.root), f.saved()).steered();
        let runner = AgentRunner {
            saver: Some(&saver),
            ..runner(&f.client, &f.root, &f.config)
        };
        let events = &mut f.events;
        let end = runner
            .send(&mut f.thread, text, &mut |event| {
                during(&event);
                events.push(event);
            })
            .await
            .unwrap();
        saver.save(&mut f.thread).unwrap();
        end
    }

    impl Fixture {
        /// The `saved` count of the thread as the log has it.
        fn saved(&self) -> usize {
            ThreadStore::new(&self.root).load("t1").unwrap().2
        }
    }

    fn texts(message: &Message) -> Vec<&str> {
        let texts = message.content.iter().filter_map(|b| match b {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        });
        texts.collect()
    }

    fn is_call(event: &AgentEvent, wanted: &str) -> bool {
        matches!(event, AgentEvent::ToolCall { id, .. } if id == wanted)
    }

    #[tokio::test]
    async fn a_run_reads_the_users_messages_between_two_steps() {
        let (mut f, store) = saved(vec![read("c1"), text("done")]);
        let end = send(&mut f, "go", |event| {
            if is_call(event, "c1") {
                push(&store, QueuedFrom::Lead, "from the lead");
                push(&store, QueuedFrom::User, "use tabs");
                push(&store, QueuedFrom::Later, "then lint");
                push(&store, QueuedFrom::User, "and test");
            }
        })
        .await;
        assert_eq!(end, RunEnd::Done(StopReason::EndTurn));
        let requests = f.requests();
        let last = &requests[1].messages;
        assert_valid_history(last);
        assert!(matches!(
            last[2].content[0],
            ContentBlock::ToolResult { .. }
        ));
        assert_eq!(texts(&last[2]), ["use tabs", "and test"]);
        // The others keep their order for the next runs.
        assert_eq!(waiting(&store), ["from the lead", "then lint"]);
        // The frontend shows them after the step, and so does a thread that is opened again.
        let at = |wanted: &dyn Fn(&AgentEvent) -> bool| f.events.iter().position(wanted).unwrap();
        let shown = at(&|e| {
            *e == AgentEvent::UserMessage {
                text: "use tabs".into(),
            }
        });
        assert!(at(&|e| matches!(e, AgentEvent::ToolResult { .. })) < shown);
        assert!(shown < at(&|e| matches!(e, AgentEvent::Message { .. })));
        let (_, loaded, _) = store.load("t1").unwrap();
        assert_eq!(loaded.messages, f.thread.messages);
        // One turn: its limits go on.
        assert_eq!(loaded.turn_start(), 0);
        assert_eq!(loaded.turn_calls(&["read_file"], "none"), 1);
        assert_eq!(loaded.turn_starts(4), [0]);
    }

    #[tokio::test]
    async fn the_files_a_message_names_are_attached_when_the_run_takes_it() {
        let (mut f, store) = saved(vec![read("c1"), text("done")]);
        std::fs::write(f.root.join("a/notes.txt"), "use tabs\n").unwrap();
        send(&mut f, "go", |event| {
            if is_call(event, "c1") {
                push(&store, QueuedFrom::User, "follow @a/notes.txt");
            }
        })
        .await;
        let requests = f.requests();
        let last = &requests[1].messages;
        assert_valid_history(last);
        let seen = texts(&last[2]);
        assert_eq!(seen.len(), 2, "{seen:?}");
        assert!(
            seen[0].starts_with("[context] [file a/notes.txt]") && seen[0].contains("use tabs")
        );
        assert!(seen[1].starts_with("follow "), "{seen:?}");
        assert!(f.events.iter().any(|e| matches!(
            e, AgentEvent::Notice { text } if text.contains("attached: 1 file")
        )));
    }

    #[tokio::test]
    async fn a_message_does_not_interrupt_a_running_command_and_joins_the_next_request() {
        let argv = vec![
            "sh".to_string(),
            "-c".to_string(),
            "sleep 0.5; echo done".to_string(),
        ];
        let (mut f, _) = saved(vec![
            call("c1", "run_command", json!({ "argv": argv })),
            text("done"),
        ]);
        f.thread.allowed_commands.insert(argv);
        let root = f.root.clone();
        let queued = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            let store = ThreadStore::new(&root);
            ThreadQueue::open(&store)
                .push("t1", NewQueued::new("stop and do this", QueuedFrom::User))
                .unwrap();
        });
        let end = send(&mut f, "go", |_| {}).await;
        queued.await.unwrap();
        assert_eq!(end, RunEnd::Done(StopReason::EndTurn));
        let last = &f.requests()[1].messages;
        assert_valid_history(last);
        // The command ran to its end: the message waited for the end of the step.
        assert!(matches!(
            last[2].content.first(),
            Some(ContentBlock::ToolResult { content, is_error: false, .. })
                if content.contains("done")
        ));
        assert_eq!(texts(&last[2]), ["stop and do this"]);
    }

    #[tokio::test]
    async fn a_run_that_makes_no_step_leaves_the_queue_for_the_next_run() {
        let (mut f, store) = saved(vec![text("done")]);
        push(&store, QueuedFrom::User, "kept");
        send(&mut f, "go", |_| {}).await;
        assert_eq!(waiting(&store), ["kept"]);
    }

    /// A run whose saver is not `steered` (a run that no frontend reads messages into) leaves
    /// the queue for the next run.
    #[tokio::test]
    async fn only_a_steered_run_reads_the_queue() {
        let (mut f, store) = saved(vec![read("c1"), text("done")]);
        push(&store, QueuedFrom::User, "kept");
        let saver = ThreadSaver::new(ThreadStore::new(&f.root), 0);
        let runner = AgentRunner {
            saver: Some(&saver),
            ..runner(&f.client, &f.root, &f.config)
        };
        runner.send(&mut f.thread, "go", &mut |_| {}).await.unwrap();
        assert_eq!(waiting(&store), ["kept"]);
    }

    #[tokio::test]
    async fn a_message_waits_while_the_thread_waits_for_an_approval() {
        let write = json!({ "path": "b/new.txt", "content": "x" });
        let (mut f, store) = saved(vec![call("c1", "write_file", write), text("done")]);
        assert!(matches!(
            send(&mut f, "go", |_| {}).await,
            RunEnd::Paused(_)
        ));
        push(&store, QueuedFrom::User, "in b only");
        let saver = ThreadSaver::new(ThreadStore::new(&f.root), f.saved()).steered();
        let runner = AgentRunner {
            saver: Some(&saver),
            ..runner(&f.client, &f.root, &f.config)
        };
        assert_eq!(waiting(&store), ["in b only"]);
        runner
            .resume(&mut f.thread, Decision::AllowOnce, &mut |_| {})
            .await
            .unwrap();
        let last = &f.requests()[1].messages;
        assert_valid_history(last);
        assert_eq!(texts(&last[2]), ["in b only"]);
        assert!(waiting(&store).is_empty());
    }

    #[tokio::test]
    async fn a_hook_that_blocks_a_message_drops_only_that_one() {
        let (mut f, store) = saved(vec![read("c1"), text("done")]);
        let hook = "if grep -q secret; then echo no secrets >&2; exit 2; fi";
        add_hook(&f.root, "user_prompt_submit", &[], hook);
        let end = send(&mut f, "go", |event| {
            if is_call(event, "c1") {
                push(&store, QueuedFrom::User, "the secret is x");
                push(&store, QueuedFrom::User, "use tabs");
            }
        })
        .await;
        assert_eq!(end, RunEnd::Done(StopReason::EndTurn));
        assert_eq!(texts(&f.requests()[1].messages[2]), ["use tabs"]);
        assert!(waiting(&store).is_empty());
        let said = format!("{:?}", f.thread.notices);
        assert!(
            said.contains("your message was not sent") && said.contains("no secrets"),
            "{said}"
        );
    }

    #[tokio::test]
    async fn a_cancel_during_the_hooks_of_a_message_keeps_it_queued() {
        let (mut f, store) = saved(vec![read("c1"), text("never reached")]);
        let hook = format!("if grep -q later; then {SLOW}; fi");
        add_hook(&f.root, "user_prompt_submit", &[], &hook);
        cancel_when_started(&mut f);
        let end = send(&mut f, "go", |event| {
            if is_call(event, "c1") {
                push(&store, QueuedFrom::User, "later");
            }
        })
        .await;
        assert_eq!(end, RunEnd::Cancelled);
        assert_eq!(waiting(&store), ["later"]);
        assert_eq!(f.requests().len(), 1);
    }

    /// The process stops after the thread was saved and before the queue file was written.
    #[tokio::test]
    async fn a_message_saved_before_a_crash_is_not_sent_again() {
        let (mut f, store) = saved(vec![read("c1"), text("done")]);
        push(&store, QueuedFrom::User, "once");
        let item = ThreadQueue::open(&store).items("t1").unwrap().remove(0);
        f.thread.begin_turn();
        f.thread.push_user_blocks(vec![ContentBlock::Text {
            text: "go".to_string(),
        }]);
        f.thread.steered.insert(item.id);
        f.thread.steer(
            &item.text,
            vec![ContentBlock::Text {
                text: item.text.clone(),
            }],
        );
        store.save(&mut f.thread, 0).unwrap();
        // A new process: the file still has the message.
        f.thread = store.load("t1").unwrap().1;
        assert!(waiting(&store).is_empty());
        assert_eq!(ThreadQueue::open(&store).take_first("t1").unwrap(), None);
        send(&mut f, "go on", |_| {}).await;
        let sent = format!("{:?}", f.requests()[1].messages);
        assert_eq!(sent.matches("once").count(), 1, "{sent}");
    }

    #[tokio::test]
    async fn compaction_keeps_what_the_user_added_with_the_request() {
        let mut f = long_turn(7, 9_000, vec![text("SUMMARY"), text("done")]);
        let store = ThreadStore::new(&f.root);
        store
            .create(&saved_header("t1", None, None), &f.thread)
            .unwrap();
        let saver = ThreadSaver::new(ThreadStore::new(&f.root), 0).steered();
        let mut runner = AgentRunner {
            saver: Some(&saver),
            ..runner(&f.client, &f.root, &f.config)
        };
        runner.limits.max_steps = 10;
        runner.limits.compact_at_tokens = 3_000;
        runner
            .send(&mut f.thread, "do the task", &mut |event| {
                for (id, text) in [("c1", "use tabs"), ("c5", "and test")] {
                    if is_call(&event, id) {
                        push(&store, QueuedFrom::User, text);
                    }
                }
            })
            .await
            .unwrap();
        let last = f.requests().last().unwrap().messages.clone();
        assert_valid_history(&last);
        // The cut took the first message away; the second one is still in the history.
        let request = texts(&last[0])[0];
        assert!(
            request.ends_with("do the task\n\nThe user added later:\nuse tabs"),
            "{request}"
        );
        let sent = format!("{last:?}");
        assert_eq!(sent.matches("and test").count(), 1);
        saver.save(&mut f.thread).unwrap();
        assert_eq!(store.load("t1").unwrap().1.turn, f.thread.turn);
    }

    #[test]
    fn the_prompt_wrap_goes_around_a_message_after_tool_results_but_not_around_notes() {
        let block = |text: &str| ContentBlock::Text { text: text.into() };
        let message = Message {
            role: Role::User,
            content: vec![
                ContentBlock::ToolResult {
                    tool_use_id: "c1".into(),
                    content: "r".into(),
                    is_error: false,
                },
                block("[hook] note"),
                block("use tabs"),
            ],
            raw: None,
        };
        let wrap = PromptWrap {
            user_suffix: "Run the tests.".to_string(),
            ..PromptWrap::default()
        };
        let sent = AgentRunner::wrap_user_prompts(&[message], &wrap);
        let sent = texts(&sent[0]);
        assert_eq!(sent[0], "[hook] note");
        assert!(sent[1].starts_with("use tabs") && sent[1].ends_with("Run the tests."));
    }

    /// A thread whose model starts `script` in the background, then says `replies`.
    fn with_job(script: &str, replies: &[&str]) -> (Fixture, ThreadStore) {
        let argv = json!(["sh", "-c", script]);
        let start = json!({ "argv": argv, "background": true });
        let mut all = vec![call("c1", "run_command", start)];
        all.extend(replies.iter().map(|reply| text(reply)));
        let (mut f, store) = saved(all);
        f.thread.jobs = Some(std::sync::Arc::default());
        let argv = serde_json::from_value(argv).unwrap();
        f.thread.allowed_commands.insert(argv);
        (f, store)
    }

    fn waits(event: &AgentEvent) -> bool {
        matches!(event, AgentEvent::Background { waits: true, .. })
    }

    #[tokio::test]
    async fn a_run_waits_for_a_background_command_and_answers_meanwhile() {
        let script = "while [ ! -e a/go ]; do sleep 0.05; done; echo built";
        let (mut f, store) = with_job(script, &["it builds", "still building", "it is built"]);
        let go = f.root.join("a/go");
        let seen = std::sync::atomic::AtomicUsize::new(0);
        let end = send(&mut f, "build it", |event| {
            if waits(event) {
                match seen.fetch_add(1, std::sync::atomic::Ordering::Relaxed) {
                    0 => push(&store, QueuedFrom::User, "how is it?"),
                    _ => std::fs::write(&go, "").unwrap(),
                }
            }
        })
        .await;
        assert_eq!(end, RunEnd::Done(StopReason::EndTurn));
        let requests = f.requests();
        assert_eq!(requests.len(), 4);
        assert!(requests[0].tool_names.iter().any(|n| n == "command_output"));
        assert_valid_history(&requests[3].messages);
        let last = |at: usize| texts(requests[at].messages.last().unwrap()).join(" ");
        assert_eq!(last(2), "how is it?");
        let told = last(3);
        assert!(
            told.starts_with("[background]") && told.contains("exit 0\nbuilt"),
            "{told}"
        );
    }

    #[tokio::test]
    async fn a_cancel_stops_the_background_command() {
        let (mut f, _) = with_job("sleep 60", &["it runs"]);
        let cancel = RunCancel::new();
        f.thread.cancel = Some(cancel.clone());
        let end = send(&mut f, "run it", |event| {
            if waits(event) {
                cancel.cancel();
            }
        })
        .await;
        assert_eq!(end, RunEnd::Cancelled);
        assert!(f.thread.jobs.as_ref().unwrap().running().is_empty());
        let shown = format!("{:?}", f.events);
        assert!(
            shown.contains("stopped in the background: `sh -c sleep 60`"),
            "{shown}"
        );
    }
}
