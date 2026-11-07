//! Everything the screen shows. Changed only by the controller; read by `render`.

use connor_backend::agent::{Approval, PromptPreview};

use super::editor::Editor;
use super::keys::{Focus, KeyContext};
use super::transcript::Transcript;
use super::tree::TreeRow;

/// The open thread, for the footer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// `provider model`.
    pub model: String,
    pub scope: String,
    pub branch: Option<String>,
    pub thread_id: Option<String>,
    pub running: bool,
    /// Cancel was asked; the run stops after its current step.
    pub cancelling: bool,
}

/// The context view: lines built from [`AgentRunner::preview`](connor_backend::agent::AgentRunner::preview).
#[derive(Debug, Default)]
pub struct ContextView {
    pub lines: Vec<String>,
    pub scroll: usize,
}

impl ContextView {
    /// Parts of the system prompt with tokens, prompt wraps, `user_prompt_submit`
    /// hooks, and the summary.
    pub fn build(preview: &PromptPreview, summary: Option<&str>) -> Self {
        let mut lines = vec![format!("System prompt ~{} tokens", preview.total_tokens)];
        for item in &preview.items {
            let kind = if item.rule { " (rule)" } else { "" };
            lines.push(format!("  {:>7}  {}{kind}", item.tokens, item.source));
        }
        lines.push(String::new());
        if preview.wraps.is_empty() {
            lines.push("Prompt wraps: none".to_string());
        } else {
            lines.push("Prompt wraps (root first):".to_string());
        }
        for wrap in &preview.wraps {
            let folder = if wrap.folder.is_empty() {
                "."
            } else {
                wrap.folder.as_str()
            };
            lines.push(format!("  {folder}"));
            let p = &wrap.prompt;
            for (name, text) in [
                ("system prefix", &p.system_prefix),
                ("system suffix", &p.system_suffix),
                ("user prefix", &p.user_prefix),
                ("user suffix", &p.user_suffix),
            ] {
                if !text.is_empty() {
                    lines.push(format!("    {name}: {}", text.replace('\n', " ⏎ ")));
                }
            }
        }
        lines.push(String::new());
        if preview.prompt_hooks.is_empty() {
            lines.push("Prompt hooks: none".to_string());
        } else {
            lines.push("Prompt hooks (run on send):".to_string());
            lines.extend(preview.prompt_hooks.iter().map(|h| format!("  {h}")));
        }
        lines.push(String::new());
        match summary {
            Some(summary) => {
                lines.push("Summary:".to_string());
                lines.extend(summary.lines().map(|l| format!("  {l}")));
            }
            None => lines.push("Summary: none".to_string()),
        }
        Self { lines, scroll: 0 }
    }
}

#[derive(Debug, Default)]
pub struct App {
    pub focus: Focus,
    pub threads: Vec<TreeRow>,
    /// Row under the cursor in the thread list.
    pub thread_cursor: usize,
    pub transcript: Transcript,
    pub input: Editor,
    /// Open permission prompt.
    pub modal: Option<Approval>,
    pub context: Option<ContextView>,
    pub status: Status,
}

impl App {
    pub fn key_context(&self) -> KeyContext {
        KeyContext {
            focus: self.focus,
            modal: self.modal.is_some(),
            overlay: self.context.is_some(),
            running: self.status.running,
        }
    }

    /// Replaces the thread list and keeps the cursor on `current` when it is listed.
    pub fn set_threads(&mut self, rows: Vec<TreeRow>, current: Option<&str>) {
        self.thread_cursor = current
            .and_then(|id| rows.iter().position(|r| r.id == id))
            .unwrap_or_else(|| self.thread_cursor.min(rows.len().saturating_sub(1)));
        self.threads = rows;
    }

    pub fn selected_thread(&self) -> Option<&str> {
        self.threads.get(self.thread_cursor).map(|r| r.id.as_str())
    }

    /// Up/Down/PageUp/PageDown in the focused pane or the open overlay.
    pub fn move_cursor(&mut self, delta: isize) {
        if let Some(view) = &mut self.context {
            view.scroll = view.scroll.saturating_add_signed(delta);
            view.scroll = view.scroll.min(view.lines.len().saturating_sub(1));
            return;
        }
        match self.focus {
            Focus::Threads => {
                let last = self.threads.len().saturating_sub(1);
                self.thread_cursor = self.thread_cursor.saturating_add_signed(delta).min(last);
            }
            Focus::Transcript if delta.unsigned_abs() == 1 => {
                if delta < 0 {
                    self.transcript.select_prev();
                } else {
                    self.transcript.select_next();
                }
            }
            Focus::Transcript | Focus::Input => {
                // Page keys scroll the transcript by lines (positive = older).
                self.transcript.selected = None;
                self.transcript.scroll = self.transcript.scroll.saturating_add_signed(-delta);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use connor_backend::agent::{ContextItem, WrapSource};
    use connor_backend::scope::PromptWrap;

    #[test]
    fn context_view_lists_parts_wraps_and_summary() {
        let preview = PromptPreview {
            user_message: String::new(),
            system: String::new(),
            items: vec![
                ContextItem {
                    source: "instructions".into(),
                    tokens: 900,
                    rule: false,
                },
                ContextItem {
                    source: "apps/cli/AGENTS.md".into(),
                    tokens: 120,
                    rule: true,
                },
            ],
            total_tokens: 1020,
            wraps: vec![WrapSource {
                folder: "apps".into(),
                prompt: PromptWrap {
                    user_prefix: "Be brief.".into(),
                    ..PromptWrap::default()
                },
            }],
            prompt_hooks: vec!["scripts/h.sh".into()],
        };
        let view = ContextView::build(&preview, Some("did x"));
        let text = view.lines.join("\n");
        for want in [
            "~1020 tokens",
            "apps/cli/AGENTS.md (rule)",
            "user prefix: Be brief.",
            "scripts/h.sh",
            "  did x",
        ] {
            assert!(text.contains(want), "missing `{want}` in:\n{text}");
        }
    }

    #[test]
    fn thread_cursor_follows_the_current_thread() {
        let row = |id: &str| TreeRow {
            id: id.into(),
            depth: 0,
            label: id.into(),
        };
        let mut app = App::default();
        app.set_threads(vec![row("a"), row("b"), row("c")], Some("b"));
        assert_eq!(app.selected_thread(), Some("b"));
        app.focus = Focus::Threads;
        app.move_cursor(5);
        assert_eq!(app.selected_thread(), Some("c"));
    }
}
