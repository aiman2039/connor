//! The lead tools on a CLI lead (#783): a root thread with `orchestrate` on a CLI instance
//! gets `spawn_thread`, `list_threads`, `read_thread`, `wait_threads`, `prompt_thread`,
//! `thread_options` and `stop_thread` (#779, through the host's `cancel`) from its turn's
//! MCP server, beside `delegate`.
//!
//! - One implementation with API leads ([`LeadCall`]): the same checks, limits (5 working
//!   children, 10 `spawn_thread` + `prompt_thread` calls per turn, depth 1, no overlap),
//!   the cost cap and the CLI run cap (`threads.cliRuns`: each run of a child on a CLI
//!   instance counts, since such a child reports no tokens).
//! - There is no approve, deny or grant tool: a child's requests go to the user (Fleet).
//! - `wait_threads` waits in the MCP call; a stopped turn or a cancelled call ends it.
//!   The threads it waits on are kept in `<id>.lead_wait.json`: a restart loses the call
//!   with the adapter process, nothing runs by itself, and the lead's next turn starts
//!   with a note that the wait was interrupted.

use rmcp::model::Tool;
use serde_json::Value;

use super::{DelegateReply, TurnDelegates};
use crate::agent::{CliStates, LeadCall, NOTHING_TO_WAIT};

/// The lead tools as MCP tools.
pub(super) fn tools() -> Vec<Tool> {
    LeadCall::specs()
        .into_iter()
        .map(|spec| {
            let schema = match spec.input_schema {
                Value::Object(map) => map,
                _ => serde_json::Map::new(),
            };
            Tool::new(spec.name, spec.description, schema)
        })
        .collect()
}

/// The note for the first prompt after a restart cut the lead's `wait_threads` call
/// short; the record is cleared. `None` when no wait was cut.
pub(super) fn wait_note(main_root: &std::path::Path, lead: &str) -> Option<String> {
    let states = CliStates::new(main_root);
    let threads = states.lead_wait(lead);
    if threads.is_empty() {
        return None;
    }
    if let Err(err) = states.set_lead_wait(lead, &[]) {
        tracing::warn!("cannot clear the wait of {lead}: {err}");
    }
    Some(format!(
        "[wait_threads] A restart stopped your `wait_threads` call on {}; no result came back and nothing ran by itself. Call `list_threads` to see where your threads stand.",
        threads
            .iter()
            .map(|t| format!("`{t}`"))
            .collect::<Vec<_>>()
            .join(", ")
    ))
}

impl TurnDelegates {
    /// One lead tool call of this turn. `stopped` ends a wait early (the agent cancelled
    /// the call).
    pub(super) async fn lead_tool(
        &self,
        name: &str,
        input: &Value,
        stopped: impl Future<Output = ()>,
    ) -> DelegateReply {
        let call_id = format!("mcp-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let earlier_starts = {
            let mut calls = self.calls();
            let earlier = calls.lead_starts;
            if matches!(name, "spawn_thread" | "prompt_thread") {
                calls.lead_starts += 1;
            }
            earlier
        };
        let lead = LeadCall {
            host: &*self.host,
            thread_root: &self.thread_root,
            lead_id: &self.parent_id,
            scope: &self.parent_scope,
            // In plan mode the CLI gate refuses the lead tools before they get here.
            plan: false,
            name,
            call_id: &call_id,
            input,
            earlier_starts,
        };
        let result = if name == "wait_threads" {
            self.lead_wait(&lead, stopped).await
        } else {
            lead.run().await
        };
        match result {
            Ok(text) => DelegateReply {
                text,
                is_error: false,
            },
            Err(text) => DelegateReply::error(text),
        }
    }

    /// `wait_threads`: kept on disk while it waits, so the next turn after a restart can
    /// say it was interrupted.
    async fn lead_wait(
        &self,
        lead: &LeadCall<'_>,
        stopped: impl Future<Output = ()>,
    ) -> Result<String, String> {
        let Some(wait) = lead.new_wait()? else {
            return Ok(NOTHING_TO_WAIT.to_string());
        };
        let states = self.states();
        if let Err(err) = states.set_lead_wait(&self.parent_id, &wait.ids) {
            tracing::warn!("cannot save the wait of {}: {err}", self.parent_id);
        }
        let mut quiet = |_| {};
        let waiting = LeadCall::wait_on(
            &*self.host,
            &self.thread_root,
            &wait,
            Some(&self.cancel),
            &mut quiet,
        );
        let result = tokio::select! {
            result = waiting => result,
            () = stopped => Err("not finished: the call was cancelled".to_string()),
        };
        if let Err(err) = states.set_lead_wait(&self.parent_id, &[]) {
            tracing::warn!("cannot clear the wait of {}: {err}", self.parent_id);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use serde_json::json;

    use super::super::tests::{FakeHost, repo, turn};
    use super::*;
    use crate::agent::{ThreadHeader, ThreadRunStatus, ThreadStore};

    /// Makes the saved thread `p` a lead.
    fn make_lead(root: &std::path::Path) {
        let store = ThreadStore::new(root);
        let header = store.header("p").unwrap();
        store
            .set_header(&ThreadHeader {
                orchestrate: true,
                ..header
            })
            .unwrap();
    }

    async fn call(turn: &TurnDelegates, name: &str, input: Value) -> DelegateReply {
        turn.lead_tool(name, &input, std::future::pending()).await
    }

    fn spawn(component: &str) -> Value {
        json!({ "component": component, "goal": "g", "prompt": "do it" })
    }

    #[tokio::test]
    async fn a_cli_lead_gets_the_lead_tools_and_no_approval_tool() {
        let names: Vec<String> = tools().iter().map(|t| t.name.to_string()).collect();
        let api: Vec<String> = LeadCall::specs().into_iter().map(|s| s.name).collect();
        assert_eq!(names, api, "the API lead's tools");
        for name in [
            "spawn_thread",
            "list_threads",
            "read_thread",
            "wait_threads",
            "prompt_thread",
            "thread_options",
            "stop_thread",
        ] {
            assert!(names.iter().any(|n| n == name), "{name}: {names:?}");
        }
        assert!(
            !names
                .iter()
                .any(|n| n.contains("approve") || n.contains("deny") || n.contains("grant"))
        );
        // A thread without `orchestrate` is no lead, even when a tool is called.
        let repo = repo(0);
        let host = FakeHost::new(&repo, false);
        let not_lead = turn(&repo, Arc::clone(&host), super::super::DELEGATE_WAIT);
        let reply = call(&not_lead, "spawn_thread", spawn("a/b")).await;
        assert!(reply.text.contains("not a lead"), "{reply:?}");
        assert!(host.spawned().is_empty());
    }

    #[tokio::test]
    async fn a_cli_lead_spawns_cli_children_up_to_the_users_run_cap() {
        let repo = repo(0);
        make_lead(&repo);
        let host = FakeHost::new(&repo, false);
        let lead = turn(&repo, Arc::clone(&host), super::super::DELEGATE_WAIT);
        let first = call(&lead, "spawn_thread", spawn("a/b")).await;
        assert!(!first.is_error, "{first:?}");
        let child = host.spawned()[0].clone();
        let header = ThreadStore::new(&repo).header(&child).unwrap();
        assert_eq!(header.provider, "cli:fake", "the lead's CLI instance");
        let states = CliStates::new(&repo);
        assert_eq!(states.cli_runs("p"), 1);
        let options = call(&lead, "thread_options", json!({})).await;
        assert!(
            options.text.contains("1 of the user's 10 CLI runs used"),
            "{options:?}"
        );
        // A prompt queued on the working child (#781) counts when it is queued.
        let queued = call(
            &lead,
            "prompt_thread",
            json!({ "id": child, "prompt": "next" }),
        )
        .await;
        assert!(
            !queued.is_error && queued.text.contains("queued"),
            "{queued:?}"
        );
        assert_eq!(states.cli_runs("p"), 2);
        // The default cap is 10 runs (spawns and prompts together).
        for _ in 2..10 {
            states.take_cli_run("p", 10).unwrap();
        }
        let refused = call(&lead, "spawn_thread", spawn("a/c")).await;
        assert!(
            refused.is_error && refused.text.contains("CLI run cap reached"),
            "{refused:?}"
        );
        host.finish(&child, ThreadRunStatus::Done, "done");
        let prompt = call(
            &lead,
            "prompt_thread",
            json!({ "id": child, "prompt": "more" }),
        )
        .await;
        assert!(prompt.text.contains("CLI run cap reached"), "{prompt:?}");
        assert_eq!(host.spawned().len(), 1);
        assert_eq!(states.cli_runs("p"), 10);
    }

    #[tokio::test]
    async fn a_cli_lead_stops_its_own_working_child_and_nothing_else() {
        let repo = repo(0);
        make_lead(&repo);
        let host = FakeHost::new(&repo, false);
        let lead = turn(&repo, Arc::clone(&host), super::super::DELEGATE_WAIT);
        assert!(!call(&lead, "spawn_thread", spawn("a/b")).await.is_error);
        let child = host.spawned()[0].clone();
        let stopped = call(
            &lead,
            "stop_thread",
            json!({ "id": child, "reason": "not needed" }),
        )
        .await;
        assert!(
            !stopped.is_error
                && stopped
                    .text
                    .starts_with(&format!("stopped thread `{child}`")),
            "{stopped:?}"
        );
        let listed = call(&lead, "list_threads", json!({})).await;
        assert!(
            listed.text.contains("stopped by lead: not needed"),
            "{listed:?}"
        );
        let other = call(&lead, "stop_thread", json!({ "id": "p" })).await;
        assert!(
            other.is_error && other.text.contains("not a thread you started"),
            "{other:?}"
        );
    }

    #[tokio::test]
    async fn the_turn_limit_and_the_depth_limit_hold_on_a_cli_lead() {
        let repo = repo(0);
        make_lead(&repo);
        let host = FakeHost::new(&repo, true);
        let lead = turn(&repo, Arc::clone(&host), super::super::DELEGATE_WAIT);
        lead.calls().lead_starts = 10;
        let reply = call(&lead, "spawn_thread", spawn("a/b")).await;
        assert!(reply.text.contains("thread limit reached"), "{reply:?}");
        // A child of a lead is never a lead.
        let deep = repo_with_child_lead();
        let host = FakeHost::new(&deep, true);
        let child = turn(&deep, host, super::super::DELEGATE_WAIT);
        let reply = call(&child, "list_threads", json!({})).await;
        assert!(reply.text.contains("depth limit (1)"), "{reply:?}");
    }

    /// `p` is delegated under a root and has `orchestrate` set by hand.
    fn repo_with_child_lead() -> crate::scope::TestRepo {
        let repo = repo(1);
        make_lead(&repo);
        repo
    }

    #[tokio::test]
    async fn a_cli_leads_wait_ends_on_a_blocked_child_and_a_restart_leaves_only_a_note() {
        let repo = repo(0);
        make_lead(&repo);
        let host = FakeHost::new(&repo, false);
        let lead = turn(&repo, Arc::clone(&host), super::super::DELEGATE_WAIT);
        assert!(!call(&lead, "spawn_thread", spawn("a/b")).await.is_error);
        let child = host.spawned()[0].clone();
        let waiting = tokio::spawn({
            let lead = Arc::clone(&lead);
            async move { call(&lead, "wait_threads", json!({ "timeout_secs": 60 })).await }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(CliStates::new(&repo).lead_wait("p"), vec![child.clone()]);
        // A child that asks the user ends the wait; the lead cannot answer it.
        host.states
            .lock()
            .unwrap()
            .insert(child.clone(), ThreadRunStatus::Blocked);
        host.signal.send_modify(|v| *v += 1);
        let reply = waiting.await.unwrap();
        assert!(!reply.is_error, "{reply:?}");
        assert!(reply.text.contains("blocked"), "{reply:?}");
        assert!(reply.text.contains("you cannot answer it"), "{reply:?}");
        assert!(CliStates::new(&repo).lead_wait("p").is_empty());
        // A stopped turn ends a wait at once.
        host.states
            .lock()
            .unwrap()
            .insert(child.clone(), ThreadRunStatus::Working);
        let waiting = tokio::spawn({
            let lead = Arc::clone(&lead);
            async move { call(&lead, "wait_threads", json!({})).await }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        lead.cancel.cancel();
        assert!(waiting.await.unwrap().is_error);
        // After a restart: the next turn hears it once; nothing else ran.
        CliStates::new(&repo)
            .set_lead_wait("p", std::slice::from_ref(&child))
            .unwrap();
        let note = TurnDelegates::interrupted_note(&repo, "p").unwrap();
        assert!(
            note.contains("A restart stopped your `wait_threads` call"),
            "{note}"
        );
        assert_eq!(TurnDelegates::interrupted_note(&repo, "p"), None);
        assert_eq!(host.spawned().len(), 1);
    }
}
