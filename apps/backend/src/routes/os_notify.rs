//! `connor serve` on macOS with `CONNOR_NOTIFY_OS=on`: a system notification (through
//! `osascript`) when a thread moves to blocked, done or error. The server does not know
//! which thread a browser has open, so this is opt-in.

use std::sync::Arc;
use std::time::Duration;

use super::attention::Watch;
use super::{RouteHelpers, SharedState};
use crate::agent::{ThreadAttention, ThreadRunStatus};
use crate::config::NotifySettings;
use crate::process::{ProcessHelpers, ProcessRequest};

/// Characters of a notification text.
const MAX_TEXT: usize = 160;
/// Time `osascript` gets.
const OSASCRIPT_TIMEOUT: Duration = Duration::from_secs(10);

impl RouteHelpers {
    /// Starts the notifier when the settings ask for it.
    pub(super) fn spawn_os_notify(state: &Arc<SharedState>) {
        let settings = NotifySettings::from_env();
        if !settings.os {
            return;
        }
        let mut watch = Watch::new(Arc::clone(state));
        let root = state.workspace_root.clone();
        tokio::spawn(async move {
            loop {
                let change = watch.next().await;
                if let Some(text) = Self::notice_text(&change, settings) {
                    Self::show_os_notice(&root, text).await;
                }
            }
        });
    }

    /// What a notification says about `change`; `None` when its kind is off or the
    /// thread does not need the user.
    pub(super) fn notice_text(
        change: &ThreadAttention,
        settings: NotifySettings,
    ) -> Option<String> {
        let what = match change.status {
            ThreadRunStatus::Blocked if settings.blocked => "needs your approval",
            ThreadRunStatus::Done if settings.done => "finished",
            ThreadRunStatus::Error if settings.done => "failed",
            _ => return None,
        };
        // A label can come from the model: no control characters, one line, cut.
        let label = change
            .label
            .as_deref()
            .unwrap_or("A thread")
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        Some(format!("{label} {what}").chars().take(MAX_TEXT).collect())
    }

    /// The text goes in as an argument, never inside the script, so it cannot change it.
    async fn show_os_notice(root: &std::path::Path, text: String) {
        let argv: Vec<String> = [
            "osascript",
            "-e",
            "on run argv",
            "-e",
            "display notification (item 1 of argv) with title \"Connor\"",
            "-e",
            "end run",
        ]
        .into_iter()
        .map(str::to_string)
        .chain([text])
        .collect();
        let request = ProcessRequest {
            argv: &argv,
            cwd: root,
            stdin: None,
            env: &[],
            timeout: OSASCRIPT_TIMEOUT,
            max_stream_bytes: 4096,
        };
        if let Err(err) = ProcessHelpers::run(request).await {
            tracing::warn!("cannot show a macOS notification: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(status: ThreadRunStatus, label: Option<&str>) -> ThreadAttention {
        ThreadAttention {
            id: "t".into(),
            status,
            label: label.map(str::to_string),
            parent: None,
            last_ms: 1,
            rate_limit: None,
            stalled_secs: None,
        }
    }

    #[test]
    fn the_text_follows_the_kind_settings_and_is_clean() {
        let all = NotifySettings::parse(None, None);
        let text = |status, label| RouteHelpers::notice_text(&change(status, label), all);
        assert_eq!(
            text(ThreadRunStatus::Blocked, Some("Fix\x1b]9;x\x07 it")).as_deref(),
            Some("Fix ]9;x it needs your approval")
        );
        assert_eq!(
            text(ThreadRunStatus::Error, None).as_deref(),
            Some("A thread failed")
        );
        assert_eq!(text(ThreadRunStatus::Working, None), None);
        assert_eq!(text(ThreadRunStatus::Idle, None), None);
        let blocked_only = NotifySettings::parse(Some("blocked"), None);
        let done = change(ThreadRunStatus::Done, Some("x"));
        assert_eq!(RouteHelpers::notice_text(&done, blocked_only), None);
    }
}
