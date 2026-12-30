use super::*;
use connor_backend::agent::Approval;
use connor_backend::llm::Message;
use serde_json::json;

fn tool_at(t: &Transcript, i: usize) -> &ToolEntry {
    match t.entries.get(i) {
        Some(Entry::Tool(tool)) => tool,
        other => unreachable!("tool entry expected, got {other:?}"),
    }
}

fn tool_call(id: &str) -> AgentEvent {
    AgentEvent::ToolCall {
        id: id.into(),
        name: "write_file".into(),
        input: json!({ "path": "b/x.txt" }),
    }
}

#[test]
fn a_lead_wait_is_one_live_status_line_until_its_result() {
    let mut t = Transcript::default();
    t.apply(&tool_call("w1"));
    t.apply(&tool_call("r1"));
    let entries = t.entries.len();
    t.apply(&AgentEvent::ThreadsWaiting {
        tool_call_id: "w1".into(),
        threads: 3,
    });
    assert_eq!(t.live.child.as_deref(), Some("waiting on 3 threads"));
    assert_eq!(t.entries.len(), entries);
    // Another call's result keeps the line; the wait's result ends it.
    let result = |id: &str| AgentEvent::ToolResult {
        id: id.into(),
        content: "ok".into(),
        is_error: false,
    };
    t.apply(&result("r1"));
    assert_eq!(t.live.child.as_deref(), Some("waiting on 3 threads"));
    t.apply(&result("w1"));
    assert_eq!(t.live.child, None);
    t.apply(&AgentEvent::ThreadsWaiting {
        tool_call_id: "w2".into(),
        threads: 1,
    });
    assert_eq!(t.live.child.as_deref(), Some("waiting on 1 thread"));
}

#[test]
fn events_update_tool_status_and_tokens() {
    let mut t = Transcript::default();
    t.apply(&AgentEvent::Message { text: "hi".into() });
    t.apply(&tool_call("c1"));
    t.apply(&AgentEvent::PermissionRequest {
        tool_call_id: "c1".into(),
        approval: Approval::Command {
            argv: vec!["ls".into()],
        },
        child_thread: None,
    });
    let tool = tool_at(&t, 1);
    assert_eq!(tool.status, ToolStatus::Waiting);
    t.decided(Decision::Deny);
    assert_eq!(t.tool_mut("c1").unwrap().status, ToolStatus::Waiting);
    t.decided(Decision::AllowOnce);
    assert_eq!(t.tool_mut("c1").unwrap().status, ToolStatus::Running);
    t.apply(&AgentEvent::ToolResult {
        id: "c1".into(),
        content: "denied".into(),
        is_error: true,
    });
    t.apply(&AgentEvent::Usage {
        usage: Usage {
            input_tokens: 10,
            output_tokens: 2,
            ..Usage::default()
        },
        millis: 500,
    });
    t.apply(&AgentEvent::Usage {
        usage: Usage {
            input_tokens: 5,
            ..Usage::default()
        },
        millis: 500,
    });
    t.apply(&AgentEvent::Context {
        items: Vec::new(),
        total_tokens: 99,
    });
    t.apply(&AgentEvent::StepLimit { steps: 3 });

    // A streamed reply is shown as it grows and is replaced by the full message.
    let entries = t.entries.len();
    t.apply(&AgentEvent::ReasoningDelta {
        text: "think".into(),
    });
    t.apply(&AgentEvent::MessageDelta { text: "He".into() });
    t.apply(&AgentEvent::MessageDelta { text: "llo".into() });
    assert_eq!(t.live.text, "Hello");
    assert_eq!(t.live.reasoning, "think");
    assert_eq!(t.entries.len(), entries);
    t.apply(&AgentEvent::StreamReset);
    assert_eq!(t.live, LiveReply::default());
    t.apply(&AgentEvent::MessageDelta {
        text: "Hello".into(),
    });
    t.apply(&AgentEvent::Message {
        text: "Hello".into(),
    });
    assert_eq!(t.live, LiveReply::default());
    assert_eq!(t.entries.last(), Some(&Entry::Assistant("Hello".into())));

    // A delegated child's progress is one live status line, not an entry.
    let entries = t.entries.len();
    let progress = |steps: usize, tool: Option<&str>| AgentEvent::DelegateProgress {
        tool_call_id: "d1".into(),
        child_thread: "c9".into(),
        component: "a/c".into(),
        progress: connor_backend::agent::ChildProgress {
            steps,
            phase: connor_backend::agent::RunPhase::RunningTools,
            tool: tool.map(str::to_string),
            todos_done: 1,
            todos_total: 3,
        },
    };
    t.apply(&progress(1, None));
    t.apply(&progress(2, Some("read_file")));
    assert_eq!(
        t.live.child.as_deref(),
        Some("delegated `a/c` (thread c9): step 2 · read_file · todo 1/3")
    );
    assert_eq!(t.entries.len(), entries);
    t.apply(&AgentEvent::Delegated {
        tool_call_id: "d1".into(),
        child_thread: "c9".into(),
        component: "a/c".into(),
        status: connor_backend::agent::DelegationStatus::Done,
    });
    assert_eq!(t.live.child, None);
    assert_eq!(t.entries.len(), entries + 1);

    let tool = tool_at(&t, 1);
    assert_eq!(
        (tool.status, tool.result.as_deref()),
        (ToolStatus::Failed, Some("denied"))
    );
    assert_eq!(t.tokens.usage.input_tokens, 15);
    // The last call's tokens, as `/status` counts them; not the context receipt.
    assert_eq!(t.tokens.context, 5);
    // 2 output tokens in two calls of 0.5 s.
    assert_eq!(t.tokens.speed.per_second(), Some(2.0));
    assert!(matches!(&t.entries[2], Entry::Notice(n) if n.contains("after 3 model calls")));
}

#[test]
fn cached_tokens_count_once_in_the_context() {
    for (provider, context) in [
        (Some(Provider::OpenRouter), 120),
        (Some(Provider::OpenAi), 120),
        (Some(Provider::Anthropic), 200),
    ] {
        let mut t = Transcript {
            provider,
            ..Transcript::default()
        };
        t.apply(&AgentEvent::Usage {
            usage: Usage {
                input_tokens: 100,
                output_tokens: 20,
                cache_read_tokens: 80,
                cache_write_tokens: 0,
            },
            millis: 500,
        });
        assert_eq!(t.tokens.context, context, "{provider:?}");
    }
}

#[test]
fn saved_history_pairs_calls_with_results() {
    let msg = |role, content| Message {
        role,
        content,
        raw: None,
    };
    let messages = [
        msg(
            Role::User,
            vec![ContentBlock::Text {
                text: "do it".into(),
            }],
        ),
        msg(
            Role::Assistant,
            vec![ContentBlock::ToolUse {
                id: "1".into(),
                name: "read_file".into(),
                input: json!({}),
            }],
        ),
        msg(
            Role::User,
            vec![ContentBlock::ToolResult {
                tool_use_id: "1".into(),
                content: "body".into(),
                is_error: false,
            }],
        ),
        msg(
            Role::Assistant,
            vec![ContentBlock::Text {
                text: "done".into(),
            }],
        ),
    ];
    let mut thread = AgentThread::new("t".into(), ".".into(), String::new());
    thread.messages = messages.to_vec();
    let t = Transcript::from_thread(&thread);
    assert_eq!(t.entries.len(), 3);
    assert_eq!(t.entries[0], Entry::User("do it".into()));
    assert_eq!(t.entries[2], Entry::Assistant("done".into()));
    let tool = tool_at(&t, 1);
    assert_eq!(tool.status, ToolStatus::Ok);
}
