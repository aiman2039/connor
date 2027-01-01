//! The open thread's message queue (#781). The queue lives in the thread store
//! (`ThreadQueue`, `<id>.queue.json` beside the thread log), so a lead and
//! `connor tui` see the same list; the TUI shows a copy that it reads
//! again after each change.

use connor_backend::agent::{QueuedFrom, QueuedMessage};

/// How a run ended, for the queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunOutcome {
    /// Finished, or stopped at the step limit: the first queued message starts.
    Ended,
    /// Waits for a permission decision; the queue waits too.
    Paused,
    /// The user cancelled: the queue is kept for the user.
    Stopped,
    /// A hook blocked the message: the first queued message starts.
    Blocked,
    /// The run failed (a bad key, no network): the next message would fail too, so the
    /// queue is kept for the user.
    Failed,
}

impl RunOutcome {
    /// True when the first queued message starts after this run.
    pub fn drains(self) -> bool {
        matches!(self, Self::Ended | Self::Blocked)
    }
}

pub struct QueueLines;

impl QueueLines {
    /// One queued message as a line: who queued it (when not the user) and its first line.
    pub fn line(item: &QueuedMessage) -> String {
        let first = item.text.lines().next().unwrap_or("");
        match (item.from, item.lead.as_deref()) {
            (QueuedFrom::Lead, Some(lead)) => format!("lead {lead}: {first}"),
            (QueuedFrom::Lead, None) => format!("lead: {first}"),
            (QueuedFrom::Cli, _) => format!("cli: {first}"),
            (QueuedFrom::Wake, _) => {
                let ended = item.text.lines().filter(|l| l.starts_with("- ")).count();
                format!("wake: {ended} thread(s) ended")
            }
            (QueuedFrom::Later, _) => format!("after the run: {first}"),
            (QueuedFrom::User, _) => first.to_string(),
        }
    }

    /// `/queue`: the numbered list. `steers`: a run takes the user's messages after its step.
    pub fn list(items: &[QueuedMessage], steers: bool) -> String {
        if items.is_empty() {
            return "nothing is queued".to_string();
        }
        let when = if steers {
            "a run reads your messages after its step; the others start when it ends"
        } else {
            "the first starts when a run ends"
        };
        let mut out = format!("queued ({}; {when}):", items.len());
        for (n, item) in items.iter().enumerate() {
            out.push_str(&format!("\n{}. {}", n + 1, Self::line(item)));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(text: &str, from: QueuedFrom, lead: Option<&str>) -> QueuedMessage {
        QueuedMessage {
            id: 0,
            text: text.to_string(),
            from,
            lead: lead.map(str::to_string),
            call: None,
            queued_ms: 0,
        }
    }

    #[test]
    fn lines_name_who_queued_and_the_list_is_numbered() {
        assert_eq!(QueueLines::list(&[], true), "nothing is queued");
        let items = [
            item("run tests\nthen more", QueuedFrom::User, None),
            item("use the new API", QueuedFrom::Lead, Some("lead-1")),
            item("ping", QueuedFrom::Cli, None),
            item(
                "[wake]\n- thread `a`: done\n- thread `b`: stopped",
                QueuedFrom::Wake,
                None,
            ),
        ];
        assert_eq!(
            QueueLines::list(&items, false),
            "queued (4; the first starts when a run ends):\n1. run tests\n2. lead lead-1: use the new API\n3. cli: ping\n4. wake: 2 thread(s) ended"
        );
    }
}
