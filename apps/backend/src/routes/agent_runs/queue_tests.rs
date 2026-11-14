//! Tests of the thread message queue on this server (#781).

use std::time::{Duration, Instant};

use serde_json::json;

use super::*;
use crate::llm::{
    ContentBlock, Message, ModelClient, ModelResponse, ModelSettings, Provider, Role,
    ScriptedClient, StopReason, Usage,
};
use crate::routes::ModelHandle;
use crate::routes::agent::{
    AgentDecisionBody, AgentThreadView, CreateAgentThreadBody, TranscriptEntry,
};
use crate::routes::tests::repo;

fn model(turns: Vec<(Vec<ContentBlock>, StopReason)>) -> Result<ModelHandle, String> {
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

fn text(t: &str) -> (Vec<ContentBlock>, StopReason) {
    (
        vec![ContentBlock::Text {
            text: t.to_string(),
        }],
        StopReason::EndTurn,
    )
}

async fn new_thread(state: &Arc<SharedState>) -> String {
    RouteHelpers::create_agent_thread(
        State(Arc::clone(state)),
        Json(CreateAgentThreadBody {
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

async fn view_of(state: &Arc<SharedState>, id: &str) -> AgentThreadView {
    RouteHelpers::get_agent_thread(State(Arc::clone(state)), AxumPath(id.to_string()))
        .await
        .unwrap()
        .0
}

/// The thread once no run is in progress and its run lock is free (no run is handed over).
async fn settled(state: &Arc<SharedState>, id: &str) -> AgentThreadView {
    let started = Instant::now();
    loop {
        let free = state.agent_lock(id).await.try_lock().is_ok();
        let view = view_of(state, id).await;
        if free && !view.running {
            return view;
        }
        assert!(started.elapsed() < Duration::from_secs(20));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn queue(state: &Arc<SharedState>, id: &str, text: &str) -> AgentQueueReply {
    RouteHelpers::queue_agent_message(
        State(Arc::clone(state)),
        AxumPath(id.to_string()),
        Json(AgentQueueBody {
            text: text.to_string(),
            from: None,
        }),
    )
    .await
    .unwrap()
    .0
}

fn user_texts(view: &AgentThreadView) -> Vec<String> {
    view.transcript
        .iter()
        .filter_map(|e| match e {
            TranscriptEntry::User { text } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_queued_message_waits_through_an_approval_and_starts_when_the_run_ends_done() {
    let root = repo();
    std::fs::create_dir_all(root.join("a")).unwrap();
    std::fs::create_dir_all(root.join("b")).unwrap();
    let write = ContentBlock::ToolUse {
        id: "c1".to_string(),
        name: "write_file".to_string(),
        input: json!({ "path": "b/x.txt", "content": "hi" }),
    };
    let state = SharedState::new(
        root.to_path_buf(),
        model(vec![
            (vec![write], StopReason::ToolUse),
            text("wrote it"),
            text("tests pass"),
        ]),
    );
    let id = new_thread(&state).await;
    // No run and nothing queued: the message starts a run at once.
    let started = queue(&state, &id, "write b/x.txt").await;
    assert!(started.started && started.queued.is_empty());
    let paused = settled(&state, &id).await;
    assert!(paused.pending.is_some(), "the run waits for an approval");
    // A pause does not drain: the message is kept until the run ends.
    let kept = queue(&state, &id, "now run the tests").await;
    assert!(!kept.started);
    assert_eq!(kept.queued.len(), 1);
    assert!(!view_of(&state, &id).await.running);
    let refused =
        RouteHelpers::send_agent_queue(State(Arc::clone(&state)), AxumPath(id.clone())).await;
    assert!(matches!(refused, Err(BackendError::Conflict { .. })));

    // The user allows; that run ends done and hands over to the queued message.
    let decided = RouteHelpers::decide_agent_permission(
        State(Arc::clone(&state)),
        AxumPath(id.clone()),
        Json(AgentDecisionBody {
            decision: crate::agent::Decision::AllowOnce,
            answer: None,
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(decided.end.tag(), "done");
    assert_eq!(
        decided.thread.queued.len(),
        1,
        "the end view still lists it"
    );
    let ended = settled(&state, &id).await;
    assert!(ended.queued.is_empty());
    assert_eq!(user_texts(&ended), ["write b/x.txt", "now run the tests"]);
    assert!(matches!(
        ended.transcript.last(),
        Some(TranscriptEntry::Assistant { text, .. }) if text == "tests pass"
    ));
}

#[tokio::test]
async fn after_a_restart_a_queue_waits_for_the_user_and_send_or_drop_acts_on_it() {
    let root = repo();
    std::fs::create_dir_all(root.join("a")).unwrap();
    let state = SharedState::new(root.to_path_buf(), model(Vec::new()));
    let id = new_thread(&state).await;
    let store = ThreadStore::new(&root);
    // Messages queued before a restart, as the queue file keeps them.
    for text in ["one", "two"] {
        ThreadQueue::open(&store)
            .push(&id, NewQueued::new(text, QueuedFrom::Cli))
            .unwrap();
    }
    // A new server on the same repo: nothing runs by itself.
    let restarted = SharedState::new(
        root.to_path_buf(),
        model(vec![text("first"), text("second")]),
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    let view = view_of(&restarted, &id).await;
    assert!(!view.running);
    assert_eq!(view.queued.len(), 2);
    assert!(user_texts(&view).is_empty(), "no model call");
    // A message while a queue is kept goes to the end of it.
    assert!(!queue(&restarted, &id, "three").await.started);
    let dropped = RouteHelpers::drop_queued_message(
        State(Arc::clone(&restarted)),
        AxumPath((id.clone(), view.queued[1].id)),
    )
    .await
    .unwrap()
    .0;
    let texts: Vec<_> = dropped.queued.iter().map(|q| q.text.as_str()).collect();
    assert_eq!(texts, ["one", "three"]);
    let missing = RouteHelpers::drop_queued_message(
        State(Arc::clone(&restarted)),
        AxumPath((id.clone(), 99)),
    )
    .await;
    assert!(matches!(missing, Err(BackendError::NotFound { .. })));
    // The user sends the queue: the first runs, ends done, and the rest follows.
    let (status, _) =
        RouteHelpers::send_agent_queue(State(Arc::clone(&restarted)), AxumPath(id.clone()))
            .await
            .unwrap();
    assert_eq!(status, StatusCode::ACCEPTED);
    let ended = settled(&restarted, &id).await;
    assert_eq!(user_texts(&ended), ["one", "three"]);
    assert!(ended.queued.is_empty());
}
