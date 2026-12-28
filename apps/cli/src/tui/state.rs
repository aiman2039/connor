//! Everything the screen shows. Changed only by the controller; read by `render`.

use std::collections::HashMap;

use connor_backend::agent::{CliStates, QueuedMessage, TodoItem};
use connor_backend::commands::CustomCommandSet;

use super::diff::Changes;
use super::editor::Editor;
use super::embedded::EmbeddedEditor;
use super::history::HistorySearch;
use super::keys::{KeyContext, View};
use super::mention::MentionPicker;
use super::menu::{MenuHelpers, MenuInput};
use super::panel::{Panel, PanelAct};
use super::sheet::{Sheet, SheetHelpers, SheetItem, SheetRow};
use super::transcript::Transcript;
use super::tree::{ThreadGroup, TreeRow};
use super::view::lines::LineHelpers;
use super::view::render::Render;

/// Threads the start screen offers.
const RECENTS: usize = 5;

/// The open thread (or the next new one), for the bars around the view.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// The model's id.
    pub model: String,
    /// `None` = the provider has no effort setting.
    pub effort: Option<String>,
    pub scope: String,
    pub branch: Option<String>,
    pub thread_id: Option<String>,
    /// The thread's name; empty without a thread.
    pub title: String,
    pub running: bool,
    /// Cancel was asked; the run stops after its current step.
    pub cancelling: bool,
    /// The run has sent no event for this many seconds (past the stall limit).
    pub stalled_secs: Option<u64>,
    /// Plan mode (`/plan`, Shift+Tab).
    pub plan: bool,
    /// Why the turn-end gate is off (`repo not trusted`, …); `None` when it is on.
    pub gate_off: Option<String>,
    /// The open thread's `(provider, model)`, for its estimated cost; `None` = no thread.
    pub priced: Option<(String, String)>,
    /// Tokens at which older turns are compacted; 0 = never.
    pub compact_at: u64,
    /// `auto` or `ask` (`/permissions`).
    pub permission: String,
}

/// A full-width window of text under the top bar (help, status, findings).
#[derive(Debug, Default)]
pub struct Overlay {
    pub title: String,
    pub lines: Vec<String>,
    /// First line shown.
    pub scroll: usize,
    /// Rows the user can pick with Enter; ↑↓ move the choice instead of scrolling.
    pub picker: Option<Picker>,
    /// The lines are a diff: + and − lines have a color.
    pub diff: bool,
    /// The window Esc goes back to.
    pub back: Option<Box<Overlay>>,
}

/// What a pick in a window acts on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickKind {
    /// `/requests`: accept or dismiss.
    Requests,
    /// `/check`: the code around the finding.
    Findings,
    /// `/rewind`, Esc Esc: forks from the picked reply.
    Rewind,
    /// `/components`: starts a new thread scoped to the component.
    Components,
    /// `/review`: the code of a finding.
    ReviewFindings,
    /// `/bisect`: answer or split the item.
    Queue,
    /// `/scope`: forget what "always" allowed.
    Grants,
    /// `/terminal-setup`: adds the lines to the terminal's config file.
    TerminalSetup,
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
    /// What Enter does instead of acting on the `id` ("Send these findings").
    pub act: Option<PanelAct>,
}

impl PickItem {
    pub fn new(line: usize, id: impl Into<String>) -> Self {
        Self {
            line,
            id: id.into(),
            act: None,
        }
    }

    pub fn act(line: usize, act: PanelAct) -> Self {
        Self {
            line,
            id: String::new(),
            act: Some(act),
        }
    }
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
            ..Self::default()
        }
    }

    /// The same window with rows to pick; none = plain text.
    pub fn with_picks(self, kind: PickKind, items: Vec<PickItem>) -> Self {
        Self {
            picker: (!items.is_empty()).then_some(Picker {
                kind,
                items,
                selected: 0,
            }),
            ..self
        }
    }

    /// The same window, which Esc closes back to `back`.
    pub fn over(self, back: Option<Self>) -> Self {
        Self {
            back: back.map(Box::new),
            ..self
        }
    }

    /// The selected row's kind and item.
    pub fn picked(&self) -> Option<(PickKind, &PickItem)> {
        let picker = self.picker.as_ref()?;
        Some((picker.kind, picker.items.get(picker.selected)?))
    }

    fn move_by(&mut self, delta: isize) {
        if let Some(picker) = &mut self.picker {
            let last = picker.items.len().saturating_sub(1);
            picker.selected = picker.selected.saturating_add_signed(delta).min(last);
        } else {
            self.scroll_by(delta);
        }
    }

    fn scroll_by(&mut self, delta: isize) {
        let last = self.lines.len().saturating_sub(1);
        self.scroll = self.scroll.saturating_add_signed(delta).min(last);
    }
}

/// The menu row Enter or Tab acts on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PopupPick {
    /// The command line without its `/`.
    pub line: String,
    pub takes_args: bool,
    pub needs_args: bool,
}

/// The `/` menu.
#[derive(Debug, Default)]
pub struct Popup {
    /// Index into the items shown.
    pub selected: usize,
    /// Esc closed it; typing opens it again.
    pub closed: bool,
}

#[derive(Debug, Default)]
pub struct App {
    pub view: View,
    /// The view a command line was started in: it stays above the line.
    pub over: Option<View>,
    /// Columns and rows of the terminal; the main loop sets it.
    pub size: (u16, u16),
    pub threads: Vec<TreeRow>,
    /// Files changed in a thread's worktree, by thread id; read when Threads opens.
    pub changed: HashMap<String, usize>,
    /// The choice in the thread list (among the items shown).
    pub thread_cursor: usize,
    pub thread_query: String,
    /// The choice on the start screen.
    pub recent_cursor: Option<usize>,
    /// The user started something else: the start screen offers no recent threads any more.
    recents_hidden: bool,
    pub transcript: Transcript,
    /// What the open thread changed.
    pub changes: Changes,
    pub input: Editor,
    /// What the open thread waits for: a permission or an answer.
    pub request: Option<Panel>,
    /// A panel the user opened (`/delete`, actions of a thread); Esc drops it.
    pub choice: Option<Panel>,
    /// "Tell Connor what to do instead": the next message denies the request first.
    pub telling: bool,
    /// Ctrl+C was pressed once while idle; the next one quits.
    pub quit_armed: bool,
    pub overlay: Option<Overlay>,
    /// A list to pick from (model, permissions, context).
    pub sheet: Option<Sheet>,
    pub popup: Popup,
    /// One line in place of the key hints; cleared by the next key.
    pub flash: Option<String>,
    pub status: Status,
    /// The open thread's queued messages, as the thread store has them (#781).
    pub queue: Vec<QueuedMessage>,
    /// Ctrl+R reverse search, while open.
    pub search: Option<HistorySearch>,
    /// The `@` file picker, while the word at the cursor is a mention.
    pub mention: Option<MentionPicker>,
    /// Drafts stashed with Ctrl+S (the bottom line shows the count).
    pub stashed: usize,
    /// The model's todo list of the open thread.
    pub todos: Vec<TodoItem>,
    /// Custom commands of the open scope; reloaded while a `/name` is typed.
    pub custom: CustomCommandSet,
    /// `/login` asks for a key: the input shows dots, keys go to the controller's buffer.
    pub secret: Option<SecretPrompt>,
    /// The in-app vim editor, while `/spec edit` or `/context edit` is open.
    pub embedded: Option<EmbeddedEditor>,
}

impl App {
    /// A run of the open thread reads the messages that the user sends during it: not on a
    /// CLI instance, whose agent takes no message inside its turn.
    pub fn run_reads_messages(&self) -> bool {
        self.status
            .priced
            .as_ref()
            .is_some_and(|(provider, _)| CliStates::instance_of(provider).is_none())
    }

    /// The panel that gets the keys: what the user opened, else a request in the chat.
    pub fn panel(&self) -> Option<&Panel> {
        self.choice.as_ref().or_else(|| {
            self.request
                .as_ref()
                .filter(|r| r.focused && self.view == View::Chat && !self.covered())
        })
    }

    /// Something is open over the view.
    fn covered(&self) -> bool {
        self.overlay.is_some() || self.sheet.is_some() || self.secret.is_some()
    }

    pub fn panel_mut(&mut self) -> Option<&mut Panel> {
        if self.choice.is_some() {
            return self.choice.as_mut();
        }
        self.panel()?;
        self.request.as_mut()
    }

    /// The view on screen: the chat's message line can be open below another view.
    pub fn shown(&self) -> View {
        match self.view {
            View::Chat => self.over.unwrap_or_default(),
            view => view,
        }
    }

    pub fn key_context(&self) -> KeyContext {
        let panel = self.panel();
        let typing = self.view == View::Chat && panel.is_none() && !self.covered();
        KeyContext {
            view: self.view,
            panel: panel.is_some(),
            panel_ready: panel.is_none_or(Panel::ready),
            panel_types: panel.is_some_and(|p| p.approval.is_some()),
            request: self.request.is_some(),
            overlay: self.overlay.is_some(),
            sheet: self.sheet.is_some(),
            sheet_filter: self.sheet.as_ref().is_some_and(|s| s.query.is_some()),
            running: self.status.running,
            menu: self.menu_open(),
            input_empty: self.input.text().is_empty(),
            start: typing && self.on_start() && !self.recents().is_empty(),
            search: self.search.is_some(),
            mention: typing && self.mention.as_ref().is_some_and(|m| !m.items.is_empty()),
            secret: self.secret.is_some(),
        }
    }

    /// No thread is open: the start screen shows.
    pub fn on_start(&self) -> bool {
        self.status.thread_id.is_none()
    }

    // ----- the menu -----

    /// The menu shows while the input holds `/` and no whole command yet (`//` is text),
    /// unless Esc closed it.
    pub fn menu_open(&self) -> bool {
        let Some(query) = self.input.text().strip_prefix('/') else {
            return false;
        };
        self.view == View::Chat
            && self.panel().is_none()
            && !self.covered()
            && !self.popup.closed
            && self.search.is_none()
            && !query.starts_with('/')
            && !query.contains('\n')
            && (!query.contains(char::is_whitespace) || !MenuHelpers::known(query, &self.custom))
    }

    pub fn menu_rows(&self) -> Vec<SheetRow> {
        MenuHelpers::rows(&MenuInput {
            query: self.input.text().trim_start_matches('/'),
            custom: &self.custom,
            values: &self.menu_values(),
            thread: !self.on_start(),
        })
    }

    /// What each setting is now.
    fn menu_values(&self) -> HashMap<&'static str, String> {
        let Status {
            model,
            effort,
            plan,
            permission,
            ..
        } = &self.status;
        let mut values = HashMap::from([
            ("model", model.clone()),
            ("plan", if *plan { "on" } else { "off" }.to_string()),
            (
                "permissions",
                match permission.as_str() {
                    "ask" => "asks first",
                    "" => "",
                    _ => "most things",
                }
                .to_string(),
            ),
        ]);
        if let Some(effort) = effort {
            values.insert("effort", effort.clone());
        }
        if !self.on_start() {
            values.extend(Render::context_use(self).map(|text| ("compact", text)));
        }
        let files = match self.changes.files.len() {
            0 => String::new(),
            1 => "1 file".to_string(),
            n => format!("{n} files"),
        };
        values.insert("review", files.clone());
        values.insert("diff", files);
        if !self.queue.is_empty() {
            values.insert("queue", self.queue.len().to_string());
        }
        values
    }

    /// The menu's selected command: its line, whether it takes and needs arguments.
    pub fn popup_selection(&self) -> Option<PopupPick> {
        if !self.menu_open() {
            return None;
        }
        let rows = self.menu_rows();
        let line = SheetHelpers::item(&rows, self.popup.selected)?.id.clone();
        let whole = line.contains(' ');
        let custom = self.custom.find(&line).is_some();
        let spec = MenuHelpers::spec(&line).filter(|_| !whole && !custom);
        Some(PopupPick {
            takes_args: custom || spec.is_some_and(|s| !s.args.is_empty()),
            needs_args: spec.is_some_and(|s| s.args.iter().any(|a| a.required)),
            line,
        })
    }

    /// Moves the menu's choice; ↓ past the short list shows every command.
    pub fn move_popup(&mut self, delta: isize) {
        let rows = self.menu_rows();
        self.popup.selected = SheetHelpers::step(&rows, self.popup.selected, delta);
    }

    // ----- the thread list -----

    /// The Threads view: groups of threads that match the filter, then "+ New thread" (the
    /// item without an id).
    pub fn thread_rows(&self) -> Vec<SheetRow> {
        let mut rows = Vec::new();
        let mut group = None;
        for row in &self.threads {
            if group != Some(row.group) {
                rows.push(SheetRow::Head(row.group.title().to_string()));
                group = Some(row.group);
            }
            rows.push(SheetRow::Item(self.thread_item(row)));
        }
        let mut rows = SheetHelpers::filter(&rows, self.thread_query.trim());
        if !rows.is_empty() {
            rows.push(SheetRow::Text(String::new()));
        }
        rows.push(SheetRow::Item(SheetItem {
            label: "+ New thread".to_string(),
            ..SheetItem::default()
        }));
        rows
    }

    fn thread_item(&self, row: &TreeRow) -> SheetItem {
        let TreeRow {
            id,
            depth,
            label,
            reason,
            age,
            place,
            ..
        } = row;
        let open = self.status.thread_id.as_ref() == Some(id);
        let changed = match self.changed.get(id) {
            None | Some(0) => String::new(),
            Some(1) => "1 file changed".to_string(),
            Some(n) => format!("{n} files changed"),
        };
        let join = |parts: &[&str]| {
            let parts: Vec<&str> = parts.iter().copied().filter(|p| !p.is_empty()).collect();
            parts.join(", ")
        };
        let (hint, detail) = if reason.is_empty() {
            (join(&[place, &changed, age]), None)
        } else {
            (
                age.clone(),
                Some((reason.clone(), join(&[place, &changed]))),
            )
        };
        SheetItem {
            id: id.clone(),
            label: label.clone(),
            value: if open { "open here" } else { "" }.to_string(),
            hint,
            detail,
            words: format!("{reason} {place} {id}"),
            indent: *depth,
            ..SheetItem::default()
        }
    }

    /// Replaces the thread list and keeps the choice on `current` when it is listed.
    pub fn set_threads(&mut self, rows: Vec<TreeRow>, current: Option<&str>) {
        self.threads = rows;
        let shown = self.thread_rows();
        self.thread_cursor = current
            .and_then(|id| SheetHelpers::position(&shown, id))
            .unwrap_or_else(|| SheetHelpers::step(&shown, self.thread_cursor, 0));
    }

    /// The thread under the choice; `None` on "+ New thread".
    pub fn selected_thread(&self) -> Option<String> {
        SheetHelpers::item(&self.thread_rows(), self.thread_cursor)
            .map(|item| item.id.clone())
            .filter(|id| !id.is_empty())
    }

    /// Threads that wait for the user.
    pub fn waiting(&self) -> usize {
        self.threads
            .iter()
            .filter(|r| r.group == ThreadGroup::Needs && r.waits)
            .count()
    }

    /// The recent threads are an offer for the first moment: a typed character, or
    /// anything a command said, ends it. Threads still lists them all.
    pub fn hide_recents(&mut self) {
        self.recents_hidden = true;
        self.recent_cursor = None;
    }

    /// The threads the start screen offers, best first.
    pub fn recents(&self) -> Vec<&TreeRow> {
        if self.recents_hidden {
            return Vec::new();
        }
        self.threads
            .iter()
            .filter(|r| r.depth == 0)
            .take(RECENTS)
            .collect()
    }

    /// ↓ from the message goes to the first one, ↑ from it back to the message.
    pub fn move_recent(&mut self, delta: isize) {
        let last = self.recents().len().saturating_sub(1);
        self.recent_cursor = match self.recent_cursor {
            None => (delta > 0).then_some(0),
            Some(0) if delta < 0 => None,
            Some(at) => Some(at.saturating_add_signed(delta).min(last)),
        };
    }

    // ----- moving -----

    /// ↑ ↓ in what is open, else in the view.
    pub fn move_cursor(&mut self, delta: isize) {
        if let Some(overlay) = &mut self.overlay {
            overlay.move_by(delta);
        } else if let Some(sheet) = &mut self.sheet {
            sheet.move_by(delta);
        } else {
            match self.view {
                View::Threads => {
                    let rows = self.thread_rows();
                    self.thread_cursor = SheetHelpers::step(&rows, self.thread_cursor, delta);
                }
                View::Changes => self.changes.select(delta),
                View::Chat => self.scroll_chat(delta),
            }
        }
    }

    /// PgUp PgDn: scrolls; in a list it moves the choice.
    pub fn page(&mut self, delta: isize) {
        let covered = self.overlay.is_some() || self.sheet.is_some();
        if !covered && self.view == View::Changes {
            self.changes.scroll_by(delta);
        } else {
            self.move_cursor(delta);
        }
    }

    /// Negative = older. Stops at the first line.
    fn scroll_chat(&mut self, delta: isize) {
        let (width, _) = Render::size(self);
        let total = LineHelpers::layout(&self.transcript, usize::from(width)).len();
        let last = total.saturating_sub(Render::body_height(self));
        self.transcript.scroll = self
            .transcript
            .scroll
            .saturating_add_signed(-delta)
            .min(last);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, group: ThreadGroup) -> TreeRow {
        TreeRow {
            id: id.into(),
            depth: 0,
            label: format!("Thread {id}"),
            group,
            waits: group == ThreadGroup::Needs,
            reason: String::new(),
            age: "3h ago".into(),
            place: "src".into(),
        }
    }

    #[test]
    fn the_thread_choice_follows_the_current_thread_and_the_filter() {
        let mut app = App::default();
        let rows = vec![
            row("one", ThreadGroup::Needs),
            row("two", ThreadGroup::Recent),
            row("six", ThreadGroup::Recent),
        ];
        app.set_threads(rows, Some("two"));
        assert_eq!(app.selected_thread().as_deref(), Some("two"));
        assert_eq!(app.waiting(), 1);
        app.view = View::Threads;
        app.move_cursor(5);
        assert_eq!(app.selected_thread(), None, "the last row is a new thread");
        app.move_cursor(-1);
        assert_eq!(app.selected_thread().as_deref(), Some("six"));
        app.thread_query = "thread one".into();
        app.thread_cursor = 0;
        assert_eq!(app.selected_thread().as_deref(), Some("one"));
    }

    #[test]
    fn the_menu_opens_on_a_slash_and_closes_on_a_whole_command() {
        let mut app = App::default();
        for (text, open) in [
            ("/", true),
            ("/go back", true),
            ("/new", true),
            ("/new fix it", false),
            ("//text", false),
            ("a /", false),
        ] {
            app.input.restore(text.to_string());
            assert_eq!(app.menu_open(), open, "{text}");
        }
        app.input.restore("/".to_string());
        app.move_popup(99);
        let last = app.menu_rows().len() - 1;
        assert_eq!(app.popup.selected, last, "every command is in the list");
        app.input.restore("/new".to_string());
        app.popup = Popup::default();
        assert_eq!(
            app.popup_selection(),
            Some(PopupPick {
                line: "new".into(),
                takes_args: true,
                needs_args: false,
            })
        );
        app.input.restore("/rename".to_string());
        assert!(app.popup_selection().is_some_and(|p| p.needs_args));
    }
}
