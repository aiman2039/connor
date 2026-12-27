//! Everything the screen shows. Changed only by the controller; read by `render`.

use connor_backend::agent::{PromptPreview, QueuedMessage, TodoItem};
use connor_backend::commands::{
    CommandHelpers, CommandSpec, CustomCommand, CustomCommandSet, Surface,
};

use super::diff::DiffNav;
use super::editor::Editor;
use super::history::HistorySearch;
use super::keys::{Focus, KeyContext};
use super::mention::MentionPicker;
use super::panel::Panel;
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
    /// The run has sent no event for this many seconds (past the stall limit).
    pub stalled_secs: Option<u64>,
    /// Plan mode (`/plan`, Shift+Tab): the footer shows a PLAN badge.
    pub plan: bool,
    /// Why the turn-end gate is off (`repo not trusted`, …); `None` when it is on.
    pub gate_off: Option<String>,
    /// The open thread's `(provider, model)`, for its estimated cost; `None` = no thread.
    pub priced: Option<(String, String)>,
}

/// A scrollable text view over the panes (context, help, and later command views).
#[derive(Debug, Default)]
pub struct Overlay {
    pub title: String,
    pub lines: Vec<String>,
    pub scroll: usize,
    /// Rows the user can pick (Enter, `d`); ↑↓ move the selection instead of scrolling.
    pub picker: Option<Picker>,
    /// Set for the `/diff` view: its files and the selected one.
    pub diff: Option<DiffNav>,
}

/// What a pick in an overlay acts on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickKind {
    /// `/requests`: Enter accepts, `d` dismisses.
    Requests,
    /// `/check`: Enter shows the code around the finding.
    Findings,
    /// `/rewind`, Esc Esc: Enter forks from the picked reply.
    Rewind,
    /// `/components`: Enter starts a new thread scoped to the component.
    Components,
    /// `/review`: Enter shows the code of a finding, `s` sends the findings as context.
    ReviewFindings,
    /// `/bisect`: 1-9 pick an option, `b` splits the item, `s` submits the batch.
    Queue,
    /// `/terminal-setup`: Enter adds the lines to the terminal's config file.
    TerminalSetup,
    /// `/fleet`: Enter opens the thread, `a` approves once, `d` denies, `v` shows its diff.
    Fleet,
}

/// `/login`: the masked key prompt. Holds only what the screen shows (never the key).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretPrompt {
    pub provider: String,
    /// Characters typed so far (shown as dots).
    pub len: usize,
}

/// One pickable row of an overlay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickItem {
    /// Index into [`Overlay::lines`].
    pub line: usize,
    /// A request id, or `file:line` for a finding.
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picker {
    pub kind: PickKind,
    pub items: Vec<PickItem>,
    pub selected: usize,
}

impl Overlay {
    pub fn new(title: &str, lines: Vec<String>) -> Self {
        Self {
            title: title.to_string(),
            lines,
            scroll: 0,
            picker: None,
            diff: None,
        }
    }

    /// The selected row's kind and item.
    pub fn picked(&self) -> Option<(PickKind, &PickItem)> {
        let picker = self.picker.as_ref()?;
        Some((picker.kind, picker.items.get(picker.selected)?))
    }

    /// The context view, from [`AgentRunner::preview`](connor_backend::agent::AgentRunner::preview):
    /// parts of the system prompt with tokens, prompt wraps, `user_prompt_submit` hooks,
    /// the summary, and the `[context]` notes waiting for the next message.
    pub fn context(preview: &PromptPreview, summary: Option<&str>, pending: Option<&str>) -> Self {
        let mut lines = vec![format!("System prompt ~{} tokens", preview.total_tokens)];
        for item in &preview.items {
            let kind = if item.off {
                " (off for this thread)"
            } else if item.pin {
                " (pinned)"
            } else if item.rule {
                " (rule)"
            } else if item.pack {
                " (scope pack)"
            } else {
                ""
            };
            lines.push(format!("  {:>7}  {}{kind}", item.tokens, item.source));
        }
        lines.push(String::new());
        if preview.pack.is_empty() {
            lines.push("Scope context pack: none (no component in this repo)".to_string());
        } else {
            lines.push("Scope context pack (built when the thread started):".to_string());
            lines.extend(preview.pack.lines().map(|l| format!("  {l}")));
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
        lines.push(String::new());
        match pending {
            Some(pending) => {
                lines.push("Pending context (goes with your next message):".to_string());
                lines.extend(pending.lines().map(|l| format!("  {l}")));
            }
            None => lines.push("Pending context: none (/context add <text>)".to_string()),
        }
        Self::new("Context", lines)
    }
}

/// One row of the `/` popup: a built-in command or a custom one (`.connor/commands`).
#[derive(Clone, Copy, Debug)]
pub enum PopupItem<'a> {
    Builtin(&'static CommandSpec),
    Custom(&'a CustomCommand),
}

impl PopupItem<'_> {
    pub fn name(&self) -> &str {
        match self {
            Self::Builtin(spec) => spec.name,
            Self::Custom(cmd) => &cmd.name,
        }
    }

    pub fn usage(&self) -> String {
        match self {
            Self::Builtin(spec) => spec.usage(),
            Self::Custom(cmd) => cmd.usage(),
        }
    }

    /// The summary; a custom command says so.
    pub fn summary(&self) -> String {
        match self {
            Self::Builtin(spec) => spec.summary.to_string(),
            Self::Custom(cmd) => format!("(custom) {}", cmd.summary()),
        }
    }

    /// Takes arguments (Tab adds a space after the name).
    pub fn takes_args(&self) -> bool {
        match self {
            Self::Builtin(spec) => !spec.args.is_empty(),
            Self::Custom(_) => true,
        }
    }

    /// Cannot run before an argument is typed.
    pub fn needs_args(&self) -> bool {
        match self {
            Self::Builtin(spec) => spec.args.iter().any(|a| a.required),
            Self::Custom(_) => false,
        }
    }
}

/// The popup row Enter or Tab acts on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PopupPick {
    pub name: String,
    pub takes_args: bool,
    pub needs_args: bool,
}

/// The `/` command popup over the input.
#[derive(Debug, Default)]
pub struct Popup {
    /// Index into the matches.
    pub selected: usize,
    /// Esc closed it; typing opens it again.
    pub closed: bool,
}

#[derive(Debug, Default)]
pub struct App {
    pub focus: Focus,
    pub threads: Vec<TreeRow>,
    /// Row under the cursor in the thread list.
    pub thread_cursor: usize,
    pub transcript: Transcript,
    pub input: Editor,
    /// What the open thread waits for: a permission or an answer.
    pub request: Option<Panel>,
    /// A confirmation the user opened (`/delete`); Esc drops it.
    pub choice: Option<Panel>,
    /// "Tell Connor what to do instead": the next message denies the request first.
    pub telling: bool,
    /// Ctrl+C was pressed once while idle; the next one quits.
    pub quit_armed: bool,
    pub overlay: Option<Overlay>,
    pub popup: Popup,
    /// One-line error in the footer (e.g. an unknown command); cleared by the next key.
    pub flash: Option<String>,
    pub status: Status,
    /// The open thread's queued messages, as the thread store has them (#781).
    pub queue: Vec<QueuedMessage>,
    /// Ctrl+R reverse search, while open.
    pub search: Option<HistorySearch>,
    /// The `@` file picker, while the word at the cursor is a mention.
    pub mention: Option<MentionPicker>,
    /// Drafts stashed with Ctrl+S (the footer shows the count).
    pub stashed: usize,
    /// The model's todo list of the open thread.
    pub todos: Vec<TodoItem>,
    /// Ctrl+T folded the todo list to one line.
    pub todos_hidden: bool,
    /// Custom commands of the open scope; reloaded while a `/name` is typed.
    pub custom: CustomCommandSet,
    /// `/login` asks for a key: the input shows dots, keys go to the controller's buffer.
    pub secret: Option<SecretPrompt>,
}

impl App {
    /// The panel that gets the keys: a confirmation, else a request the user looks at.
    pub fn panel(&self) -> Option<&Panel> {
        self.choice.as_ref().or_else(|| {
            self.request
                .as_ref()
                .filter(|r| r.focused && self.overlay.is_none() && self.secret.is_none())
        })
    }

    pub fn panel_mut(&mut self) -> Option<&mut Panel> {
        if self.choice.is_some() {
            return self.choice.as_mut();
        }
        self.panel()?;
        self.request.as_mut()
    }

    pub fn key_context(&self) -> KeyContext {
        KeyContext {
            focus: self.focus,
            panel: self.panel().is_some(),
            panel_ready: self.panel().is_none_or(Panel::ready),
            request: self.request.is_some(),
            overlay: self.overlay.is_some(),
            running: self.status.running,
            popup: !self.popup_matches().is_empty(),
            input_empty: self.input.text().is_empty(),
            search: self.search.is_some(),
            mention: self.focus == Focus::Input
                && self.panel().is_none()
                && self.overlay.is_none()
                && self.mention.as_ref().is_some_and(|m| !m.items.is_empty()),
            secret: self.secret.is_some(),
        }
    }

    /// Commands the `/` popup lists: while the input is focused and holds only `/name`
    /// (no space yet, not `//`), unless Esc closed it.
    pub fn popup_matches(&self) -> Vec<PopupItem<'_>> {
        let text = self.input.text();
        let open = self.focus == Focus::Input
            && self.panel().is_none()
            && self.overlay.is_none()
            && !self.popup.closed
            && self.search.is_none()
            && text.starts_with('/')
            && !text.starts_with("//")
            && !text.contains(char::is_whitespace);
        if !open {
            return Vec::new();
        }
        CommandHelpers::complete(text, Surface::Tui)
            .into_iter()
            .map(PopupItem::Builtin)
            .chain(
                self.custom
                    .complete(text)
                    .into_iter()
                    .map(PopupItem::Custom),
            )
            .collect()
    }

    /// The popup's selected command: its name, whether it takes and needs arguments.
    pub fn popup_selection(&self) -> Option<PopupPick> {
        let matches = self.popup_matches();
        matches
            .get(self.popup.selected.min(matches.len().saturating_sub(1)))
            .map(|item| PopupPick {
                name: item.name().to_string(),
                takes_args: item.takes_args(),
                needs_args: item.needs_args(),
            })
    }

    /// Moves the popup selection, wrapping at the ends.
    pub fn move_popup(&mut self, delta: isize) {
        let count = self.popup_matches().len();
        if count == 0 {
            return;
        }
        let current = self.popup.selected.min(count - 1);
        self.popup.selected = (current as isize + delta).rem_euclid(count as isize) as usize;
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
        if let Some(picker) = self.overlay.as_mut().and_then(|v| v.picker.as_mut()) {
            let last = picker.items.len().saturating_sub(1);
            picker.selected = picker.selected.saturating_add_signed(delta).min(last);
            return;
        }
        if let Some(view) = &mut self.overlay {
            view.scroll = view.scroll.saturating_add_signed(delta);
            view.scroll = view.scroll.min(view.lines.len().saturating_sub(1));
            if let Some(nav) = &mut view.diff {
                nav.follow(view.scroll);
            }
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
                    pack: false,
                    pin: false,
                    off: false,
                },
                ContextItem {
                    source: "apps/cli/AGENTS.md".into(),
                    tokens: 120,
                    rule: true,
                    pack: false,
                    pin: false,
                    off: false,
                },
                ContextItem {
                    source: "pack: spec".into(),
                    tokens: 40,
                    rule: false,
                    pack: true,
                    pin: false,
                    off: false,
                },
            ],
            total_tokens: 1060,
            wraps: vec![WrapSource {
                folder: "apps".into(),
                prompt: PromptWrap {
                    user_prefix: "Be brief.".into(),
                    ..PromptWrap::default()
                },
            }],
            prompt_hooks: vec!["scripts/h.sh".into()],
            pack: "SCOPE CONTEXT PACK for `a`".into(),
            tools: Vec::new(),
            tools_tokens: 0,
        };
        let view = Overlay::context(&preview, Some("did x"), Some("node a"));
        let text = view.lines.join("\n");
        for want in [
            "~1060 tokens",
            "apps/cli/AGENTS.md (rule)",
            "pack: spec (scope pack)",
            "Scope context pack (built when the thread started):\n  SCOPE CONTEXT PACK for `a`",
            "user prefix: Be brief.",
            "scripts/h.sh",
            "  did x",
            "Pending context (goes with your next message):\n  node a",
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
            detail: String::new(),
        };
        let mut app = App::default();
        app.set_threads(vec![row("a"), row("b"), row("c")], Some("b"));
        assert_eq!(app.selected_thread(), Some("b"));
        app.focus = Focus::Threads;
        app.move_cursor(5);
        assert_eq!(app.selected_thread(), Some("c"));
    }
}
