//! Tests of the agent thread API (`routes/agent.rs`).

use axum::extract::Path as AxumPath;

use super::tests::{call, feedback, git, repo, scripted, write};
use super::*;
use crate::llm::{ContentBlock, Message, ModelResponse, Role, ScriptedClient, StopReason, Usage};

fn scripted_turns(turns: Vec<(Vec<ContentBlock>, StopReason)>) -> Result<ModelHandle, String> {
    let responses = turns
        .into_iter()
        .map(|(content, stop)| ModelResponse {
            message: Message {
                role: Role::Assistant,
                content,
                raw: None,
            },
            stop,
            usage: Usage::default(),
            notices: Vec::new(),
        })
        .collect();
    Ok(ModelHandle {
        settings: ModelSettings::new(Provider::Anthropic, Some("test-model".to_string()), "low")
            .unwrap(),
        client: Arc::new(ModelClient::Scripted(ScriptedClient::new(responses))),
    })
}

#[tokio::test]
async fn the_cancel_route_stops_a_running_command() {
    let root = repo();
    std::fs::create_dir_all(root.join("a")).unwrap();
    let state = SharedState::new(root.to_path_buf(), scripted_turns(Vec::new()));
    let created = RouteHelpers::create_agent_thread(
        State(Arc::clone(&state)),
        Json(agent::CreateAgentThreadBody {
            scope: "a".to_string(),
            goal: "g".to_string(),
            worktree: Some(false),
            provider: None,
            model: None,
            issue: None,
            orchestrate: false,
        }),
    )
    .await
    .unwrap()
    .0;
    let id = created.id;
    let cancelled = RouteHelpers::cancel_agent_run(State(Arc::clone(&state)), AxumPath(id.clone()))
        .await
        .0;
    assert!(!cancelled.cancelled, "nothing runs yet");
    let paused = RouteHelpers::run_agent_command(
        State(Arc::clone(&state)),
        AxumPath(id.clone()),
        Json(agent::AgentCommandBody {
            argv: ["sh", "-c", "sleep 60"].map(str::to_string).to_vec(),
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(paused.end.tag(), "paused");
    let run = tokio::spawn(RouteHelpers::decide_agent_permission(
        State(Arc::clone(&state)),
        AxumPath(id.clone()),
        Json(agent::AgentDecisionBody {
            decision: crate::agent::Decision::AllowOnce,
            answer: None,
        }),
    ));
    let started = std::time::Instant::now();
    loop {
        let stop = RouteHelpers::cancel_agent_run(State(Arc::clone(&state)), AxumPath(id.clone()))
            .await
            .0;
        if stop.cancelled {
            break;
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let ended = run.await.unwrap().unwrap().0;
    assert_eq!(ended.end.tag(), "cancelled");
    assert!(started.elapsed() < std::time::Duration::from_secs(20));
    assert!(
        !RouteHelpers::cancel_agent_run(State(Arc::clone(&state)), AxumPath(id.clone()))
            .await
            .0
            .cancelled,
        "the run is gone"
    );
}

/// `id` of a new thread in the main tree.
async fn new_thread(state: &Arc<SharedState>) -> String {
    RouteHelpers::create_agent_thread(
        State(Arc::clone(state)),
        Json(agent::CreateAgentThreadBody {
            scope: "a".to_string(),
            goal: "g".to_string(),
            worktree: Some(false),
            provider: None,
            model: None,
            issue: None,
            orchestrate: false,
        }),
    )
    .await
    .unwrap()
    .0
    .id
}

async fn view_of(state: &Arc<SharedState>, id: &str) -> agent::AgentThreadView {
    RouteHelpers::get_agent_thread(State(Arc::clone(state)), AxumPath(id.to_string()))
        .await
        .unwrap()
        .0
}

async fn wait_for_end(state: &Arc<SharedState>, id: &str) -> agent::AgentThreadView {
    let started = std::time::Instant::now();
    loop {
        let view = view_of(state, id).await;
        if !view.running {
            return view;
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_run_started_with_start_goes_on_after_the_request_and_saves() {
    let root = repo();
    std::fs::create_dir_all(root.join("a")).unwrap();
    let state = SharedState::new(root.to_path_buf(), scripted(&["all done"]));
    let id = new_thread(&state).await;
    let (status, started) = RouteHelpers::start_agent_run(
        State(Arc::clone(&state)),
        AxumPath(id.clone()),
        Json(agent::AgentStartBody::Message(agent::AgentSendBody {
            text: "hi".to_string(),
            images: Vec::new(),
        })),
    )
    .await
    .unwrap();
    assert_eq!(status, axum::http::StatusCode::ACCEPTED);
    assert!(started.0.running);
    let view = wait_for_end(&state, &id).await;
    assert!(view.transcript.iter().any(|e| matches!(
        e,
        agent::TranscriptEntry::Assistant { text, .. } if text == "all done"
    )));
    let transitions = crate::agent::ThreadStore::new(&root)
        .transitions(&id)
        .unwrap();
    assert_eq!(
        crate::agent::RunMachine::replay(&transitions),
        Ok(transitions.len())
    );
}

#[tokio::test]
async fn a_second_run_and_a_thread_change_are_refused_during_a_run() {
    let root = repo();
    std::fs::create_dir_all(root.join("a")).unwrap();
    let state = SharedState::new(root.to_path_buf(), scripted(&["never"]));
    let id = new_thread(&state).await;
    let start = |body| {
        RouteHelpers::start_agent_run(State(Arc::clone(&state)), AxumPath(id.clone()), Json(body))
    };
    let paused = RouteHelpers::run_agent_command(
        State(Arc::clone(&state)),
        AxumPath(id.clone()),
        Json(agent::AgentCommandBody {
            argv: ["sh", "-c", "sleep 60"].map(str::to_string).to_vec(),
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(paused.end.tag(), "paused");
    let _ = start(agent::AgentStartBody::Decision(agent::AgentDecisionBody {
        decision: crate::agent::Decision::AllowOnce,
        answer: None,
    }))
    .await
    .unwrap();
    assert!(view_of(&state, &id).await.running);
    let again = start(agent::AgentStartBody::Message(agent::AgentSendBody {
        text: "again".to_string(),
        images: Vec::new(),
    }))
    .await;
    assert!(
        matches!(again, Err(BackendError::Conflict { .. })),
        "{again:?}"
    );
    let plan = RouteHelpers::set_agent_plan(
        State(Arc::clone(&state)),
        AxumPath(id.clone()),
        Json(agent::AgentPlanBody { on: true }),
    )
    .await;
    assert!(
        matches!(plan, Err(BackendError::Conflict { .. })),
        "{plan:?}"
    );
    let stop = RouteHelpers::cancel_agent_run(State(Arc::clone(&state)), AxumPath(id.clone()))
        .await
        .0;
    assert!(stop.cancelled);
    let view = wait_for_end(&state, &id).await;
    assert!(
        view.transcript.iter().any(|e| matches!(
            e,
            agent::TranscriptEntry::Event { event: crate::agent::AgentEvent::Notice { text } }
                if text == "cancelled by the user"
        )),
        "{:?}",
        view.transcript
    );
}

#[tokio::test]
async fn agent_thread_pauses_on_out_of_scope_write_and_resumes() {
    let root = repo();
    std::fs::create_dir_all(root.join("a")).unwrap();
    std::fs::create_dir_all(root.join("b")).unwrap();
    let write = ContentBlock::ToolUse {
        id: "c1".to_string(),
        name: "write_file".to_string(),
        input: json!({ "path": "b/x.txt", "content": "hi" }),
    };
    let done = ContentBlock::Text {
        text: "done".to_string(),
    };
    let state = SharedState::new(
        root.to_path_buf(),
        scripted_turns(vec![
            (vec![write], StopReason::ToolUse),
            (vec![done], StopReason::EndTurn),
        ]),
    );
    let created = RouteHelpers::create_agent_thread(
        State(Arc::clone(&state)),
        Json(agent::CreateAgentThreadBody {
            scope: "a".to_string(),
            goal: "g".to_string(),
            worktree: None,
            provider: None,
            model: None,
            issue: None,
            orchestrate: false,
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(
        (created.scope.as_str(), created.model.as_str()),
        ("a", "test-model")
    );

    let paused = RouteHelpers::send_agent_message(
        State(Arc::clone(&state)),
        AxumPath(created.id.clone()),
        Json(agent::AgentSendBody {
            text: "write b".to_string(),
            images: Vec::new(),
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(paused.end.tag(), "paused");
    let json = serde_json::to_value(&paused).unwrap();
    assert_eq!(json["end"], "paused", "the tag stays a plain string field");
    assert!(json["approval"].is_object());
    assert!(paused.thread.pending.is_some());
    assert!(!root.join("b/x.txt").exists());

    let done = RouteHelpers::decide_agent_permission(
        State(Arc::clone(&state)),
        AxumPath(created.id.clone()),
        Json(agent::AgentDecisionBody {
            decision: crate::agent::Decision::AllowOnce,
            answer: None,
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(done.end.tag(), "done");
    assert_eq!(std::fs::read_to_string(root.join("b/x.txt")).unwrap(), "hi");
    let kinds: Vec<String> = done
        .thread
        .transcript
        .iter()
        .map(|e| {
            serde_json::to_value(e).unwrap()["kind"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert_eq!(kinds, ["user", "tool_call", "tool_result", "assistant"]);

    let listed = RouteHelpers::list_agent_threads(State(Arc::clone(&state)))
        .await
        .unwrap()
        .0;
    assert_eq!(listed.len(), 1);
    let reloaded = RouteHelpers::get_agent_thread(State(state), AxumPath(created.id))
        .await
        .unwrap()
        .0;
    assert!(reloaded.pending.is_none());
    assert_eq!(reloaded.transcript.len(), 4);
}

#[tokio::test]
async fn agent_plan_and_bang_command_routes() {
    let root = repo();
    std::fs::create_dir_all(root.join("a")).unwrap();
    std::fs::write(root.join("a/f.txt"), "x").unwrap();
    let state = SharedState::new(root.to_path_buf(), scripted_turns(vec![]));
    let created = RouteHelpers::create_agent_thread(
        State(Arc::clone(&state)),
        Json(agent::CreateAgentThreadBody {
            scope: "a".to_string(),
            goal: "g".to_string(),
            worktree: Some(false),
            provider: None,
            model: None,
            issue: None,
            orchestrate: false,
        }),
    )
    .await
    .unwrap()
    .0;
    assert!(!created.plan && created.todos.is_empty());
    let id = created.id;
    let command = |argv: &[&str]| {
        Json(agent::AgentCommandBody {
            argv: argv.iter().map(|s| (*s).to_string()).collect(),
        })
    };

    let ran = RouteHelpers::run_agent_command(
        State(Arc::clone(&state)),
        AxumPath(id.clone()),
        command(&["ls", "a"]),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(ran.end.tag(), "done");
    // The `[command]` note shows as the command and its result, as it ran.
    let n = ran.thread.transcript.len();
    assert!(
        matches!(
            &ran.thread.transcript[n - 3..],
            [
                agent::TranscriptEntry::User { text },
                agent::TranscriptEntry::ToolCall { name, .. },
                agent::TranscriptEntry::ToolResult { content, is_error: false, .. },
            ] if text == "! ls a" && name == "run_command" && content.contains("exit 0\n")
        ),
        "{:?}",
        ran.thread.transcript
    );

    let paused = RouteHelpers::run_agent_command(
        State(Arc::clone(&state)),
        AxumPath(id.clone()),
        command(&["touch", "a/new.txt"]),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(paused.end.tag(), "paused");
    let json = serde_json::to_value(&paused).unwrap();
    assert_eq!(json["end"], "paused", "the tag stays a plain string field");
    assert!(json["approval"].is_object());
    assert!(paused.thread.pending.is_some());
    let resumed = RouteHelpers::decide_agent_permission(
        State(Arc::clone(&state)),
        AxumPath(id.clone()),
        Json(agent::AgentDecisionBody {
            decision: crate::agent::Decision::AllowOnce,
            answer: None,
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(resumed.end.tag(), "done");
    assert!(root.join("a/new.txt").exists());

    let planned = RouteHelpers::set_agent_plan(
        State(Arc::clone(&state)),
        AxumPath(id.clone()),
        Json(agent::AgentPlanBody { on: true }),
    )
    .await
    .unwrap()
    .0;
    assert!(planned.plan);
    // No plan was proposed, so there is nothing to approve; plan mode stays on.
    let no_plan =
        RouteHelpers::approve_agent_proposal(State(Arc::clone(&state)), AxumPath(id.clone())).await;
    assert!(
        matches!(no_plan, Err(BackendError::BadRequest { .. })),
        "{no_plan:?}"
    );
    let refused = RouteHelpers::run_agent_command(
        State(Arc::clone(&state)),
        AxumPath(id.clone()),
        command(&["touch", "a/other.txt"]),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(refused.end.tag(), "done");
    assert!(refused.thread.plan && !root.join("a/other.txt").exists());
    // The plan mode notice is logged: the reopened thread shows the same lines.
    assert!(refused.thread.transcript.iter().any(|e| matches!(
        e,
        agent::TranscriptEntry::Event { event: crate::agent::AgentEvent::Notice { text } }
            if text.contains("plan mode is on")
    )));
    let reopened = RouteHelpers::get_agent_thread(State(Arc::clone(&state)), AxumPath(id.clone()))
        .await
        .unwrap()
        .0;
    assert_eq!(reopened.transcript, refused.thread.transcript);

    let empty = RouteHelpers::run_agent_command(State(state), AxumPath(id), command(&[]))
        .await
        .unwrap_err();
    assert!(matches!(empty, BackendError::BadRequest { .. }));
}

#[tokio::test]
async fn agent_api_needs_a_model_and_a_real_scope() {
    let repo_dir = repo();
    let state = SharedState::new(repo_dir.to_path_buf(), Err("no key".to_string()));
    let body = || {
        Json(agent::CreateAgentThreadBody {
            scope: ".".to_string(),
            goal: String::new(),
            worktree: None,
            provider: None,
            model: None,
            issue: None,
            orchestrate: false,
        })
    };
    let err = RouteHelpers::create_agent_thread(State(state), body())
        .await
        .unwrap_err();
    assert!(matches!(err, BackendError::ModelUnavailable { .. }));
    let repo_dir = repo();
    let state = SharedState::new(repo_dir.to_path_buf(), scripted(&[]));
    let err = RouteHelpers::create_agent_thread(
        State(state),
        Json(agent::CreateAgentThreadBody {
            scope: "nope".to_string(),
            goal: String::new(),
            worktree: None,
            provider: None,
            model: None,
            issue: None,
            orchestrate: false,
        }),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, BackendError::BadRequest { .. }));
}

fn text_reply(text: &str) -> ModelResponse {
    ModelResponse {
        message: Message {
            role: Role::Assistant,
            content: vec![ContentBlock::Text {
                text: text.to_string(),
            }],
            raw: None,
        },
        stop: StopReason::EndTurn,
        usage: Usage::default(),
        notices: Vec::new(),
    }
}

/// A scripted client for `provider` in the pool; returns it to read its requests.
fn add_client(state: &SharedState, provider: Provider, replies: &[&str]) -> Arc<ModelClient> {
    let client = Arc::new(ModelClient::Scripted(ScriptedClient::new(
        replies.iter().map(|r| text_reply(r)).collect(),
    )));
    state.models.insert(provider, Arc::clone(&client));
    client
}

fn calls(client: &ModelClient) -> usize {
    match client {
        ModelClient::Scripted(s) => s.requests().len(),
        _ => 0,
    }
}

fn create_body(provider: Option<&str>, model: Option<&str>) -> Json<agent::CreateAgentThreadBody> {
    Json(agent::CreateAgentThreadBody {
        scope: ".".to_string(),
        goal: "g".to_string(),
        worktree: Some(false),
        provider: provider.map(str::to_string),
        model: model.map(str::to_string),
        issue: None,
        orchestrate: false,
    })
}

async fn send(
    state: &Arc<SharedState>,
    id: &str,
    text: &str,
) -> Result<agent::AgentRunResponse, BackendError> {
    RouteHelpers::send_agent_message(
        State(Arc::clone(state)),
        AxumPath(id.to_string()),
        Json(agent::AgentSendBody {
            text: text.to_string(),
            images: Vec::new(),
        }),
    )
    .await
    .map(|j| j.0)
}

#[tokio::test]
async fn images_are_sent_saved_and_served() {
    use axum::response::IntoResponse;
    use base64::Engine;
    let repo_dir = repo();
    let state = SharedState::new(repo_dir.to_path_buf(), scripted(&["a picture"]));
    let created =
        RouteHelpers::create_agent_thread(State(Arc::clone(&state)), create_body(None, None))
            .await
            .unwrap()
            .0;
    // A 2x3 PNG header: enough for the type and size checks.
    let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
    png.extend(b"IHDR");
    png.extend(2u32.to_be_bytes());
    png.extend(3u32.to_be_bytes());
    png.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
    let data = base64::engine::general_purpose::STANDARD.encode(&png);
    let image = |data: String| agent::AgentImageBody {
        media_type: Some("image/png".to_string()),
        data,
        name: Some("shot.png".to_string()),
    };
    let bad = RouteHelpers::send_agent_message(
        State(Arc::clone(&state)),
        AxumPath(created.id.clone()),
        Json(agent::AgentSendBody {
            text: "x".to_string(),
            images: vec![image(
                base64::engine::general_purpose::STANDARD.encode("text"),
            )],
        }),
    )
    .await
    .unwrap_err();
    assert!(matches!(bad, BackendError::BadRequest { .. }), "{bad}");
    let run = RouteHelpers::send_agent_message(
        State(Arc::clone(&state)),
        AxumPath(created.id.clone()),
        Json(agent::AgentSendBody {
            text: "what is this?".to_string(),
            images: vec![image(format!("data:image/png;base64,{data}"))],
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(run.end.tag(), "done");
    let agent::TranscriptEntry::Image {
        sha256,
        media_type,
        width,
        ..
    } = &run.thread.transcript[0]
    else {
        panic!("no image entry: {:?}", run.thread.transcript);
    };
    assert_eq!((media_type.as_str(), *width), ("image/png", Some(2)));
    let served = RouteHelpers::agent_attachment(
        State(Arc::clone(&state)),
        AxumPath((created.id.clone(), sha256.clone())),
    )
    .await
    .unwrap()
    .into_response();
    assert_eq!(served.headers()["content-type"], "image/png");
    let body = axum::body::to_bytes(served.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(body.as_ref(), png.as_slice());
    let missing = RouteHelpers::agent_attachment(
        State(Arc::clone(&state)),
        AxumPath((created.id.clone(), "0".repeat(64))),
    )
    .await
    .unwrap_err();
    assert!(matches!(missing, BackendError::NotFound { .. }));
}

#[tokio::test]
async fn thread_runs_on_its_own_provider_and_model() {
    let repo_dir = repo();
    let state = SharedState::new(repo_dir.to_path_buf(), scripted(&[]));
    let err = RouteHelpers::create_agent_thread(
        State(Arc::clone(&state)),
        create_body(Some("openrouter"), Some("openai/gpt-5-nano")),
    )
    .await
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        BackendError::BadRequest {
            reason: "no key for openrouter; set OPENROUTER_API_KEY".to_string()
        }
        .to_string()
    );

    let router = add_client(&state, Provider::OpenRouter, &["from openrouter"]);
    let created = RouteHelpers::create_agent_thread(
        State(Arc::clone(&state)),
        create_body(Some("openrouter"), Some("openai/gpt-5-nano")),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(
        (created.provider.as_str(), created.model.as_str()),
        ("openrouter", "openai/gpt-5-nano")
    );
    let run = send(&state, &created.id, "hi").await.unwrap();
    assert_eq!(run.end.tag(), "done");
    assert_eq!(calls(&router), 1);

    // The default (provider only → its first curated model when not the default's).
    let default =
        RouteHelpers::create_agent_thread(State(Arc::clone(&state)), create_body(None, None))
            .await
            .unwrap()
            .0;
    assert_eq!(
        (default.provider.as_str(), default.model.as_str()),
        ("anthropic", "test-model")
    );
    let only_provider = RouteHelpers::create_agent_thread(
        State(Arc::clone(&state)),
        create_body(Some("openrouter"), None),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(only_provider.model, "anthropic/claude-sonnet-5-5");
    let bad = RouteHelpers::create_agent_thread(
        State(Arc::clone(&state)),
        create_body(Some("gemini"), None),
    )
    .await
    .unwrap_err();
    assert!(matches!(bad, BackendError::BadRequest { .. }));
}

#[tokio::test]
async fn model_route_switches_the_client_and_missing_key_is_400() {
    let repo_dir = repo();
    let state = SharedState::new(repo_dir.to_path_buf(), Err("no default".to_string()));
    let router = add_client(&state, Provider::OpenRouter, &["one"]);
    let openai = add_client(&state, Provider::OpenAi, &["two"]);
    let created = RouteHelpers::create_agent_thread(
        State(Arc::clone(&state)),
        create_body(Some("openrouter"), Some("google/gemini-2.5-pro")),
    )
    .await
    .unwrap()
    .0;
    send(&state, &created.id, "first").await.unwrap();

    let switched = RouteHelpers::set_agent_model(
        State(Arc::clone(&state)),
        AxumPath(created.id.clone()),
        Json(agent::AgentModelBody {
            provider: "openai".to_string(),
            model: "gpt-5-mini".to_string(),
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(
        (switched.provider.as_str(), switched.model.as_str()),
        ("openai", "gpt-5-mini")
    );
    let run = send(&state, &created.id, "second").await.unwrap();
    assert_eq!(run.thread.model, "gpt-5-mini");
    assert_eq!((calls(&router), calls(&openai)), (1, 1));
    // The history goes to the new model as it is.
    if let ModelClient::Scripted(s) = &*openai {
        assert_eq!(s.requests()[0].messages.len(), 3);
    }
    let listed = RouteHelpers::list_agent_threads(State(Arc::clone(&state)))
        .await
        .unwrap()
        .0;
    assert_eq!(listed[0].header.model, "gpt-5-mini");

    let no_key = RouteHelpers::set_agent_model(
        State(Arc::clone(&state)),
        AxumPath(created.id.clone()),
        Json(agent::AgentModelBody {
            provider: "anthropic".to_string(),
            model: "claude-haiku-5-5".to_string(),
        }),
    )
    .await
    .unwrap_err();
    assert!(
        no_key
            .to_string()
            .contains("no key for anthropic; set ANTHROPIC_API_KEY")
    );

    // A thread saved for a provider that has no key now: the run is a 400.
    let root = RouteHelpers::canonical_root(&state).unwrap();
    let store = crate::agent::ThreadStore::new(&root);
    let (header, _, _) = store.load(&created.id).unwrap();
    store
        .set_header(&crate::agent::ThreadHeader {
            provider: "anthropic".to_string(),
            model: "claude-haiku-5-5".to_string(),
            ..header
        })
        .unwrap();
    let err = send(&state, &created.id, "third").await.unwrap_err();
    assert!(matches!(err, BackendError::BadRequest { .. }));
    assert!(
        err.to_string()
            .contains("no key for anthropic; set ANTHROPIC_API_KEY")
    );
}

#[tokio::test]
async fn effort_route_stores_a_per_thread_effort_and_status_shows_it() {
    let repo_dir = repo();
    let state = SharedState::new(repo_dir.to_path_buf(), scripted(&["hi"]));
    add_client(&state, Provider::OpenRouter, &[]);
    let created =
        RouteHelpers::create_agent_thread(State(Arc::clone(&state)), create_body(None, None))
            .await
            .unwrap()
            .0;
    assert_eq!(created.effort, None);
    let effort = |id: &str, effort: &str| {
        RouteHelpers::set_agent_effort(
            State(Arc::clone(&state)),
            AxumPath(id.to_string()),
            Json(agent::AgentEffortBody {
                effort: effort.to_string(),
            }),
        )
    };
    let set = effort(&created.id, "Low").await.unwrap().0;
    assert_eq!(set.effort.as_deref(), Some("low"));
    let bad = effort(&created.id, "turbo").await.unwrap_err();
    assert!(matches!(bad, BackendError::BadRequest { .. }));
    // Saved on the thread: a reload and a model switch keep it.
    let root = RouteHelpers::canonical_root(&state).unwrap();
    let (header, _, _) = crate::agent::ThreadStore::new(&root)
        .load(&created.id)
        .unwrap();
    assert_eq!(header.effort.as_deref(), Some("low"));
    send(&state, &created.id, "go").await.unwrap();

    let status =
        RouteHelpers::agent_thread_status(State(Arc::clone(&state)), AxumPath(created.id.clone()))
            .await
            .unwrap()
            .0;
    assert_eq!(status.effort.as_deref(), Some("low"));
    assert!(status.effort_set);
    assert_eq!(status.compact_at_tokens, 150_000);

    // OpenRouter ignores effort, so setting one is refused.
    let other = RouteHelpers::create_agent_thread(
        State(Arc::clone(&state)),
        create_body(Some("openrouter"), Some("openai/gpt-5-nano")),
    )
    .await
    .unwrap()
    .0;
    let refused = effort(&other.id, "low").await.unwrap_err();
    assert!(refused.to_string().contains("no reasoning effort"));
}

#[tokio::test]
async fn models_route_lists_keyed_providers_and_the_default() {
    let repo_dir = repo();
    let state = SharedState::new(repo_dir.to_path_buf(), scripted(&[]));
    add_client(&state, Provider::OpenRouter, &[]);
    let models = RouteHelpers::list_agent_models(State(state)).await.0;
    let value = serde_json::to_value(&models).unwrap();
    assert_eq!(
        value["default"],
        json!({ "provider": "anthropic", "model": "test-model" })
    );
    assert_eq!(value["providers"], json!(["anthropic", "openrouter"]));
    assert_eq!(
        value["available"][0],
        json!({ "provider": "anthropic", "model": "test-model", "label": "test-model (default)" })
    );
    let ids: Vec<&str> = models.available.iter().map(|o| o.model.as_str()).collect();
    assert!(ids.contains(&"claude-haiku-5-5"));
    assert!(ids.contains(&"google/gemini-2.5-pro"));
    assert!(!ids.contains(&"gpt-5"));
}

#[tokio::test]
async fn fork_takes_a_model_and_pending_context_is_editable() {
    let repo_dir = repo();
    let state = SharedState::new(repo_dir.to_path_buf(), scripted(&["done"]));
    add_client(&state, Provider::OpenRouter, &[]);
    let created =
        RouteHelpers::create_agent_thread(State(Arc::clone(&state)), create_body(None, None))
            .await
            .unwrap()
            .0;
    let with_context = RouteHelpers::add_agent_context(
        State(Arc::clone(&state)),
        AxumPath(created.id.clone()),
        Json(agent::AgentMessageBody {
            text: "node a".to_string(),
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(with_context.pending_context.as_deref(), Some("node a"));
    let replace = |text: &str| {
        RouteHelpers::replace_agent_context(
            State(Arc::clone(&state)),
            AxumPath(created.id.clone()),
            Json(agent::AgentContextBody {
                text: text.to_string(),
            }),
        )
    };
    let edited = replace("node a and b").await.unwrap().0;
    assert_eq!(edited.pending_context.as_deref(), Some("node a and b"));
    let reloaded =
        RouteHelpers::get_agent_thread(State(Arc::clone(&state)), AxumPath(created.id.clone()))
            .await
            .unwrap()
            .0;
    assert_eq!(reloaded.pending_context.as_deref(), Some("node a and b"));
    let removed = replace("").await.unwrap().0;
    assert_eq!(removed.pending_context, None);
    let _ = replace("final context").await.unwrap();
    let run = send(&state, &created.id, "go").await.unwrap();
    assert_eq!(run.thread.pending_context, None);
    let first_user = serde_json::to_value(&run.thread.transcript[0]).unwrap();
    assert_eq!(first_user["text"], "[context] final context");

    let forked = RouteHelpers::fork_agent_thread(
        State(Arc::clone(&state)),
        AxumPath(created.id.clone()),
        Json(agent::AgentForkBody {
            keep: None,
            scope: None,
            goal: None,
            mode: None,
            provider: Some("openrouter".to_string()),
            model: Some("anthropic/claude-haiku-5-5".to_string()),
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(
        (forked.provider.as_str(), forked.model.as_str()),
        ("openrouter", "anthropic/claude-haiku-5-5")
    );
    let inherited = RouteHelpers::fork_agent_thread(
        State(Arc::clone(&state)),
        AxumPath(forked.id.clone()),
        Json(agent::AgentForkBody {
            keep: None,
            scope: None,
            goal: None,
            mode: None,
            provider: None,
            model: None,
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(inherited.model, "anthropic/claude-haiku-5-5");
}

#[tokio::test]
async fn agent_threads_fork_and_take_context() {
    let root = repo();
    std::fs::create_dir_all(root.join("a/b")).unwrap();
    let state = SharedState::new(root.to_path_buf(), scripted(&["a1"]));
    let (_, created) = call(
        Arc::clone(&state),
        "POST",
        "/api/agent/threads",
        Some(json!({ "scope": "a", "goal": "g" })),
    )
    .await;
    let id = created["id"].as_str().unwrap().to_string();
    let (status, sent) = call(
        Arc::clone(&state),
        "POST",
        &format!("/api/agent/threads/{id}/messages"),
        Some(json!({ "text": "q1" })),
    )
    .await;
    assert_eq!(status, 200, "{sent}");
    let fork_at = &sent["thread"]["transcript"][1]["fork_at"];
    assert_eq!(fork_at, &json!(2));
    let fork_uri = format!("/api/agent/threads/{id}/fork");
    let fork = |body: Value| call(Arc::clone(&state), "POST", &fork_uri, Some(body));
    let (status, forked) = fork(json!({ "keep": 2, "scope": "a/b", "goal": "narrow" })).await;
    assert_eq!(status, 200, "{forked}");
    assert_eq!(forked["parent"], json!(id));
    assert_eq!(
        (forked["scope"].as_str(), forked["goal"].as_str()),
        (Some("a/b"), Some("narrow"))
    );
    assert_eq!(forked["transcript"].as_array().unwrap().len(), 2);
    assert_eq!(fork(json!({ "keep": 1 })).await.0, 400);
    assert_eq!(fork(json!({ "mode": "bogus" })).await.0, 400);
    assert_eq!(fork(json!({ "scope": "missing" })).await.0, 400);
    let new_id = forked["id"].as_str().unwrap();
    let (status, with_context) = call(
        Arc::clone(&state),
        "POST",
        &format!("/api/agent/threads/{new_id}/context"),
        Some(json!({ "text": "Selected: a/b" })),
    )
    .await;
    assert_eq!(status, 200, "{with_context}");
    let last = with_context["transcript"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert_eq!(last["text"], json!("[context] Selected: a/b"));
    let (_, source) = call(
        Arc::clone(&state),
        "GET",
        &format!("/api/agent/threads/{id}"),
        None,
    )
    .await;
    assert_eq!(
        source["transcript"].as_array().unwrap().len(),
        2,
        "source unchanged"
    );
}

#[tokio::test]
async fn compact_takes_a_focus_and_context_is_added_and_cleared() {
    let root = repo();
    std::fs::create_dir_all(root.join("a")).unwrap();
    let model = scripted(&["a1", "a2", "SUMMARY"]);
    let client = model.as_ref().unwrap().client.clone();
    let state = SharedState::new(root.to_path_buf(), model);
    let (_, created) = call(
        Arc::clone(&state),
        "POST",
        "/api/agent/threads",
        Some(json!({ "scope": "a", "goal": "g" })),
    )
    .await;
    let id = created["id"].as_str().unwrap().to_string();
    for text in ["q1", "q2"] {
        let (status, sent) = call(
            Arc::clone(&state),
            "POST",
            &format!("/api/agent/threads/{id}/messages"),
            Some(json!({ "text": text })),
        )
        .await;
        assert_eq!(status, 200, "{sent}");
    }
    let compact_uri = format!("/api/agent/threads/{id}/compact");
    let (status, compacted) = call(
        Arc::clone(&state),
        "POST",
        &compact_uri,
        Some(json!({ "focus": "keep the API decisions" })),
    )
    .await;
    assert_eq!(status, 200, "{compacted}");
    assert_eq!(compacted["thread"]["summary"], json!("SUMMARY"));
    let event = compacted["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["type"] == "compacted")
        .unwrap();
    assert!(event["tokens_before"].is_u64() && event["tokens_after"].is_u64());
    let ModelClient::Scripted(scripted) = client.as_ref() else {
        unreachable!()
    };
    let request = format!("{:?}", scripted.requests()[2].messages);
    assert!(request.contains("FOCUS (from the user): keep the API decisions"));
    // No body still works; the compaction was saved, so nothing is left to compact
    // (a second model call would fail: the script is empty).
    let (status, again) = call(Arc::clone(&state), "POST", &compact_uri, None).await;
    assert_eq!(status, 200, "{again}");
    // The kept turn, then the logged compaction notice; the second call adds its own.
    let shown = compacted["thread"]["transcript"].as_array().unwrap();
    assert_eq!(shown.len(), 3);
    assert_eq!(shown[2]["event"]["type"], json!("compacted"));
    let shown_again = again["thread"]["transcript"].as_array().unwrap();
    assert_eq!(&shown_again[..3], &shown[..]);
    assert_eq!(
        shown_again[3]["event"]["text"],
        json!("nothing to compact: the latest prompt is the first message")
    );

    let context_uri = format!("/api/agent/threads/{id}/context");
    for text in ["the API is v2", "keep it small"] {
        let (status, _) = call(
            Arc::clone(&state),
            "POST",
            &context_uri,
            Some(json!({ "text": text })),
        )
        .await;
        assert_eq!(status, 200);
    }
    let (_, view) = call(
        Arc::clone(&state),
        "GET",
        &format!("/api/agent/threads/{id}"),
        None,
    )
    .await;
    assert_eq!(
        view["pendingContext"],
        json!("the API is v2\n\nkeep it small")
    );
    let (status, cleared) = call(
        Arc::clone(&state),
        "PUT",
        &context_uri,
        Some(json!({ "text": "" })),
    )
    .await;
    assert_eq!(status, 200, "{cleared}");
    assert_eq!(cleared["pendingContext"], Value::Null);
}

#[tokio::test]
async fn change_requests_open_as_scoped_threads_or_are_dismissed() {
    let root = repo();
    write(&root, "a/.connor.jsonc", "{}");
    write(&root, "b/.connor.jsonc", "{}");
    let ask = ContentBlock::ToolUse {
        id: "c1".to_string(),
        name: "request_change".to_string(),
        input: json!({ "component": "b", "title": "Add y to b", "details": "a needs y" }),
    };
    let done = ContentBlock::Text {
        text: "filed".to_string(),
    };
    let state = SharedState::new(
        root.to_path_buf(),
        scripted_turns(vec![
            (vec![ask], StopReason::ToolUse),
            (vec![done], StopReason::EndTurn),
        ]),
    );
    let (_, created) = call(
        Arc::clone(&state),
        "POST",
        "/api/agent/threads",
        Some(json!({ "scope": "a", "goal": "g" })),
    )
    .await;
    let from = created["id"].as_str().unwrap().to_string();
    let (status, sent) = call(
        Arc::clone(&state),
        "POST",
        &format!("/api/agent/threads/{from}/messages"),
        Some(json!({ "text": "go" })),
    )
    .await;
    assert_eq!(status, 200, "{sent}");
    let list = |query: &'static str| {
        let state = Arc::clone(&state);
        async move { call(state, "GET", &format!("/api/requests{query}"), None).await }
    };
    let (status, open) = list("?status=open").await;
    assert_eq!(status, 200, "{open}");
    let open = open.as_array().unwrap().clone();
    assert_eq!(open.len(), 1, "{open:?}");
    let id = open[0]["id"].as_str().unwrap().to_string();
    assert_eq!(open[0]["from_thread"], json!(from));
    assert_eq!(open[0]["from_scope"], json!("a"));
    assert_eq!(open[0]["component"], json!("b"));

    let (status, accepted) = call(
        Arc::clone(&state),
        "POST",
        &format!("/api/requests/{id}/accept"),
        None,
    )
    .await;
    assert_eq!(status, 200, "{accepted}");
    let thread = &accepted["thread"];
    assert_eq!(thread["scope"], json!("b"));
    assert_eq!(thread["goal"], json!("Add y to b"));
    let note = thread["transcript"][0]["text"].as_str().unwrap();
    assert!(note.starts_with("[context] Change request `"), "{note}");
    assert!(note.contains("a needs y"), "{note}");
    assert_eq!(accepted["request"]["status"], json!("accepted"));
    assert_eq!(accepted["request"]["thread_id"], thread["id"]);
    let (_, reloaded) = call(
        Arc::clone(&state),
        "GET",
        &format!("/api/agent/threads/{}", thread["id"].as_str().unwrap()),
        None,
    )
    .await;
    assert_eq!(reloaded["transcript"][0]["text"], json!(note));
    assert_eq!(list("?status=open").await.1, json!([]));
    assert_eq!(
        list("?status=accepted").await.1.as_array().unwrap().len(),
        1
    );
    let accept_again = call(
        Arc::clone(&state),
        "POST",
        &format!("/api/requests/{id}/accept"),
        None,
    )
    .await;
    assert_eq!(accept_again.0, 409);

    let other = crate::agent::ChangeRequest::open(crate::agent::NewRequest {
        from_thread: &from,
        from_scope: "a",
        component: "b",
        title: "Other",
        details: "",
    });
    crate::agent::RequestStore::new(&root).save(&other).unwrap();
    let dismiss = |id: String| {
        let state = Arc::clone(&state);
        async move { call(state, "POST", &format!("/api/requests/{id}/dismiss"), None).await }
    };
    let (status, dismissed) = dismiss(other.id.clone()).await;
    assert_eq!(status, 200, "{dismissed}");
    assert_eq!(dismissed["status"], json!("dismissed"));
    assert_eq!(dismiss(other.id.clone()).await.0, 409);
    assert_eq!(dismiss("nope".to_string()).await.0, 404);
    assert_eq!(list("?status=open").await.1, json!([]));
    assert_eq!(list("").await.1.as_array().unwrap().len(), 2);
    assert_eq!(list("?status=bogus").await.0, 400);
}

/// A committed git repo with folder `a`; local identity, no signing.
fn git_repo() -> crate::scope::TestRepo {
    let root = repo().canonical();
    write(&root, "a/f.txt", "hello\n");
    git(&root, &["init", "-q"]);
    git(&root, &["config", "user.email", "t@t"]);
    git(&root, &["config", "user.name", "t"]);
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "base"]);
    root
}

#[tokio::test]
async fn agent_threads_work_in_their_own_worktree() {
    let root = git_repo();
    let write_call = ContentBlock::ToolUse {
        id: "c1".to_string(),
        name: "write_file".to_string(),
        input: json!({ "path": "a/new.txt", "content": "from agent\n" }),
    };
    let done = ContentBlock::Text {
        text: "done".to_string(),
    };
    let state = SharedState::new(
        root.to_path_buf(),
        scripted_turns(vec![
            (vec![write_call], StopReason::ToolUse),
            (vec![done], StopReason::EndTurn),
        ]),
    );
    let (status, created) = call(
        Arc::clone(&state),
        "POST",
        "/api/agent/threads",
        Some(json!({ "scope": "a", "goal": "g" })),
    )
    .await;
    assert_eq!(status, 200, "{created}");
    let id = created["id"].as_str().unwrap().to_string();
    let worktree = &created["worktree"];
    assert_eq!(worktree["branch"], json!(format!("connor/{id}")));
    assert_eq!(worktree["exists"], json!(true));
    let dir = root.join(worktree["path"].as_str().unwrap());
    assert!(dir.join("a/f.txt").is_file(), "full checkout");

    let (status, sent) = call(
        Arc::clone(&state),
        "POST",
        &format!("/api/agent/threads/{id}/messages"),
        Some(json!({ "text": "write" })),
    )
    .await;
    assert_eq!(status, 200, "{sent}");
    assert_eq!(sent["end"], json!("done"));
    assert_eq!(
        std::fs::read_to_string(dir.join("a/new.txt")).unwrap(),
        "from agent\n"
    );
    assert!(!root.join("a/new.txt").exists(), "main tree untouched");

    let (status, diff) = call(
        Arc::clone(&state),
        "GET",
        &format!("/api/agent/threads/{id}/diff"),
        None,
    )
    .await;
    assert_eq!(status, 200, "{diff}");
    assert_eq!(diff["files"], json!(["a/new.txt"]));
    assert!(diff["diff"].as_str().unwrap().contains("+from agent"));

    let (status, forked) = call(
        Arc::clone(&state),
        "POST",
        &format!("/api/agent/threads/{id}/fork"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, 200, "{forked}");
    let fork_dir = root.join(forked["worktree"]["path"].as_str().unwrap());
    assert!(
        !fork_dir.join("a/new.txt").exists(),
        "uncommitted work stays"
    );
    assert!(
        forked["notices"].to_string().contains("not carried over"),
        "{forked}"
    );

    let uri = format!("/api/agent/threads/{id}/worktree");
    let remove = |body: Value| call(Arc::clone(&state), "POST", &uri, Some(body));
    let (status, refused) = remove(json!({ "action": "remove" })).await;
    assert_eq!(status, 409, "{refused}");
    assert!(dir.is_dir());
    assert_eq!(remove(json!({ "action": "drop" })).await.0, 422);
    let (status, removed) = remove(json!({ "action": "remove", "force": true })).await;
    assert_eq!(status, 200, "{removed}");
    assert_eq!(removed["worktree"]["exists"], json!(false));
    assert!(!dir.exists());

    let (status, plain) = call(
        Arc::clone(&state),
        "POST",
        "/api/agent/threads",
        Some(json!({ "scope": "a", "worktree": false })),
    )
    .await;
    assert_eq!(status, 200, "{plain}");
    assert_eq!(plain["worktree"], Value::Null);
    let plain_id = plain["id"].as_str().unwrap();
    let (status, _) = call(
        state,
        "GET",
        &format!("/api/agent/threads/{plain_id}/diff"),
        None,
    )
    .await;
    assert_eq!(status, 400);
}

/// `…/terminal` (#667): the folder and `cd` come from the saved thread; a thread in the
/// main tree or with a removed folder is refused. `POST` (open the terminal) is not sent
/// for a live worktree here, so the test opens no window.
#[tokio::test]
async fn the_terminal_route_names_only_a_thread_worktree() {
    let root = git_repo();
    let state = SharedState::new(root.to_path_buf(), scripted_turns(Vec::new()));
    let create = |body: Value| call(Arc::clone(&state), "POST", "/api/agent/threads", Some(body));
    let (status, created) = create(json!({ "scope": "a", "goal": "g" })).await;
    assert_eq!(status, 200, "{created}");
    let id = created["id"].as_str().unwrap().to_string();
    let uri = format!("/api/agent/threads/{id}/terminal");
    let (status, view) = call(Arc::clone(&state), "GET", &uri, None).await;
    assert_eq!(status, 200, "{view}");
    let dir = root
        .join(created["worktree"]["path"].as_str().unwrap())
        .canonicalize()
        .unwrap();
    assert_eq!(view["path"], json!(dir.display().to_string()));
    let cd = view["cd"].as_str().unwrap();
    assert!(cd.starts_with("cd ") && cd.ends_with(&id), "{view}");
    assert_eq!(view["canOpen"], json!(cfg!(target_os = "macos")));

    // A path in the request is not read: the folder is the thread's.
    let (status, other) = call(Arc::clone(&state), "GET", &format!("{uri}?path=/etc"), None).await;
    assert_eq!(status, 200);
    assert_eq!(other["path"], view["path"]);

    let (status, plain) = create(json!({ "scope": "a", "worktree": false })).await;
    assert_eq!(status, 200, "{plain}");
    let plain_uri = format!(
        "/api/agent/threads/{}/terminal",
        plain["id"].as_str().unwrap()
    );
    for method in ["GET", "POST"] {
        let (status, refused) = call(Arc::clone(&state), method, &plain_uri, None).await;
        assert_eq!(status, 400, "{method} {refused}");
    }
    let (status, _) = call(
        Arc::clone(&state),
        "POST",
        "/api/agent/threads/nope/terminal",
        None,
    )
    .await;
    assert!(status.is_client_error(), "{status}");

    let (status, _) = call(
        Arc::clone(&state),
        "POST",
        &format!("/api/agent/threads/{id}/worktree"),
        Some(json!({ "action": "remove", "force": true })),
    )
    .await;
    assert_eq!(status, 200);
    for method in ["GET", "POST"] {
        let (status, refused) = call(Arc::clone(&state), method, &uri, None).await;
        assert_eq!(status, 409, "{method} {refused}");
    }
}

#[tokio::test]
async fn thread_compare_gives_the_uses_its_worktree_changed() {
    let root = repo().canonical();
    write(
        &root,
        "a/.connor.jsonc",
        "{ \"title\": \"A\", \"oneLiner\": \"a\" }",
    );
    write(
        &root,
        "b/.connor.jsonc",
        "{ \"title\": \"B\", \"oneLiner\": \"b\" }",
    );
    git(&root, &["init", "-q"]);
    git(&root, &["config", "user.email", "t@t"]);
    git(&root, &["config", "user.name", "t"]);
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "base"]);
    let state = SharedState::new(root.to_path_buf(), scripted(&[]));
    let (status, created) = call(
        Arc::clone(&state),
        "POST",
        "/api/agent/threads",
        Some(json!({ "scope": "a" })),
    )
    .await;
    assert_eq!(status, 200, "{created}");
    let id = created["id"].as_str().unwrap().to_string();
    let dir = root.join(created["worktree"]["path"].as_str().unwrap());
    // The thread declares a new dependency in its worktree only.
    write(
        &dir,
        "a/.connor.md",
        "# A\n\n```connor\ncomponent a\nuses b\n```\n",
    );
    let uri = format!("/api/agent/threads/{id}/compare");
    let (status, diff) = call(Arc::clone(&state), "GET", &uri, None).await;
    assert_eq!(status, 200, "{diff}");
    assert_eq!(diff["addedEdges"], json!([["a", "b"]]));
    assert_eq!(diff["removedEdges"], json!([]));
    assert!(!root.join("a/.connor.md").exists(), "main tree untouched");

    let (status, plain) = call(
        Arc::clone(&state),
        "POST",
        "/api/agent/threads",
        Some(json!({ "scope": "a", "worktree": false })),
    )
    .await;
    assert_eq!(status, 200, "{plain}");
    let plain_id = plain["id"].as_str().unwrap();
    let uri = format!("/api/agent/threads/{plain_id}/compare");
    assert_eq!(call(state, "GET", &uri, None).await.0, 400);
}

#[tokio::test]
async fn non_git_repos_run_threads_in_the_main_tree() {
    let repo_dir = repo();
    let state = SharedState::new(repo_dir.to_path_buf(), scripted(&[]));
    let (status, created) = call(
        state,
        "POST",
        "/api/agent/threads",
        Some(json!({ "scope": "." })),
    )
    .await;
    assert_eq!(status, 200, "{created}");
    assert_eq!(created["worktree"], Value::Null);
}

#[tokio::test]
async fn agent_permission_answers_are_logged_without_contents() {
    let root = repo();
    std::fs::create_dir_all(root.join("a")).unwrap();
    let write_call = ContentBlock::ToolUse {
        id: "c1".to_string(),
        name: "write_file".to_string(),
        input: json!({ "path": "b/x.txt", "content": "secret contents" }),
    };
    let done = ContentBlock::Text {
        text: "ok".to_string(),
    };
    let state = SharedState::new(
        root.to_path_buf(),
        scripted_turns(vec![
            (vec![write_call], StopReason::ToolUse),
            (vec![done], StopReason::EndTurn),
        ]),
    );
    let (status, created) = call(
        Arc::clone(&state),
        "POST",
        "/api/agent/threads",
        Some(json!({ "scope": "a", "goal": "g" })),
    )
    .await;
    assert_eq!(status, 200, "{created}");
    let id = created["id"].as_str().unwrap().to_string();
    let (status, paused) = call(
        Arc::clone(&state),
        "POST",
        &format!("/api/agent/threads/{id}/messages"),
        Some(json!({ "text": "write b" })),
    )
    .await;
    assert_eq!((status.as_u16(), &paused["end"]), (200, &json!("paused")));
    let (status, out) = call(
        Arc::clone(&state),
        "POST",
        &format!("/api/agent/threads/{id}/decision"),
        Some(json!({ "decision": "deny" })),
    )
    .await;
    assert_eq!(status, 200, "{out}");
    let log = feedback(&state).await;
    assert_eq!(log["total"], 1, "{log}");
    let record = &log["records"][0];
    assert_eq!(
        (record["source"].clone(), record["decision"].clone()),
        (json!("agent_permission"), json!("deny"))
    );
    assert_eq!(
        (
            record["scope"].clone(),
            record["thread_id"].clone(),
            record["model"].clone()
        ),
        (json!("a"), json!(id), json!("test-model"))
    );
    assert_eq!(record["subject"]["kind"], json!("write"));
    assert_eq!(record["subject"]["path"], json!("b/x.txt"));
    assert!(!log.to_string().contains("secret contents"));
}

#[tokio::test]
async fn an_approval_in_a_background_thread_reports_it_blocked() {
    use axum::response::IntoResponse;
    use futures_util::StreamExt;
    let root = repo();
    std::fs::create_dir_all(root.join("a")).unwrap();
    let write_call = ContentBlock::ToolUse {
        id: "c1".to_string(),
        name: "write_file".to_string(),
        input: json!({ "path": "b/x.txt", "content": "x" }),
    };
    let state = SharedState::new(
        root.to_path_buf(),
        scripted_turns(vec![(vec![write_call], StopReason::ToolUse)]),
    );
    let (_, created) = call(
        Arc::clone(&state),
        "POST",
        "/api/agent/threads",
        Some(json!({ "scope": "a", "goal": "g" })),
    )
    .await;
    let id = created["id"].as_str().unwrap().to_string();
    let events = RouteHelpers::agent_attention_events(State(Arc::clone(&state)))
        .await
        .into_response();
    let mut body = events.into_body().into_data_stream();
    let (status, paused) = call(
        Arc::clone(&state),
        "POST",
        &format!("/api/agent/threads/{id}/messages"),
        Some(json!({ "text": "write b" })),
    )
    .await;
    assert_eq!((status.as_u16(), &paused["end"]), (200, &json!("paused")));
    let mut text = String::new();
    let blocked = format!(r#""id":"{id}","status":"blocked""#);
    while !text.contains(&blocked) {
        let chunk = tokio::time::timeout(std::time::Duration::from_secs(10), body.next())
            .await
            .expect("an attention event")
            .unwrap()
            .unwrap();
        text.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(text.contains("event: thread.attention_changed"), "{text}");
    let (status, report) = call(state, "GET", "/api/agent/attention", None).await;
    assert_eq!(status, 200, "{report}");
    assert_eq!(report["blocked"], 1, "{report}");
    assert_eq!(report["threads"][0]["id"], json!(id));
    assert_eq!(report["threads"][0]["status"], json!("blocked"));
}

/// The first frame of an SSE response: it must come at once, before any event.
async fn first_sse_frame(response: axum::response::Response) -> String {
    use futures_util::StreamExt;
    let mut body = response.into_body().into_data_stream();
    let chunk = tokio::time::timeout(std::time::Duration::from_secs(1), body.next())
        .await
        .expect("a frame at once")
        .unwrap()
        .unwrap();
    String::from_utf8_lossy(&chunk).into_owned()
}

#[tokio::test]
async fn each_event_stream_sends_an_open_comment_at_once() {
    use axum::response::IntoResponse;
    let root = repo();
    let state = SharedState::new(root.to_path_buf(), scripted(&[]));
    let attention = RouteHelpers::agent_attention_events(State(Arc::clone(&state)))
        .await
        .into_response();
    assert_eq!(first_sse_frame(attention).await, ": open\n\n");
    let run = RouteHelpers::agent_run_events(
        State(state),
        AxumPath("none".to_string()),
        axum::http::HeaderMap::new(),
    )
    .await
    .into_response();
    assert_eq!(first_sse_frame(run).await, ": open\n\n");
}

fn work_client(_: Provider) -> ModelClient {
    ModelClient::Scripted(ScriptedClient::new(vec![text_reply("from work")]))
}

#[tokio::test]
async fn a_thread_runs_on_a_named_api_instance_with_its_own_key_only() {
    let repo_dir = repo();
    let instances = crate::llm::ProviderInstances::parse(
        r#"{ "instances": { "work": { "driver": "openrouter-api" } } }"#,
    )
    .unwrap();
    let pool = ModelPool::offline_with_fake_build(work_client).with_instances(instances);
    let state = SharedState::with_models(repo_dir.to_path_buf(), Err("none".to_string()), pool);
    // The provider's own key does not serve the instance.
    let own = add_client(&state, Provider::OpenRouter, &[]);
    let body = || create_body(Some("openrouter:work"), Some("openai/gpt-5-nano"));
    let refused = RouteHelpers::create_agent_thread(State(Arc::clone(&state)), body())
        .await
        .unwrap_err();
    assert!(
        refused.to_string().contains("no key for openrouter:work"),
        "{refused}"
    );
    let work = crate::llm::ApiAccount::parse("openrouter:work").unwrap();
    state.models.set_account_key(&work, "sk-test-work").unwrap();
    let models = RouteHelpers::list_agent_models(State(Arc::clone(&state)))
        .await
        .0;
    assert!(
        models
            .available
            .iter()
            .any(|o| o.provider == "openrouter:work"),
        "{:?}",
        models.available
    );

    let created = RouteHelpers::create_agent_thread(State(Arc::clone(&state)), body())
        .await
        .unwrap()
        .0;
    assert_eq!(created.provider, "openrouter:work");
    send(&state, &created.id, "hi").await.unwrap();
    assert_eq!(calls(&own), 0);
    let listed = RouteHelpers::list_agent_threads(State(Arc::clone(&state)))
        .await
        .unwrap()
        .0;
    let report = crate::agent::UsageReport::of(&listed, crate::llm::PriceTable::current());
    assert_eq!(report.instances[0].instance, "openrouter:work");
}

/// `GET /api/check?thread=` checks the thread's worktree, not the main tree.
#[tokio::test]
async fn the_check_route_checks_the_thread_worktree() {
    let root = git_repo();
    write(
        &root,
        "a/.connor.jsonc",
        "{ \"title\": \"A\", \"oneLiner\": \"the a\" }\n",
    );
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "component a"]);
    let state = SharedState::new(root.to_path_buf(), scripted(&[]));
    let new_thread = |worktree: bool| {
        let state = Arc::clone(&state);
        async move {
            let body = json!({ "scope": "a", "goal": "g", "worktree": worktree });
            let (status, created) = call(state, "POST", "/api/agent/threads", Some(body)).await;
            assert_eq!(status, 200, "{created}");
            created
        }
    };
    let created = new_thread(true).await;
    let id = created["id"].as_str().unwrap().to_string();
    let dir = root.join(created["worktree"]["path"].as_str().unwrap());
    write(&dir, "a/.connor.jsonc", "{ broken");
    let check = |query: String| {
        let state = Arc::clone(&state);
        async move {
            call(
                state,
                "GET",
                &format!("/api/check?component=a{query}"),
                None,
            )
            .await
        }
    };
    let broken = |reply: &Value| {
        reply["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["file"] == json!("a/.connor.jsonc"))
    };
    let (status, main) = check(String::new()).await;
    assert_eq!(status, 200, "{main}");
    assert!(!broken(&main), "{main}");
    let (status, thread) = check(format!("&thread={id}")).await;
    assert_eq!(status, 200, "{thread}");
    assert_eq!(thread["component"], json!("a"));
    assert!(broken(&thread), "{thread}");
    let plain = new_thread(false).await;
    let (status, reply) = check(format!("&thread={}", plain["id"].as_str().unwrap())).await;
    assert_eq!(status, 200, "{reply}");
    assert!(!broken(&reply), "{reply}");
    assert_eq!(check("&thread=nope".to_string()).await.0, 404);
}

/// A lead (#657) whose run stopped inside `wait_threads` `w1` on its done child `kid`, as a
/// restarted server finds it.
fn interrupted_lead(root: &std::path::Path) {
    use crate::agent::{AgentThread, ParkedWait, ThreadHeader, ThreadOrigin, ThreadStore};
    let store = ThreadStore::new(root);
    let header = |id: &str, origin: ThreadOrigin, orchestrate: bool| ThreadHeader {
        id: id.to_string(),
        goal: "g".to_string(),
        title: None,
        provider: "anthropic".to_string(),
        model: "test-model".to_string(),
        effort: None,
        created_ms: 1,
        origin,
        worktree: None,
        archived: false,
        orchestrate,
        wake_on_child_done: false,
        prompted_by_call: None,
    };
    let kid = AgentThread::new("kid".to_string(), "a".to_string(), "g".to_string());
    let spawned = ThreadOrigin::Spawned {
        parent: "lead".to_string(),
        call: "s0".to_string(),
    };
    store.create(&header("kid", spawned, false), &kid).unwrap();
    let mut lead = AgentThread::new("lead".to_string(), "a".to_string(), "g".to_string());
    store
        .create(&header("lead", ThreadOrigin::Root, true), &lead)
        .unwrap();
    lead.messages = vec![
        Message {
            role: Role::User,
            content: vec![ContentBlock::Text {
                text: "go".to_string(),
            }],
            raw: None,
        },
        Message {
            role: Role::Assistant,
            content: vec![ContentBlock::ToolUse {
                id: "w1".to_string(),
                name: "wait_threads".to_string(),
                input: serde_json::json!({ "ids": ["kid"] }),
            }],
            raw: None,
        },
    ];
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    lead.parked_wait = Some(ParkedWait {
        call_id: "w1".to_string(),
        ids: vec!["kid".to_string()],
        all: false,
        started_ms: now - 1_000,
        deadline_ms: now + 600_000,
        timeout_secs: 900,
    });
    store.save(&mut lead, 0).unwrap();
}

#[tokio::test]
async fn an_interrupted_wait_waits_for_resume_and_resume_continues() {
    let root = repo();
    std::fs::create_dir_all(root.join("a")).unwrap();
    std::fs::write(root.join("a/.connor.jsonc"), "{}\n").unwrap();
    interrupted_lead(&root);
    // The server starts again: nothing runs by itself.
    let state = SharedState::new(root.to_path_buf(), scripted(&["all done"]));
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let view = view_of(&state, "lead").await;
    assert!(!view.running);
    let wait = view
        .interrupted_wait
        .as_ref()
        .expect("shown as an interrupted wait");
    assert_eq!(wait.threads, 1);
    assert!(wait.remaining_secs > 500, "{}", wait.remaining_secs);
    let said = |view: &agent::AgentThreadView| {
        view.transcript.iter().any(
            |e| matches!(e, agent::TranscriptEntry::Assistant { text, .. } if text == "all done"),
        )
    };
    assert!(!said(&view), "no model call before Resume");
    let rows = RouteHelpers::thread_rows(&state).unwrap();
    let lead = rows.iter().find(|r| r.header.id == "lead").unwrap();
    assert!(lead.interrupted_wait);
    assert!(
        !rows
            .iter()
            .find(|r| r.header.id == "kid")
            .unwrap()
            .interrupted_wait
    );

    // Resume: the wait ends (the child is not working) and the model goes on.
    let (_, started) = RouteHelpers::start_agent_run(
        State(Arc::clone(&state)),
        AxumPath("lead".to_string()),
        Json(agent::AgentStartBody::ResumeWait(
            agent::AgentResumeWaitBody {},
        )),
    )
    .await
    .unwrap();
    assert!(started.0.running);
    let view = wait_for_end(&state, "lead").await;
    assert!(said(&view), "the model went on after the wait");
    assert!(view.interrupted_wait.is_none());
    let rows = RouteHelpers::thread_rows(&state).unwrap();
    assert!(
        !rows
            .iter()
            .find(|r| r.header.id == "lead")
            .unwrap()
            .interrupted_wait
    );
    let body: agent::AgentStartBody =
        serde_json::from_value(serde_json::json!({ "resume_wait": {} })).unwrap();
    assert!(matches!(body, agent::AgentStartBody::ResumeWait(_)));
}

#[tokio::test]
async fn a_scope_preview_needs_no_thread_and_prompt_parts_change_the_thread_prompt() {
    let root = repo();
    std::fs::create_dir_all(root.join("a")).unwrap();
    std::fs::write(root.join("a/AGENTS.md"), "A_RULE_TEXT").unwrap();
    std::fs::write(root.join("a/notes.txt"), "PINNED_NOTES").unwrap();
    let state = SharedState::new(root.to_path_buf(), scripted_turns(vec![]));

    // Before Start: no thread exists, and none is made.
    let preview = RouteHelpers::preview_scope(
        State(Arc::clone(&state)),
        Json(agent::ScopePreviewBody {
            scope: "a".to_string(),
            text: "hi".to_string(),
        }),
    )
    .await
    .unwrap()
    .0;
    assert!(
        preview.system.contains("ACTIVE SCOPE: `a`"),
        "{}",
        preview.system
    );
    assert!(preview.system.contains("A_RULE_TEXT"));
    assert!(
        preview
            .items
            .iter()
            .any(|i| i.source == "a/AGENTS.md" && i.rule)
    );
    assert!(
        crate::agent::ThreadStore::new(&root)
            .list()
            .unwrap()
            .is_empty()
    );
    let missing = RouteHelpers::preview_scope(
        State(Arc::clone(&state)),
        Json(agent::ScopePreviewBody {
            scope: "nope".to_string(),
            text: String::new(),
        }),
    )
    .await;
    assert!(matches!(missing, Err(BackendError::BadRequest { .. })));

    // Per thread: turn the rule file off and pin a file.
    let id = new_thread(&state).await;
    let parts = |off: &[&str], pins: &[&str]| {
        Json(agent::PromptPartsBody {
            off: off.iter().map(|s| (*s).to_string()).collect(),
            pins: pins.iter().map(|s| (*s).to_string()).collect(),
        })
    };
    let view = RouteHelpers::set_prompt_parts(
        State(Arc::clone(&state)),
        AxumPath(id.clone()),
        parts(&["a/AGENTS.md"], &["a/notes.txt"]),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(view.prompt_parts.off, ["a/AGENTS.md"]);
    assert_eq!(view.prompt_parts.pins, ["a/notes.txt"]);
    let after = RouteHelpers::preview_agent_message(
        State(Arc::clone(&state)),
        AxumPath(id.clone()),
        Json(agent::AgentMessageBody {
            text: String::new(),
        }),
    )
    .await
    .unwrap()
    .0;
    assert!(!after.system.contains("A_RULE_TEXT"), "{}", after.system);
    assert!(after.system.contains("PINNED_NOTES"));
    let rule = after
        .items
        .iter()
        .find(|i| i.source == "a/AGENTS.md")
        .unwrap();
    assert!(rule.off);
    assert!(
        after
            .items
            .iter()
            .any(|i| i.source == "pin: a/notes.txt" && i.pin)
    );

    let refused = RouteHelpers::set_prompt_parts(
        State(Arc::clone(&state)),
        AxumPath(id.clone()),
        parts(&[], &["../outside.txt"]),
    )
    .await;
    assert!(matches!(refused, Err(BackendError::BadRequest { .. })));
}

#[tokio::test]
async fn cancel_tree_stops_the_leads_working_children() {
    use crate::agent::{AgentThread, ThreadHeader, ThreadOrigin, ThreadStore};
    use crate::routes::thread_host::AgentCancelTreeResponse;
    let root = repo();
    std::fs::create_dir_all(root.join("a")).unwrap();
    let store = ThreadStore::new(&root);
    let header = |id: &str, origin: ThreadOrigin, orchestrate: bool| ThreadHeader {
        id: id.to_string(),
        goal: "g".to_string(),
        title: None,
        provider: "anthropic".to_string(),
        model: "test-model".to_string(),
        effort: None,
        created_ms: 1,
        origin,
        worktree: None,
        archived: false,
        orchestrate,
        prompted_by_call: None,
        wake_on_child_done: false,
    };
    let spawned = |parent: &str| ThreadOrigin::Spawned {
        parent: parent.to_string(),
        call: "s0".to_string(),
    };
    for (id, origin, lead) in [
        ("lead", ThreadOrigin::Root, true),
        ("kid", spawned("lead"), false),
        ("idle", spawned("lead"), false),
        ("theirs", spawned("other"), false),
    ] {
        let thread = AgentThread::new(id.to_string(), "a".to_string(), "g".to_string());
        store.create(&header(id, origin, lead), &thread).unwrap();
    }
    let state = SharedState::new(root.to_path_buf(), scripted_turns(Vec::new()));
    // The lead, `kid` and `theirs` have runs in progress (held: no model call or command,
    // so nothing depends on timing or the sandbox). `idle` has none. A held run's cancel
    // is the handle `POST …/cancel` sets; `the_cancel_route_stops_a_running_command`
    // shows that it ends a real run `cancelled`.
    let lead = state.agent_runs.hold("lead");
    let kid = state.agent_runs.hold("kid");
    let theirs = state.agent_runs.hold("theirs");
    let stopped =
        RouteHelpers::cancel_agent_tree(State(Arc::clone(&state)), AxumPath("lead".into()))
            .await
            .unwrap()
            .0;
    assert_eq!(
        stopped,
        AgentCancelTreeResponse {
            cancelled: true,
            children: 1
        }
    );
    assert!(lead.is_cancelled(), "the lead's run is stopped");
    assert!(kid.is_cancelled(), "its working child is stopped");
    assert!(!theirs.is_cancelled(), "another lead's child runs on");
    // Without a lead run, the children are still stopped.
    let stopped =
        RouteHelpers::cancel_agent_tree(State(Arc::clone(&state)), AxumPath("other".into()))
            .await
            .unwrap()
            .0;
    assert_eq!(
        stopped,
        AgentCancelTreeResponse {
            cancelled: false,
            children: 1
        }
    );
    assert!(theirs.is_cancelled());
}
