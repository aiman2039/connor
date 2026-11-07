//! The message queued during a run: at most one, sent when the run ends.

/// How a run ended, for the queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunOutcome {
    /// Finished, or stopped at the step limit.
    Ended,
    /// Waits for a permission decision; the run goes on after it.
    Paused,
    /// Cancelled, blocked by a hook, or failed.
    Stopped,
}

/// What to do with the queued text after a run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueueStep {
    /// Nothing queued, or keep it for later.
    Wait,
    /// Send it now.
    Send(String),
    /// Put it back in the input.
    Restore(String),
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct MessageQueue {
    text: Option<String>,
    /// Messages joined into `text`.
    count: usize,
}

impl MessageQueue {
    pub fn text(&self) -> Option<&str> {
        self.text.as_deref()
    }

    pub fn count(&self) -> usize {
        self.count
    }

    /// Queues `text`; a second message is added after the first with a blank line.
    pub fn push(&mut self, text: &str) {
        self.text = Some(match self.text.take() {
            Some(first) => format!("{first}\n\n{text}"),
            None => text.to_string(),
        });
        self.count += 1;
    }

    pub fn clear(&mut self) -> Option<String> {
        self.count = 0;
        self.text.take()
    }

    pub fn after_run(&mut self, outcome: RunOutcome) -> QueueStep {
        if self.text.is_none() {
            return QueueStep::Wait;
        }
        match outcome {
            RunOutcome::Paused => QueueStep::Wait,
            RunOutcome::Ended => self.clear().map_or(QueueStep::Wait, QueueStep::Send),
            RunOutcome::Stopped => self.clear().map_or(QueueStep::Wait, QueueStep::Restore),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_waits_on_a_pause_and_sends_when_the_run_ends() {
        let mut q = MessageQueue::default();
        assert_eq!(q.after_run(RunOutcome::Ended), QueueStep::Wait);
        q.push("one");
        q.push("two");
        assert_eq!((q.text(), q.count()), (Some("one\n\ntwo"), 2));
        assert_eq!(q.after_run(RunOutcome::Paused), QueueStep::Wait);
        assert_eq!(
            q.after_run(RunOutcome::Ended),
            QueueStep::Send("one\n\ntwo".into())
        );
        assert_eq!(q, MessageQueue::default());
    }

    #[test]
    fn a_stopped_run_gives_the_text_back_and_clear_drops_it() {
        let mut q = MessageQueue::default();
        q.push("x");
        assert_eq!(
            q.after_run(RunOutcome::Stopped),
            QueueStep::Restore("x".into())
        );
        q.push("y");
        assert_eq!(q.clear().as_deref(), Some("y"));
        assert_eq!(q.after_run(RunOutcome::Ended), QueueStep::Wait);
    }
}
