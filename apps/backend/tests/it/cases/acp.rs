#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test assertions and fixtures may panic"
)]
//! Drives `connor acp` end to end over an in-memory connection: an ACP client (the SDK's
//! `Client`) talks to the agent, which runs real tools against a temporary git repo with
//! model turns replayed from `tests/fixtures/replay/acp_write_outside_scope/`.
//!
//! The recorded model writes `b/new.txt` from scope `a`, so every run asks for permission.
//!
//! Regenerate the fixture (scripted, no provider call):
//! `cargo test -p connor-backend --test it -- --ignored record_acp_write_outside_scope`

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::schema::v1::{
    CancelNotification, ContentBlock, InitializeRequest, LoadSessionRequest, NewSessionRequest,
    PromptRequest, RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse,
    SelectedPermissionOutcome, SessionId, SessionNotification, SessionUpdate, StopReason,
    ToolCallContent, ToolCallStatus, ToolKind,
};
use agent_client_protocol::{Agent, Client, ConnectionTo};
use connor_backend::acp::{AcpServer, AcpServerInput};
use connor_backend::llm::{
    ContentBlock as LlmBlock, Message, ModelClient, ModelResponse, ModelSettings, Provider,
    RecordingClient, ReplayClient, Role, ScriptedClient, StopReason as LlmStop, Usage,
};
use serde_json::json;

const FIXTURE: &str = "acp_write_outside_scope";
const PROMPT: &str = "Create b/new.txt.";
const DONE_TEXT: &str = "Wrote b/new.txt.";

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/replay")
        .join(FIXTURE)
}

/// A fresh git repo with one commit: root rules, folders `a` and `b`.
fn repo(tag: &str) -> connor_backend::scope::TestRepo {
    let dir = connor_backend::scope::TestRepo::new(&format!("acp-it-{tag}")).canonical();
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
        assert!(status.success(), "git {args:?}");
    }
    dir
}

/// Where the session's thread works: its worktree, or the repo when worktrees are off.
fn thread_root(repo: &Path, session: &SessionId) -> PathBuf {
    let worktree = repo.join(".connor-state/worktrees").join(&*session.0);
    if worktree.is_dir() {
        worktree
    } else {
        repo.to_path_buf()
    }
}

fn server(client: ModelClient) -> AcpServer {
    AcpServer::new(AcpServerInput {
        instance: None,
        client: Ok(client),
        settings: ModelSettings::new(
            Provider::Anthropic,
            Some("recorded-model".to_string()),
            "high",
        )
        .unwrap(),
        max_steps: 8,
        compact_at_tokens: 0,
    })
}

fn replay_server() -> AcpServer {
    server(ModelClient::Replay(
        ReplayClient::load(&fixture_dir()).unwrap(),
    ))
}

/// How the test client answers `session/request_permission`.
#[derive(Clone, Copy)]
enum Answer {
    Pick(&'static str),
    /// Sends `session/cancel`, then answers `cancelled` (as an editor does on Stop).
    CancelTurn,
}

#[derive(Default)]
struct Seen {
    updates: Vec<SessionUpdate>,
    permissions: Vec<RequestPermissionRequest>,
}

struct Turn {
    session: SessionId,
    stop: StopReason,
    seen: Seen,
}

/// initialize → session/new (cwd = `repo/a`) → one prompt.
async fn prompt_turn(server: AcpServer, repo: &Path, answer: Answer) -> Turn {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let on_update = seen.clone();
    let on_permission = seen.clone();
    let cwd = repo.join("a");
    let (session, stop) = Client
        .builder()
        .on_receive_notification(
            async move |notification: SessionNotification, _cx| {
                on_update.lock().unwrap().updates.push(notification.update);
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: RequestPermissionRequest, responder, cx: ConnectionTo<Agent>| {
                let session = request.session_id.clone();
                on_permission.lock().unwrap().permissions.push(request);
                let outcome = match answer {
                    Answer::Pick(id) => RequestPermissionOutcome::Selected(
                        SelectedPermissionOutcome::new(id.to_string()),
                    ),
                    Answer::CancelTurn => {
                        cx.send_notification(CancelNotification::new(session))?;
                        RequestPermissionOutcome::Cancelled
                    }
                };
                responder.respond(RequestPermissionResponse::new(outcome))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(server.agent(), async |cx: ConnectionTo<Agent>| {
            let init = cx
                .send_request(InitializeRequest::new(ProtocolVersion::V1))
                .block_task()
                .await?;
            assert_eq!(init.protocol_version, ProtocolVersion::V1);
            assert!(init.agent_capabilities.load_session);
            assert!(init.agent_capabilities.prompt_capabilities.image);
            let session = cx
                .send_request(NewSessionRequest::new(cwd.clone()))
                .block_task()
                .await?;
            let response = cx
                .send_request(PromptRequest::new(
                    session.session_id.clone(),
                    vec![ContentBlock::from(PROMPT)],
                ))
                .block_task()
                .await?;
            Ok((session.session_id, response.stop_reason))
        })
        .await
        .unwrap();
    let seen = Arc::try_unwrap(seen)
        .ok()
        .expect("handlers dropped")
        .into_inner()
        .unwrap();
    Turn {
        session,
        stop,
        seen,
    }
}

fn messages(updates: &[SessionUpdate]) -> Vec<String> {
    updates
        .iter()
        .filter_map(|u| match u {
            SessionUpdate::AgentMessageChunk(chunk) => match &chunk.content {
                ContentBlock::Text(t) => Some(t.text.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn statuses(updates: &[SessionUpdate]) -> Vec<ToolCallStatus> {
    updates
        .iter()
        .filter_map(|u| match u {
            SessionUpdate::ToolCall(call) => Some(call.status),
            SessionUpdate::ToolCallUpdate(update) => update.fields.status,
            _ => None,
        })
        .collect()
}

fn reply(content: Vec<LlmBlock>, stop: LlmStop) -> ModelResponse {
    ModelResponse {
        message: Message {
            role: Role::Assistant,
            content,
            raw: None,
        },
        stop,
        usage: Usage {
            input_tokens: 120,
            output_tokens: 20,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
        },
        notices: Vec::new(),
    }
}

#[tokio::test]
#[ignore = "rewrites the committed fixture"]
async fn record_acp_write_outside_scope() {
    let dir = fixture_dir();
    let _ = std::fs::remove_dir_all(&dir);
    let script = ScriptedClient::new(vec![
        reply(
            vec![LlmBlock::ToolUse {
                id: "call_1".to_string(),
                name: "write_file".to_string(),
                input: json!({ "path": "b/new.txt", "content": "from connor\n" }),
            }],
            LlmStop::ToolUse,
        ),
        reply(
            vec![LlmBlock::Text {
                text: DONE_TEXT.to_string(),
            }],
            LlmStop::EndTurn,
        ),
    ]);
    let client =
        ModelClient::Recording(RecordingClient::new(ModelClient::Scripted(script), &dir).unwrap());
    let repo = repo("record");
    let turn = prompt_turn(server(client), &repo, Answer::Pick("allow_once")).await;
    assert_eq!(turn.stop, StopReason::EndTurn);
}

#[tokio::test]
async fn allow_once_runs_the_write_and_ends_the_turn() {
    let repo = repo("allow");
    let server = replay_server();

    let turn = prompt_turn(server.clone(), &repo, Answer::Pick("allow_once")).await;

    assert_eq!(turn.stop, StopReason::EndTurn);
    let root = thread_root(&repo, &turn.session);
    assert_eq!(
        std::fs::read_to_string(root.join("b/new.txt")).unwrap(),
        "from connor\n"
    );
    let [permission] = &turn.seen.permissions[..] else {
        panic!(
            "one permission request expected: {:?}",
            turn.seen.permissions
        )
    };
    assert_eq!(&*permission.tool_call.tool_call_id.0, "call_1");
    let ids: Vec<&str> = permission.options.iter().map(|o| &*o.option_id.0).collect();
    assert_eq!(ids, ["allow_once", "allow_always", "reject_once"]);
    let updates = &turn.seen.updates;
    let call = updates
        .iter()
        .find_map(|u| match u {
            SessionUpdate::ToolCall(call) => Some(call),
            _ => None,
        })
        .unwrap();
    assert_eq!(call.kind, ToolKind::Edit);
    assert_eq!(call.title, "Write `b/new.txt`");
    assert_eq!(
        statuses(updates),
        [
            ToolCallStatus::Pending,
            ToolCallStatus::InProgress,
            ToolCallStatus::Completed
        ]
    );
    let diff = updates
        .iter()
        .find_map(|u| match u {
            SessionUpdate::ToolCallUpdate(update) => update
                .fields
                .content
                .iter()
                .flatten()
                .find_map(|c| match c {
                    ToolCallContent::Diff(diff) => Some(diff.clone()),
                    _ => None,
                }),
            _ => None,
        })
        .expect("a diff for the write");
    assert_eq!(diff.path, root.join("b/new.txt"));
    assert_eq!(diff.old_text, None);
    assert_eq!(diff.new_text, "from connor\n");
    assert_eq!(messages(updates), [DONE_TEXT]);

    // session/load replays the saved transcript.
    let loaded = Arc::new(Mutex::new(Vec::new()));
    let on_update = loaded.clone();
    let session = turn.session.clone();
    let cwd = repo.join("a");
    Client
        .builder()
        .on_receive_notification(
            async move |notification: SessionNotification, _cx| {
                on_update.lock().unwrap().push(notification.update);
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .connect_with(server.agent(), async |cx: ConnectionTo<Agent>| {
            cx.send_request(InitializeRequest::new(ProtocolVersion::V1))
                .block_task()
                .await?;
            cx.send_request(LoadSessionRequest::new(session, cwd))
                .block_task()
                .await
        })
        .await
        .unwrap();
    let loaded = loaded.lock().unwrap();
    let SessionUpdate::UserMessageChunk(first) = &loaded[0] else {
        panic!("transcript starts with the prompt: {loaded:?}")
    };
    assert_eq!(first.content, ContentBlock::from(PROMPT));
    assert_eq!(
        statuses(&loaded),
        [ToolCallStatus::Pending, ToolCallStatus::Completed]
    );
    assert_eq!(messages(&loaded), [DONE_TEXT]);
}

/// Opens a session, prompts it, and calls `session/load` for it while its permission
/// request is open; answers the request after. Then loads it with a `cwd` that is not
/// there, prompts again, and loads it well. Returns the results of the three loads and
/// the stop reasons of the two prompts.
async fn loads_of_a_live_session(repo: &Path) -> (Vec<Result<(), String>>, Vec<StopReason>) {
    let asked = Arc::new(tokio::sync::Notify::new());
    let answer = Arc::new(tokio::sync::Notify::new());
    let (on_asked, on_answer) = (asked.clone(), answer.clone());
    let cwd = repo.join("a");
    let script = ScriptedClient::new(vec![
        reply(
            vec![LlmBlock::ToolUse {
                id: "call_1".to_string(),
                name: "write_file".to_string(),
                input: json!({ "path": "b/new.txt", "content": "x" }),
            }],
            LlmStop::ToolUse,
        ),
        reply(
            vec![LlmBlock::Text {
                text: "one".to_string(),
            }],
            LlmStop::EndTurn,
        ),
        reply(
            vec![LlmBlock::Text {
                text: "two".to_string(),
            }],
            LlmStop::EndTurn,
        ),
    ]);
    Client
        .builder()
        .on_receive_request(
            async move |_: RequestPermissionRequest, responder, cx: ConnectionTo<Agent>| {
                on_asked.notify_one();
                let answer = on_answer.clone();
                cx.spawn(async move {
                    answer.notified().await;
                    responder.respond(RequestPermissionResponse::new(
                        RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(
                            "allow_once".to_string(),
                        )),
                    ))
                })
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(
            server(ModelClient::Scripted(script)).agent(),
            async |cx: ConnectionTo<Agent>| {
                let id = cx
                    .send_request(NewSessionRequest::new(cwd.clone()))
                    .block_task()
                    .await?
                    .session_id;
                let load = async |cwd: PathBuf| {
                    cx.send_request(LoadSessionRequest::new(id.clone(), cwd))
                        .block_task()
                        .await
                        .map(|_| ())
                        .map_err(|err| format!("{err:?}"))
                };
                let prompt = async || {
                    cx.send_request(PromptRequest::new(
                        id.clone(),
                        vec![ContentBlock::from(PROMPT)],
                    ))
                    .block_task()
                    .await
                };
                let mut loads = Vec::new();
                let (first, ()) = tokio::join!(prompt(), async {
                    asked.notified().await;
                    loads.push(load(cwd.clone()).await);
                    answer.notify_one();
                });
                loads.push(load(cwd.join("missing")).await);
                let second = prompt().await?;
                loads.push(load(cwd.clone()).await);
                Ok((loads, vec![first?.stop_reason, second.stop_reason]))
            },
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn a_live_session_stays_open_when_it_cannot_be_loaded_again() {
    let repo = repo("load-live");
    let (loads, stops) = loads_of_a_live_session(&repo).await;
    let refused = loads[0].as_ref().unwrap_err();
    assert!(
        refused.contains("a prompt runs in this session"),
        "{refused}"
    );
    assert!(loads[1].is_err(), "the folder is not there");
    assert_eq!(stops, [StopReason::EndTurn, StopReason::EndTurn]);
    assert_eq!(loads[2], Ok(()));
}

#[tokio::test]
async fn deny_skips_the_write_and_the_model_continues() {
    let repo = repo("deny");

    let turn = prompt_turn(replay_server(), &repo, Answer::Pick("reject_once")).await;

    assert_eq!(turn.stop, StopReason::EndTurn);
    assert!(!thread_root(&repo, &turn.session).join("b/new.txt").exists());
    assert_eq!(
        statuses(&turn.seen.updates),
        [ToolCallStatus::Pending, ToolCallStatus::Failed]
    );
    assert_eq!(messages(&turn.seen.updates), [DONE_TEXT]);
}

#[tokio::test]
async fn cancel_while_asking_denies_and_stops_before_the_next_model_call() {
    let repo = repo("cancel");

    let turn = prompt_turn(replay_server(), &repo, Answer::CancelTurn).await;

    assert_eq!(turn.stop, StopReason::Cancelled);
    assert!(!thread_root(&repo, &turn.session).join("b/new.txt").exists());
    assert_eq!(
        statuses(&turn.seen.updates),
        [ToolCallStatus::Pending, ToolCallStatus::Failed]
    );
    // The second recorded model call (the closing text) never ran.
    assert!(messages(&turn.seen.updates).is_empty());
}

// ---------------------------------------------------------------- CLI instances

/// An executable that answers the version check and else plays the fake agent.
fn adapter(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let path = dir.join("claude-agent-acp");
    let exe = std::env::current_exe().unwrap();
    let args = super::fake_acp::TestChild::agent_args().join("' '");
    std::fs::write(
        &path,
        format!(
            "#!/bin/sh\n[ \"$1\" = \"--version\" ] && echo 99.0.0 && exit 0\nexec '{}' '{args}'\n",
            exe.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn instance(dir: &Path, account: &str, scenario: &str) -> serde_json::Value {
    let folder = dir.join(account);
    std::fs::create_dir_all(&folder).unwrap();
    json!({
        "driver": "claude-cli",
        "command": [adapter(dir).display().to_string()],
        "env": {
            "CLAUDE_CONFIG_DIR": folder.display().to_string(),
            "CLAUDE_CODE_EXECUTABLE": "/bin/false",
            super::fake_acp::SCENARIO_ENV: scenario
        }
    })
}

/// Without an API key a session runs on a CLI instance, `model` moves it to another one with
/// the history handoff, and `session/load` shows the tool calls again.
#[test]
fn a_session_runs_on_cli_instances_and_moves_between_them() {
    let dir = connor_backend::scope::TestRepo::new("acp-cli-cfg").canonical();
    let providers = json!({ "instances": {
        "one": instance(&dir, "one", "full"),
        "two": instance(&dir, "two", "echo"),
    } });
    super::fake_acp::TestChild::run(
        &dir,
        (module_path!(), "cli_instances_inner"),
        &providers,
        &[("CONNOR_PERMISSIONS", "ask"), ("CONNOR_TRUST_REPO", "1")],
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn cli_instances_inner() {
    use agent_client_protocol::schema::v1::{
        PermissionOptionKind, SessionConfigKind, SetSessionConfigOptionRequest,
    };
    if !super::fake_acp::TestChild::is_child() {
        return;
    }
    let server = || {
        let settings = ModelSettings::new(Provider::Anthropic, None, "high").unwrap();
        AcpServer::new(AcpServerInput {
            instance: None,
            client: settings.client(),
            settings,
            max_steps: 8,
            compact_at_tokens: 0,
        })
    };
    let repo = repo("cli");
    let seen = Arc::new(Mutex::new(Seen::default()));
    let current = |options: Option<Vec<agent_client_protocol::schema::v1::SessionConfigOption>>| {
        let option = options.unwrap().remove(0);
        assert_eq!(&*option.id.0, "model");
        let SessionConfigKind::Select(select) = option.kind else {
            panic!("not a select");
        };
        select.current_value.0.to_string()
    };
    let client = |seen: &Arc<Mutex<Seen>>| {
        let (on_update, on_permission) = (seen.clone(), seen.clone());
        Client
            .builder()
            .on_receive_notification(
                async move |notification: SessionNotification, _cx| {
                    on_update.lock().unwrap().updates.push(notification.update);
                    Ok(())
                },
                agent_client_protocol::on_receive_notification!(),
            )
            .on_receive_request(
                async move |request: RequestPermissionRequest,
                            responder,
                            _cx: ConnectionTo<Agent>| {
                    on_permission.lock().unwrap().permissions.push(request);
                    responder.respond(RequestPermissionResponse::new(
                        RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(
                            "allow_once",
                        )),
                    ))
                },
                agent_client_protocol::on_receive_request!(),
            )
    };
    let cwd = repo.join("a");
    let session = client(&seen)
        .connect_with(server().agent(), async |cx: ConnectionTo<Agent>| {
            let created = cx
                .send_request(NewSessionRequest::new(cwd.clone()))
                .block_task()
                .await?;
            assert_eq!(current(created.config_options), "cli:one");
            let id = created.session_id;
            let prompt = |text: &'static str| {
                cx.send_request(PromptRequest::new(
                    id.clone(),
                    vec![ContentBlock::from(text)],
                ))
                .block_task()
            };
            assert_eq!(prompt("go").await?.stop_reason, StopReason::EndTurn);
            let moved = cx
                .send_request(SetSessionConfigOptionRequest::new(
                    id.clone(),
                    "model",
                    "cli:two",
                ))
                .block_task()
                .await?;
            assert_eq!(current(Some(moved.config_options)), "cli:two");
            let bad = SetSessionConfigOptionRequest::new(id.clone(), "model", "cli:none");
            assert!(cx.send_request(bad).block_task().await.is_err());
            prompt("and now").await?;
            Ok(id)
        })
        .await
        .unwrap();
    {
        let seen = seen.lock().unwrap();
        assert!(!seen.permissions.is_empty());
        assert!(
            seen.permissions
                .iter()
                .flat_map(|p| &p.options)
                .all(|o| o.kind != PermissionOptionKind::AllowAlways)
        );
        let said = messages(&seen.updates);
        // The pieces go out as the CLI sent them.
        assert_eq!(&said[..2], ["Hello ", "there."], "{said:?}");
        let echo = said.last().unwrap();
        assert!(
            echo.contains("[handoff]") && echo.contains("Hello there."),
            "{echo}"
        );
        assert!(echo.ends_with("and now"), "{echo}");
    }
    let replayed = Arc::new(Mutex::new(Seen::default()));
    client(&replayed)
        .connect_with(server().agent(), async |cx: ConnectionTo<Agent>| {
            let loaded = cx
                .send_request(LoadSessionRequest::new(session.clone(), cwd.clone()))
                .block_task()
                .await?;
            assert_eq!(current(loaded.config_options), "cli:two");
            Ok(())
        })
        .await
        .unwrap();
    let replayed = replayed.lock().unwrap();
    let position = |wanted: fn(&SessionUpdate) -> bool| replayed.updates.iter().position(wanted);
    let call = position(|u| matches!(u, SessionUpdate::ToolCall(_))).expect("no tool call");
    let result = position(|u| matches!(u, SessionUpdate::ToolCallUpdate(_))).expect("no result");
    assert!(call < result);
}
