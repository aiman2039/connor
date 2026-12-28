//! A lead's `wait_threads`: the wait in the call, the saved wait, and the user's Resume.
//! A message of the user ends the wait at once; the threads go on.

use super::*;

/// `wait_threads` looks again at least this often (changes made by other processes).
pub(super) const WAIT_TICK: Duration = Duration::from_secs(5);

impl LeadCall<'_> {
    /// Waits on the host's change signal (and a 5 s tick) until `wait`'s condition holds
    /// for its threads, its deadline passes, or `cancel` fires. No model call is made.
    /// `on_waiting` hears once how many threads it waits on.
    pub async fn wait_on(
        host: &dyn ThreadHost,
        thread_root: &Path,
        wait: &ParkedWait,
        cancel: Option<&RunCancel>,
        on_waiting: &mut (dyn FnMut(usize) + Send),
    ) -> Result<String, String> {
        let mut changes = host.changes();
        changes.borrow_and_update();
        let mut shown = false;
        loop {
            let rows = host.rows()?;
            let watched: Vec<&ThreadSummary> = rows
                .iter()
                .filter(|r| wait.ids.contains(&r.header.id))
                .collect();
            let settled = watched
                .iter()
                .filter(|r| r.status != ThreadRunStatus::Working)
                .count();
            let holds = if wait.all {
                settled == watched.len()
            } else {
                settled > 0
            };
            let now = now_ms();
            if holds || now >= wait.deadline_ms {
                let head = if holds {
                    format!(
                        "wait ended after {} s",
                        now.saturating_sub(wait.started_ms) / 1000
                    )
                } else {
                    format!("timed out after {} s", wait.timeout_secs)
                };
                return Ok(Self::wait_report(host, thread_root, &watched, &head));
            }
            if !shown {
                on_waiting(watched.len() - settled);
                shown = true;
            }
            let pause = WAIT_TICK.min(Duration::from_millis(wait.deadline_ms - now));
            let signal = async {
                // A closed signal cannot wake the wait; the tick still bounds it.
                if let Ok(Err(_)) = tokio::time::timeout(pause, changes.changed()).await {
                    tokio::time::sleep(pause).await;
                }
            };
            if RunCancel::race(cancel, signal).await.is_none() {
                return Err(format!("not finished: {CANCELLED}"));
            }
        }
    }

    /// The result of a wait that ended for the reason `head`: where each thread stands.
    fn wait_report(
        host: &dyn ThreadHost,
        thread_root: &Path,
        watched: &[&ThreadSummary],
        head: &str,
    ) -> String {
        let store = ThreadStore::for_thread_root(thread_root);
        let settled = watched
            .iter()
            .filter(|r| r.status != ThreadRunStatus::Working)
            .count();
        let lines: Vec<String> = watched
            .iter()
            .map(|row| ThreadTools::line(&store, host, row))
            .collect();
        format!(
            "{head}; {settled} of {} stopped working.\n{}\nA blocked thread waits for the user (Fleet, notifications); you cannot answer it.",
            watched.len(),
            lines.join("\n")
        )
    }
}

impl AgentRunner<'_> {
    /// Checks the call, saves the wait in the lead (`parked_wait`, so a restart resumes
    /// it), waits, and clears it.
    pub(super) async fn wait_threads(
        &self,
        thread: &mut AgentThread,
        call: &ToolCall,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<String, String> {
        let Some(wait) = self.lead_call(thread, call)?.new_wait()? else {
            return Ok(NOTHING_TO_WAIT.to_string());
        };
        thread.parked_wait = Some(wait);
        self.checkpoint(thread);
        let result = self.wait_parked(thread, on_event).await;
        thread.parked_wait = None;
        result
    }

    /// Waits on the saved wait of the lead ([`LeadCall::wait_on`]).
    async fn wait_parked(
        &self,
        thread: &AgentThread,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<String, String> {
        let Some(host) = self.threads else {
            return Err("thread tools run only in `connor tui`".to_string());
        };
        LeadCall::lead_header(self.workspace_root, &thread.id)?;
        let Some(wait) = thread.parked_wait.clone() else {
            return Err("no wait is saved".to_string());
        };
        // The status line of the frontends; the result ends it.
        let mut on_waiting = |threads: usize| {
            on_event(AgentEvent::ThreadsWaiting {
                tool_call_id: wait.call_id.clone(),
                threads,
            });
        };
        let settled = LeadCall::wait_on(
            host,
            self.workspace_root,
            &wait,
            thread.cancel.as_ref(),
            &mut on_waiting,
        );
        let message = async {
            match self.saver {
                Some(saver) => saver.message_waits(thread).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            result = settled => result,
            () = message => {
                let rows = host.rows()?;
                let watched: Vec<&ThreadSummary> = rows
                    .iter()
                    .filter(|r| wait.ids.contains(&r.header.id))
                    .collect();
                let head = "wait ended: the user sent a message, which follows; your threads go on";
                Ok(LeadCall::wait_report(host, self.workspace_root, &watched, head))
            }
        }
    }

    /// The saved wait of a lead whose run stopped inside `wait_threads` (a restart): the
    /// last message is the model's and has that call, with no result. `None` otherwise.
    pub fn parked_wait_of(thread: &AgentThread) -> Option<&ParkedWait> {
        let wait = thread.parked_wait.as_ref()?;
        if thread.pending.is_some() {
            return None;
        }
        let last = thread
            .messages
            .last()
            .filter(|m| m.role == Role::Assistant)?;
        last.content
            .iter()
            .any(|b| matches!(b, ContentBlock::ToolUse { id, .. } if *id == wait.call_id))
            .then_some(wait)
    }

    /// The user's Resume of a lead's `wait_threads` call that a restart
    /// interrupted (#657): waits again on the same threads until the saved deadline, then
    /// the model goes on. Never started without the user.
    /// The other calls of that step get the "interrupted" result: none runs again, so no
    /// spawn is repeated. A thread with no open wait is refused.
    pub async fn resume_wait(
        &self,
        thread: &mut AgentThread,
        on_event: &mut (dyn FnMut(AgentEvent) + Send),
    ) -> Result<RunEnd, AgentError> {
        let Some(wait) = Self::parked_wait_of(thread).cloned() else {
            thread.parked_wait = None;
            return Err(AgentError::NothingParked);
        };
        // The interrupted run ends in the transition log; its open calls stay open.
        if matches!(
            thread.run.phase(),
            RunPhase::CallingModel | RunPhase::RunningTools
        ) {
            thread.run.apply(RunEvent::Interrupted)?;
        }
        thread.rate_limit = None;
        thread.run.start(false);
        Self::step(thread, RunEvent::ResumeWait, on_event)?;
        let calls: Vec<ToolCall> = thread.messages.last().map_or_default(|m| {
            m.content
                .iter()
                .filter_map(|b| match b {
                    ContentBlock::ToolUse { id, name, input } => Some(ToolCall {
                        id: id.clone(),
                        name: name.clone(),
                        input: input.clone(),
                    }),
                    _ => None,
                })
                .collect()
        });
        let mut results = Vec::new();
        for call in &calls {
            let outcome = if call.id == wait.call_id {
                let outcome = self.wait_parked(thread, on_event).await;
                thread.parked_wait = None;
                match outcome {
                    Ok(text) => (text, false),
                    Err(text) => (text, true),
                }
            } else {
                (crate::agent::thread::INTERRUPTED.to_string(), true)
            };
            results.push(Self::finish_call(call, outcome, on_event));
        }
        if thread.cancel_requested() {
            thread.push_user_blocks(results);
            return Self::end_cancelled(thread, on_event);
        }
        Self::step(thread, RunEvent::Results, on_event)?;
        thread.push_user_blocks(results);
        let mcp = self.mcp(thread, on_event).await;
        self.drive(thread, &mcp, on_event).await
    }
}
