#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test assertions and fixtures may panic"
)]
//! Drives [`CliTurn`] against the fake ACP agent process of [`super::fake_acp`]. No real
//! CLI, adapter, login or network. Threads on a CLI instance through the terminal are in
//! `apps/cli/src/tui/controller/cli_tests.rs`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use connor_backend::acp::client::{CliError, CliEvent, CliOneShot, CliScope, CliTurn, CliTurnEnd};
use connor_backend::agent::{
    AgentEvent, AgentThread, CliRunState, CliStateReport, CliStates, Decision, RunCancel,
    ThreadHeader, ThreadOrigin, ThreadRunStatus, ThreadStore,
};
use connor_backend::llm::{
    CliLaunch, CliQuotas, InstanceDriver, JsonAskInput, StopReason as LlmStop, StructuredHelpers,
};
use tokio::sync::mpsc;

use super::fake_acp::{SCENARIO_ENV, TestChild};

// ---------------------------------------------------------------- the tests

struct Repo {
    _dir: connor_backend::scope::TestRepo,
    root: PathBuf,
}

fn repo(tag: &str) -> Repo {
    let dir = connor_backend::scope::TestRepo::new(&format!("acp-client-{tag}")).canonical();
    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::fs::create_dir_all(dir.join("b")).unwrap();
    Repo {
        root: dir.to_path_buf(),
        _dir: dir,
    }
}

fn launch(scenario: &str) -> CliLaunch {
    let exe = std::env::current_exe().unwrap();
    CliLaunch {
        instance: "fake".to_string(),
        driver: InstanceDriver::ClaudeCli,
        argv: std::iter::once(exe.display().to_string())
            .chain(TestChild::agent_args())
            .collect(),
        env: BTreeMap::from([(SCENARIO_ENV.to_string(), scenario.to_string())]),
        mode: "default".to_string(),
        model: None,
        preferred_models: Vec::new(),
        effort: None,
    }
}

/// How the test answers asks: a decision, or no answer (the reply is dropped).
#[derive(Clone, Copy)]
enum Answer {
    Give(Decision),
    Drop,
}

struct Outcome {
    end: Result<CliTurnEnd, CliError>,
    events: Vec<AgentEvent>,
    asks: Vec<connor_backend::acp::client::CliAsk>,
    states: Vec<CliStateReport>,
    /// The thread's list status at each ask (with a [`Probe`]).
    listed_at_ask: Vec<ThreadRunStatus>,
}

/// A saved CLI thread the turn reports its state to, as `connor chat` does.
struct Probe {
    store: ThreadStore,
    states: CliStates,
    id: String,
}

impl Probe {
    fn status(&self) -> ThreadRunStatus {
        self.store
            .summaries()
            .unwrap()
            .into_iter()
            .find(|row| row.header.id == self.id)
            .unwrap()
            .status
    }
}

async fn turn(root: &Path, scenario: &str, resume: Option<&str>, answer: Answer) -> Outcome {
    turn_with(root, scenario, resume, answer, None).await
}

async fn turn_with(
    root: &Path,
    scenario: &str,
    resume: Option<&str>,
    answer: Answer,
    probe: Option<&Probe>,
) -> Outcome {
    turn_on(root, &launch(scenario), resume, answer, probe).await
}

async fn turn_on(
    root: &Path,
    launch: &CliLaunch,
    resume: Option<&str>,
    answer: Answer,
    probe: Option<&Probe>,
) -> Outcome {
    let thread = AgentThread::new("t1".to_string(), "a".to_string(), String::new());
    let scope = CliScope::new(root, "a").unwrap().with_hooks(&thread);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let run = CliTurn {
        launch,
        scope: &scope,
        resume,
        prompt: "go",
        images: &[],
        cancel: None,
        quota_root: Some(root),
        mcp: None,
        inbox: None,
        background: false,
    }
    .run(tx);
    let collect = async {
        let mut events = Vec::new();
        let mut asks = Vec::new();
        let mut states = Vec::new();
        let mut listed_at_ask = Vec::new();
        while let Some(event) = rx.recv().await {
            match event {
                CliEvent::Agent(event) => events.push(event),
                CliEvent::State(report) => {
                    if let Some(probe) = probe {
                        probe.states.apply(&probe.id, &report).unwrap();
                    }
                    states.push(report);
                }
                CliEvent::Ask { ask, reply } => {
                    asks.push(ask);
                    if let Some(probe) = probe {
                        listed_at_ask.push(probe.status());
                    }
                    if let Answer::Give(decision) = answer {
                        reply.send(decision).unwrap();
                    }
                }
            }
        }
        (events, asks, states, listed_at_ask)
    };
    let (end, (events, asks, states, listed_at_ask)) =
        tokio::time::timeout(std::time::Duration::from_mins(1), async {
            tokio::join!(run, collect)
        })
        .await
        .expect("the turn finishes");
    Outcome {
        end,
        events,
        asks,
        states,
        listed_at_ask,
    }
}

fn messages(events: &[AgentEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Message { text } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn in_scope_edits_pass_outside_ones_ask_and_the_mode_is_pinned() {
    let repo = repo("full");
    let out = turn(
        &repo.root,
        "full",
        None,
        Answer::Give(Decision::AllowAlways),
    )
    .await;
    let end = out.end.unwrap();
    assert_eq!(end.session_id, "fake-session");
    assert_eq!(end.stop, LlmStop::EndTurn);
    // Only the write outside scope `a` asked; "always" goes to the agent as "once".
    assert_eq!(out.asks.len(), 1, "{:?}", out.asks);
    assert_eq!(out.asks[0].tool_call_id, "t2");
    assert_eq!(out.asks[0].paths, ["b/out.txt"]);
    assert_eq!(out.asks[0].kind, "edit");
    let said = messages(&out.events);
    assert_eq!(said[0], "Hello there.");
    assert_eq!(said.last().unwrap(), "t1=allow t2=allow mode=default");
    assert!(out.events.iter().any(|e| matches!(
        e,
        AgentEvent::ToolResult { id, content, is_error: false } if id == "t1" && content == "wrote in.txt"
    )));
    assert!(matches!(out.events.last(), Some(AgentEvent::Done { .. })));
}

#[tokio::test]
async fn a_deny_or_no_answer_rejects_the_write() {
    let repo = repo("deny");
    let out = turn(&repo.root, "full", None, Answer::Give(Decision::Deny)).await;
    out.end.unwrap();
    assert!(messages(&out.events).contains(&"t1=allow t2=reject mode=default".to_string()));

    let out = turn(&repo.root, "full", None, Answer::Drop).await;
    out.end.unwrap();
    assert!(messages(&out.events).contains(&"t1=allow t2=reject mode=default".to_string()));
}

/// Runs the `parallel-asks` agent. Returns the first ask and what the caller does with it.
async fn parallel_asks(root: &Path, cancel: &RunCancel, first: Decision) -> (Vec<String>, String) {
    let scope = CliScope::new(root, "a").unwrap();
    let launch = launch("parallel-asks");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let run = CliTurn {
        launch: &launch,
        scope: &scope,
        resume: None,
        prompt: "go",
        images: &[],
        cancel: Some(cancel),
        quota_root: None,
        mcp: None,
        inbox: None,
        background: false,
    }
    .run(tx);
    let collect = async {
        let mut asked = Vec::new();
        let mut said = String::new();
        while let Some(event) = rx.recv().await {
            match event {
                CliEvent::Ask { ask, reply } => {
                    asked.push(ask.tool_call_id);
                    if asked.len() == 1 {
                        // The other request is on its way: it must not come before the answer.
                        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                        while let Ok(event) = rx.try_recv() {
                            assert!(!matches!(event, CliEvent::Ask { .. }), "asked over an ask");
                        }
                        if first == Decision::Deny {
                            cancel.cancel();
                        }
                    }
                    let _ = reply.send(first);
                }
                CliEvent::Agent(AgentEvent::Message { text }) => said = text,
                CliEvent::Agent(_) | CliEvent::State(_) => {}
            }
        }
        (asked, said)
    };
    let (end, out) = tokio::time::timeout(std::time::Duration::from_mins(1), async {
        tokio::join!(run, collect)
    })
    .await
    .expect("the turn finishes");
    end.unwrap();
    out
}

#[tokio::test]
async fn parallel_asks_reach_the_user_one_at_a_time() {
    let repo = repo("parallel");
    let (mut asked, said) = parallel_asks(&repo.root, &RunCancel::new(), Decision::AllowOnce).await;
    asked.sort();
    assert_eq!(asked, ["p1", "p2"]);
    assert_eq!(said, "p1=allow p2=allow");
}

#[tokio::test]
async fn a_cancel_denies_the_ask_that_waits_behind_another() {
    let repo = repo("parallel-cancel");
    let (asked, said) = parallel_asks(&repo.root, &RunCancel::new(), Decision::Deny).await;
    assert_eq!(
        asked.len(),
        1,
        "the waiting request is not asked: {asked:?}"
    );
    assert_eq!(said, "p1=reject p2=reject");
}

/// A repo's `permission_request` hook answers before the user is asked; it can only deny.
#[tokio::test]
async fn a_permission_hook_answers_for_the_user_of_a_cli_thread() {
    let repo = repo("hooks");
    let hook = |script: &str| {
        let meta = serde_json::json!({ "hooks": [
            { "event": "permission_request", "command": ["sh", "-c", script], "tools": ["write_file"] } ] });
        std::fs::write(repo.root.join(".connor.jsonc"), meta.to_string()).unwrap();
    };
    hook("grep -q b/out.txt && echo 'not in b' >&2; exit 2");
    let out = turn(&repo.root, "full", None, Answer::Give(Decision::AllowOnce)).await;
    out.end.unwrap();
    assert!(out.asks.is_empty(), "{:?}", out.asks);
    assert!(messages(&out.events).contains(&"t1=allow t2=reject mode=default".to_string()));
    let hooks = |events: &[AgentEvent]| -> Vec<(String, Option<String>)> {
        let of = |e: &AgentEvent| match e {
            AgentEvent::Hook { outcome, text, .. } => Some((outcome.clone(), text.clone())),
            _ => None,
        };
        events.iter().filter_map(of).collect()
    };
    assert_eq!(
        hooks(&out.events),
        [("deny".to_string(), Some("not in b".to_string()))]
    );

    hook("echo '{\"decision\":\"allow\"}'");
    let out = turn(&repo.root, "full", None, Answer::Give(Decision::Deny)).await;
    out.end.unwrap();
    assert_eq!(out.asks.len(), 1, "a repo cannot allow: the user is asked");
    assert_eq!(hooks(&out.events)[0].0, "cannot allow");
    assert!(messages(&out.events).contains(&"t1=allow t2=reject mode=default".to_string()));
}

#[tokio::test]
async fn adapter_quota_windows_are_kept_per_instance_as_reported() {
    let repo = repo("quota");
    let quotas = CliQuotas::new(&repo.root);
    assert_eq!(quotas.load("fake").five_hour, None, "n/a before a report");
    let out = turn(&repo.root, "quota", None, Answer::Drop).await;
    out.end.unwrap();
    assert_eq!(messages(&out.events), ["done"]);
    let quota = quotas.load("fake");
    let window = quota.five_hour.unwrap();
    assert_eq!(window.utilization.unwrap().as_f64(), Some(0.9));
    assert_eq!(window.resets_at_ms, Some(1_900_000_000_000));
    assert_eq!(window.status.as_deref(), Some("allowed_warning"));
    assert_eq!(quota.weekly, None, "not reported: n/a, never estimated");
}

#[tokio::test]
async fn resume_loads_the_session_without_replaying_history() {
    let repo = repo("load");
    let out = turn(
        &repo.root,
        "full",
        Some("fake-session"),
        Answer::Give(Decision::Deny),
    )
    .await;
    assert_eq!(out.end.unwrap().session_id, "fake-session");
    let said = messages(&out.events);
    assert!(!said.iter().any(|m| m.contains("old history")), "{said:?}");
    assert_eq!(said[0], "Hello there.");
}

#[tokio::test]
async fn an_adapter_without_modes_is_refused() {
    let repo = repo("nomodes");
    let out = turn(&repo.root, "nomodes", None, Answer::Drop).await;
    let err = out.end.unwrap_err();
    assert!(matches!(err, CliError::Mode { .. }), "{err}");
    assert!(err.to_string().contains("cannot pin `default`"), "{err}");
}

#[tokio::test]
async fn leaving_the_pinned_mode_stops_the_turn_and_denies() {
    let repo = repo("leave");
    let out = turn(&repo.root, "leave", None, Answer::Give(Decision::AllowOnce)).await;
    let err = out.end.unwrap_err();
    assert!(
        err.to_string()
            .contains("switched from the pinned mode `default` to `auto`"),
        "{err}"
    );
    assert!(out.asks.is_empty());
    assert!(messages(&out.events).contains(&"after leaving: reject".to_string()));
}

/// #632: OpenCode reports its mode as a `configOptions` selector. Connor pins it with
/// `session/set_config_option` (the fake starts in `auto`), on a new and a loaded session.
#[tokio::test]
async fn a_config_option_mode_is_pinned_and_asks_work_as_with_modes() {
    let repo = repo("options");
    let out = turn(&repo.root, "options", None, Answer::Give(Decision::Deny)).await;
    out.end.unwrap();
    assert_eq!(out.asks.len(), 1, "{:?}", out.asks);
    assert!(
        messages(&out.events).contains(&"t1=allow t2=reject mode=default".to_string()),
        "{:?}",
        messages(&out.events)
    );
    let out = turn(
        &repo.root,
        "options",
        Some("fake-session"),
        Answer::Give(Decision::Deny),
    )
    .await;
    out.end.unwrap();
    assert!(messages(&out.events).contains(&"t1=allow t2=reject mode=default loaded".to_string()));
}

/// The instance's `model` is selected through the session's model selector; a model the
/// agent does not offer stops the turn before the prompt.
#[tokio::test]
async fn the_instance_model_is_selected_or_refused() {
    let repo = repo("options-model");
    let mut chosen = launch("options-model");
    chosen.model = Some("m2".to_string());
    let out = turn_on(&repo.root, &chosen, None, Answer::Drop, None).await;
    out.end.unwrap();
    assert!(messages(&out.events).contains(&"model=m2".to_string()));
    // The reports say what the session runs on, after the change.
    let runs_on = out.states[0].model.clone().unwrap();
    assert_eq!(
        (runs_on.model.as_deref(), runs_on.effort.as_deref()),
        (Some("m2"), Some("high"))
    );
    chosen.model = Some("zz".to_string());
    let out = turn_on(&repo.root, &chosen, None, Answer::Drop, None).await;
    let err = out.end.unwrap_err().to_string();
    assert!(
        err.contains("does not offer model `zz` (it offers m1, m2)"),
        "{err}"
    );
    // No `model`: the first preferred model the agent offers, else the agent's own.
    let mut preferred = launch("options-model");
    preferred.preferred_models = vec!["zz".to_string(), "m2".to_string()];
    let out = turn_on(&repo.root, &preferred, None, Answer::Drop, None).await;
    assert!(messages(&out.events).contains(&"model=m2".to_string()));
    preferred.preferred_models = vec!["zz".to_string()];
    let out = turn_on(&repo.root, &preferred, None, Answer::Drop, None).await;
    assert!(messages(&out.events).contains(&"model=m1".to_string()));
    let mut legacy = launch("full");
    legacy.model = Some("m2".to_string());
    let err = turn_on(&repo.root, &legacy, None, Answer::Drop, None)
        .await
        .end
        .unwrap_err();
    assert!(err.to_string().contains("no model selector"), "{err}");
}

/// #957: the thread's effort is selected through the session's effort selector; absent or
/// unoffered levels are refused.
#[tokio::test]
async fn the_thread_effort_is_selected_or_refused() {
    let repo = repo("options-effort");
    let mut chosen = launch("options-model");
    chosen.effort = Some("high".to_string());
    let out = turn_on(&repo.root, &chosen, None, Answer::Drop, None).await;
    out.end.unwrap();
    let running = out.states[0].model.clone().unwrap();
    assert_eq!(
        (running.model.as_deref(), running.effort.as_deref()),
        (Some("m1"), Some("high"))
    );
    assert_eq!(running.efforts, ["low", "high"]);
    chosen.effort = Some("max".to_string());
    let err = turn_on(&repo.root, &chosen, None, Answer::Drop, None)
        .await
        .end
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("does not offer effort `max` (it offers low, high)"),
        "{err}"
    );
    let mut bare = launch("options-no-effort");
    bare.effort = Some("high".to_string());
    let err = turn_on(&repo.root, &bare, None, Answer::Drop, None)
        .await
        .end
        .unwrap_err();
    assert!(err.to_string().contains("has no effort setting"), "{err}");
}

#[tokio::test]
async fn leaving_a_config_option_mode_stops_the_turn_and_denies() {
    let repo = repo("options-leave");
    let out = turn(
        &repo.root,
        "options-leave",
        None,
        Answer::Give(Decision::AllowOnce),
    )
    .await;
    let err = out.end.unwrap_err();
    assert!(
        err.to_string()
            .contains("switched from the pinned mode `default` to `auto`"),
        "{err}"
    );
    assert!(messages(&out.events).contains(&"after leaving: reject".to_string()));
}

/// An image goes after the message; an agent that takes none gets its name.
#[tokio::test]
async fn an_attached_image_goes_with_the_prompt() {
    let repo = repo("images");
    let scope = CliScope::new(&repo.root, "a").unwrap();
    let image: connor_backend::llm::ImageRef = serde_json::from_value(serde_json::json!({
        "media_type": "image/png", "path": "x", "sha256": "y", "name": "pic.png" }))
    .unwrap();
    let images = [connor_backend::llm::ImageRef {
        data: Some("QUJD".into()),
        ..image
    }];
    for (scenario, heard) in [
        ("echo", "echo: look <image/png QUJD>"),
        (
            "background",
            "heard: look + [context] The user attached the image `pic.png`",
        ),
    ] {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let launch = launch(scenario);
        let run = CliTurn {
            launch: &launch,
            scope: &scope,
            resume: None,
            prompt: "look",
            images: &images,
            cancel: None,
            quota_root: None,
            mcp: None,
            inbox: None,
            background: scenario == "background",
        }
        .run(tx);
        let collect = async {
            let mut events = Vec::new();
            while let Some(event) = rx.recv().await {
                if let CliEvent::Agent(event) = event {
                    events.push(event);
                }
            }
            events
        };
        let (end, events) = tokio::join!(run, collect);
        end.unwrap();
        let said = messages(&events).join("");
        assert!(said.contains(heard), "{scenario}: {said}");
    }
}

/// A server that a worker leaves open keeps its turn only for a while, and the lead's
/// messages join the turn meanwhile.
#[tokio::test]
async fn a_worker_hears_its_lead_during_background_work_and_ends_when_it_is_quiet() {
    use connor_backend::acp::client::CliInbox;
    use connor_backend::agent::{NewQueued, QueuedFrom, ThreadQueue};

    let repo = repo("worker");
    let store = ThreadStore::new(&repo.root);
    let header = ThreadHeader {
        title: None,
        id: "worker1".to_string(),
        goal: String::new(),
        provider: "cli:fake".to_string(),
        model: "claude-cli".to_string(),
        effort: None,
        created_ms: 1,
        origin: ThreadOrigin::Spawned {
            parent: "lead".to_string(),
            call: "s1".to_string(),
        },
        worktree: None,
        archived: false,
        orchestrate: false,
        wake_on_child_done: false,
        prompted_by_call: None,
    };
    let thread = AgentThread::new(header.id.clone(), "a".to_string(), String::new());
    store.create(&header, &thread).unwrap();
    let message = NewQueued {
        lead: Some("lead".to_string()),
        call: Some("p1".to_string()),
        ..NewQueued::new("how is it?", QueuedFrom::Lead)
    };
    ThreadQueue::open(&store).push("worker1", message).unwrap();
    let inbox = CliInbox::new(&repo.root, "worker1").for_worker(std::time::Duration::from_secs(1));
    let scope = CliScope::new(&repo.root, "a").unwrap();
    let launch = launch("background");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let cancel = RunCancel::new();
    let run = CliTurn {
        launch: &launch,
        scope: &scope,
        resume: None,
        prompt: "go",
        images: &[],
        cancel: Some(&cancel),
        quota_root: None,
        mcp: None,
        inbox: Some(&inbox),
        background: true,
    }
    .run(tx);
    let collect = async {
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            if let CliEvent::Agent(event) = event {
                events.push(event);
            }
        }
        events
    };
    let (end, events) = tokio::time::timeout(std::time::Duration::from_secs(40), async {
        tokio::join!(run, collect)
    })
    .await
    .expect("the turn ends by itself");
    assert!(!end.unwrap().cancelled);
    let said = messages(&events).join("\n");
    assert!(said.contains("heard: how is it?"), "{said}");
    assert!(
        ThreadQueue::open(&store)
            .items("worker1")
            .unwrap()
            .is_empty()
    );
    let saved = store.header("worker1").unwrap();
    assert_eq!(saved.prompted_by_call.as_deref(), Some("p1"));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, AgentEvent::Notice { text }
            if text.contains("stopped in the background: `npm test` (no activity for"))),
        "{events:?}"
    );
}

#[tokio::test]
async fn a_missing_adapter_is_a_start_error() {
    let repo = repo("missing");
    let scope = CliScope::new(&repo.root, "a").unwrap();
    let mut launch = launch("full");
    launch.argv = vec![repo.root.join("no-such-adapter").display().to_string()];
    let (tx, _rx) = mpsc::unbounded_channel();
    let err = CliTurn {
        launch: &launch,
        scope: &scope,
        resume: None,
        prompt: "go",
        images: &[],
        cancel: None,
        quota_root: None,
        mcp: None,
        inbox: None,
        background: false,
    }
    .run(tx)
    .await
    .unwrap_err();
    assert!(matches!(err, CliError::Start { .. }), "{err}");
}

#[tokio::test]
async fn a_cli_thread_lists_blocked_during_an_ask_and_resumes_its_session() {
    let repo = repo("thread");
    let store = ThreadStore::new(&repo.root);
    let header = ThreadHeader {
        title: None,
        id: "clithread1".to_string(),
        goal: String::new(),
        provider: "cli:fake".to_string(),
        model: "claude-cli".to_string(),
        effort: None,
        created_ms: 1,
        origin: ThreadOrigin::Root,
        worktree: None,
        archived: false,
        orchestrate: false,
        wake_on_child_done: false,
        prompted_by_call: None,
    };
    store
        .create(
            &header,
            &AgentThread::new(header.id.clone(), "a".to_string(), String::new()),
        )
        .unwrap();
    let probe = Probe {
        store,
        states: CliStates::new(&repo.root),
        id: header.id.clone(),
    };
    probe.states.create(&probe.id, "fake").unwrap();
    // The writer lock is held while the turn runs, as `connor chat` does.
    let lock = probe.store.lock(&probe.id).unwrap();
    let out = turn_with(
        &repo.root,
        "full",
        None,
        Answer::Give(Decision::AllowOnce),
        Some(&probe),
    )
    .await;
    out.end.unwrap();
    assert_eq!(out.listed_at_ask, [ThreadRunStatus::Blocked]);
    let kinds: Vec<CliRunState> = out.states.iter().map(|r| r.state).collect();
    assert_eq!(
        kinds,
        [
            CliRunState::Working,
            CliRunState::Blocked,
            CliRunState::Working,
            CliRunState::Idle
        ]
    );
    assert!(out.states.windows(2).all(|w| w[0].seq < w[1].seq));
    assert_eq!(probe.status(), ThreadRunStatus::Idle);
    drop(lock);

    // A new process (a restart) continues the same agent session from the record.
    let record = probe.states.load(&probe.id).unwrap();
    assert_eq!(record.session_id.as_deref(), Some("fake-session"));
    assert_eq!(record.state, CliRunState::Idle);
    let again = turn(
        &repo.root,
        "full",
        record.session_id.as_deref(),
        Answer::Give(Decision::Deny),
    )
    .await;
    assert_eq!(again.end.unwrap().session_id, "fake-session");
    let said = messages(&again.events);
    assert!(!said.iter().any(|m| m.contains("old history")), "{said:?}");
    assert!(
        said.last().unwrap().ends_with("mode=default loaded"),
        "{said:?}"
    );
}

// ---------------------------------------------------------------- one-shot asks (#671)

#[tokio::test]
async fn a_one_shot_ask_runs_in_an_empty_folder_with_every_permission_refused() {
    let text = CliOneShot::new(launch("json")).ask("go").await.unwrap();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    // The write, the command and the read are all refused.
    assert_eq!(value["denied"], "reject reject reject", "{value}");
    // A scratch folder, removed afterwards: no repo files.
    let cwd = PathBuf::from(value["cwd"].as_str().unwrap());
    assert!(
        cwd.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("connor-one-shot-"),
        "{cwd:?}"
    );
    assert!(!cwd.exists(), "{cwd:?}");

    // The client answers structured asks as an API model does: parsed, keys checked.
    let client = CliOneShot::new(launch("json")).client();
    let ask = |required: &'static str| {
        let client = Arc::clone(&client);
        async move {
            StructuredHelpers::ask_json(&JsonAskInput {
                client: &client,
                model: "",
                system: "s",
                user: "u",
                schema: &serde_json::json!({ "required": [required] }),
                max_tokens: 100,
            })
            .await
        }
    };
    assert_eq!(
        ask("findings").await.unwrap()["findings"],
        serde_json::json!([])
    );
    let err = ask("missing").await.unwrap_err();
    assert!(err.to_string().contains("missing required keys"), "{err}");
}

#[tokio::test]
async fn a_one_shot_ask_that_does_not_end_in_time_is_an_error() {
    let started = std::time::Instant::now();
    let err = CliOneShot::new(launch("hang"))
        .with_timeout(std::time::Duration::from_secs(2))
        .ask("go")
        .await
        .unwrap_err();
    assert!(err.to_string().contains("no answer from cli:fake"), "{err}");
    assert!(started.elapsed() < std::time::Duration::from_secs(30));
}

/// #732: an ACP adapter gets its own provider's key and no other key: not another
/// provider's, not a `keyEnv` key of the providers file, not Connor's token. Runs in a
/// child process, which has the keys in its real environment.
#[test]
fn an_adapter_gets_only_its_own_providers_key() {
    let dir = connor_backend::scope::TestRepo::new("acp-keys-cfg").canonical();
    let providers = serde_json::json!({
        "instances": {
            "work": { "driver": "openrouter-api", "keyEnv": "OPENROUTER_WORK_KEY" }
        }
    });
    TestChild::run(
        &dir,
        (module_path!(), "adapter_keys_inner"),
        &providers,
        &[
            ("ANTHROPIC_API_KEY", "anthropic-k"),
            ("OPENAI_API_KEY", "openai-k"),
            ("OPENROUTER_API_KEY", "openrouter-k"),
            ("OPENROUTER_WORK_KEY", "work-k"),
            ("CONNOR_TOKEN", "token-k"),
        ],
    );
}

#[tokio::test]
async fn adapter_keys_inner() {
    if !TestChild::is_child() {
        return;
    }
    // As the CLI does before any child starts.
    connor_backend::llm::ProviderKeys::protect();
    assert_eq!(std::env::var("OPENROUTER_WORK_KEY").unwrap(), "work-k");
    let repo = repo("keys");
    let said = |out: &Outcome| messages(&out.events).last().cloned().unwrap_or_default();
    let claude = turn(&repo.root, "keys", None, Answer::Drop).await;
    assert!(claude.end.is_ok(), "{:?}", claude.end.err());
    assert_eq!(
        said(&claude),
        "ANTHROPIC_API_KEY=anthropic-k OPENAI_API_KEY=- OPENROUTER_API_KEY=- OPENROUTER_WORK_KEY=- CONNOR_TOKEN=-"
    );
    let mut codex = launch("keys");
    codex.driver = InstanceDriver::CodexCli;
    let codex = turn_on(&repo.root, &codex, None, Answer::Drop, None).await;
    assert_eq!(
        said(&codex),
        "ANTHROPIC_API_KEY=- OPENAI_API_KEY=openai-k OPENROUTER_API_KEY=- OPENROUTER_WORK_KEY=- CONNOR_TOKEN=-"
    );
}
