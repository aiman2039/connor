//! Tests of wake on child done on this server (#780).

use std::time::{Duration, Instant};

use super::*;
use crate::agent::{AgentThread, ThreadOrigin};
use crate::llm::{
    ContentBlock, Message, ModelClient, ModelResponse, ModelSettings, Provider, Role,
    ScriptedClient, StopReason, Usage,
};
use crate::routes::ModelHandle;
use crate::routes::agent::{AgentThreadView, CreateAgentThreadBody, TranscriptEntry};
use crate::routes::agent_runs::queue::AgentQueueBody;
use crate::routes::tests::repo;

fn model(replies: &[&str]) -> Result<ModelHandle, String> {
    let responses = replies
        .iter()
        .map(|t| ModelResponse {
            message: Message {
                role: Role::Assistant,
                content: vec![ContentBlock::Text {
                    text: (*t).to_string(),
                }],
                raw: None,
            },
            stop: StopReason::EndTurn,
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

async fn new_lead(state: &Arc<SharedState>) -> String {
    RouteHelpers::create_agent_thread(
        State(Arc::clone(state)),
        Json(CreateAgentThreadBody {
            scope: ".".to_string(),
            goal: "lead".to_string(),
            worktree: Some(false),
            provider: None,
            model: None,
            issue: None,
            orchestrate: true,
        }),
    )
    .await
    .unwrap()
    .0
    .id
}

/// A spawned child of `lead`, saved as `spawn_thread` saves it.
fn new_child(state: &Arc<SharedState>, lead: &str, id: &str) {
    let store = ThreadStore::new(&RouteHelpers::canonical_root(state).unwrap());
    let header = ThreadHeader {
        id: id.to_string(),
        goal: format!("goal {id}"),
        origin: ThreadOrigin::Spawned {
            parent: lead.to_string(),
            call: format!("s-{id}"),
        },
        orchestrate: false,
        ..store.header(lead).unwrap()
    };
    let thread = AgentThread::new(id.to_string(), "a".to_string(), header.goal.clone());
    store.create(&header, &thread).unwrap();
}

async fn start(state: &Arc<SharedState>, id: &str) {
    let _reply = RouteHelpers::queue_agent_message(
        State(Arc::clone(state)),
        AxumPath(id.to_string()),
        Json(AgentQueueBody {
            text: "work".to_string(),
            from: None,
        }),
    )
    .await
    .unwrap();
}

async fn set_wake(state: &Arc<SharedState>, id: &str, on: bool) -> ThreadHeader {
    RouteHelpers::set_agent_wake(
        State(Arc::clone(state)),
        AxumPath(id.to_string()),
        Json(AgentWakeBody { on }),
    )
    .await
    .unwrap()
    .0
}

async fn view_of(state: &Arc<SharedState>, id: &str) -> AgentThreadView {
    RouteHelpers::get_agent_thread(State(Arc::clone(state)), AxumPath(id.to_string()))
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

/// Waits until `id` has no run and `done` holds of its view.
async fn until(state: &Arc<SharedState>, id: &str, done: impl Fn(&AgentThreadView) -> bool) {
    let started = Instant::now();
    loop {
        let free = state.agent_lock(id).await.try_lock().is_ok();
        let view = view_of(state, id).await;
        if free && !view.running && done(&view) {
            return;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "timed out");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn children_that_end_close_together_wake_the_lead_once_with_both_notes() {
    let root = repo();
    std::fs::create_dir_all(root.join("a")).unwrap();
    let state = SharedState::new(
        root.to_path_buf(),
        model(&["k1 done", "k2 done", "the lead saw both"]),
    );
    let lead = new_lead(&state).await;
    new_child(&state, &lead, "k1");
    new_child(&state, &lead, "k2");
    assert!(set_wake(&state, &lead, true).await.wake_on_child_done);
    start(&state, "k1").await;
    start(&state, "k2").await;
    until(&state, &lead, |v| !user_texts(v).is_empty()).await;
    let texts = user_texts(&view_of(&state, &lead).await);
    assert_eq!(texts.len(), 1, "one wake run: {texts:?}");
    assert!(texts[0].starts_with("[wake on child done]"), "{texts:?}");
    assert!(
        texts[0].contains("- thread `k1` (goal k1): done"),
        "{texts:?}"
    );
    assert!(
        texts[0].contains("- thread `k2` (goal k2): done"),
        "{texts:?}"
    );
    assert!(view_of(&state, &lead).await.queued.is_empty());
}

#[tokio::test]
async fn with_the_switch_off_or_a_kept_queue_a_child_end_starts_no_lead_run() {
    let root = repo();
    std::fs::create_dir_all(root.join("a")).unwrap();
    let state = SharedState::new(root.to_path_buf(), model(&["k1 done", "k1 again"]));
    let lead = new_lead(&state).await;
    new_child(&state, &lead, "k1");
    // Off (the default): nothing is queued, nothing runs.
    start(&state, "k1").await;
    until(&state, "k1", |v| user_texts(v).len() == 1).await;
    tokio::time::sleep(LeadWake::SETTLE + Duration::from_millis(300)).await;
    let view = view_of(&state, &lead).await;
    assert!(user_texts(&view).is_empty() && view.queued.is_empty());

    // On, but a message the user kept (a restart) waits first: the note waits behind it.
    set_wake(&state, &lead, true).await;
    let store = ThreadStore::new(&RouteHelpers::canonical_root(&state).unwrap());
    ThreadQueue::open(&store)
        .push(
            &lead,
            crate::agent::NewQueued::new("mine", crate::agent::QueuedFrom::User),
        )
        .unwrap();
    start(&state, "k1").await;
    until(&state, "k1", |v| user_texts(v).len() == 2).await;
    tokio::time::sleep(LeadWake::SETTLE + Duration::from_millis(300)).await;
    let view = view_of(&state, &lead).await;
    assert!(user_texts(&view).is_empty(), "no lead run");
    assert_eq!(view.queued.len(), 2, "the kept message, then the wake note");
}
