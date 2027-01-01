//! Everything the screen shows. Changed only by the controller; read by `render`.

use std::collections::HashMap;
use std::time::Instant;

use connor_backend::agent::{CliStates, CliThreadRecord, QueuedMessage, TodoItem};
use connor_backend::commands::CustomCommandSet;

use super::diff::Changes;
use super::editor::Editor;
use super::embedded::EmbeddedEditor;
use super::history::HistorySearch;
use super::keys::{KeyContext, View};
use super::mention::MentionPicker;
use super::menu::{MenuHelpers, MenuInput};
use super::panel::{Attention, Panel, PanelAct};
use super::sheet::{Sheet, SheetHelpers, SheetItem, SheetRow};
use super::swarm::activity::Doing;
use super::swarm::worker::{SwarmRow, WorkerState};
use super::transcript::Transcript;
use super::tree::{ThreadGroup, TreeRow};
use super::view::lines::LineHelpers;
use super::view::render::Render;
use super::view::steps::Activity;

/// Threads the start screen offers.
const RECENTS: usize = 5;

/// The open thread (or the next new one), for the bars around the view.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// The model's id.
    pub model: String,
    /// Who runs it, its model and its effort, as people read them; the rule above the
    /// message shows them.
    pub runs_on: Vec<String>,
    /// `None` = the provider has no effort setting.
    pub effort: Option<String>,
    pub scope: String,
    pub directory: String,
    pub branch: Option<String>,
    /// The directory is in a linked Git worktree, not the main checkout.
    pub worktree: bool,
    pub thread_id: Option<String>,
    /// The thread's name; empty without a thread.
    pub title: String,
    pub running: bool,
    /// Cancel was asked; the run stops after its current step.
    pub cancelling: bool,
    /// The run has sent no event for this many seconds (past the stall limit).
    pub stalled_secs: Option<u64>,
    /// What the run does now; `None` without a run.
    pub activity: Option<Activity>,
    /// Plan mode (`/plan`, Shift+Tab).
    pub plan: bool,
    /// Why the turn-end gate is off (`repo not trusted`, …); `None` when it is on.
    pub gate_off: Option<String>,
    /// The open thread's `(provider, model)`, for its estimated cost; `None` = no thread.
    pub priced: Option<(String, String)>,
    /// What the agent CLI of the open thread says about its session.
    pub cli: Option<CliThreadRecord>,
    /// Tokens at which older turns are compacted; 0 = never.
    pub compact_at: u64,
    /// `auto` or `ask` (`/permissions`).
    pub permission: String,
}

/// A full-width window of text under the top bar (help, status, findings).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Overlay {
    pub trace: Option<super::trace::Inspector>,
    /// The run of `/init --auto --refresh`.
    pub init_run: Option<Box<super::init_run::RunView>>,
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

#[derive(Debug)]
pub struct Startup {
    pub since: std::time::Instant,
    pub provider: String,
    pub connected: Option<tokio::sync::watch::Receiver<bool>>,
    pub queued: bool,
}

impl Startup {
    pub fn ready(&self) -> bool {
        self.connected.as_ref().is_some_and(|rx| *rx.borrow())
    }
}

#[derive(Debug, Default)]
pub struct App {
    pub startup: Option<Startup>,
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
    /// What the workers that run here do now, by thread id.
    pub doing: HashMap<String, Doing>,
    /// The choice among the recent threads of the start screen; `None` = they are closed.
    pub recent_cursor: Option<usize>,
    pub transcript: Transcript,
    /// What the open thread changed.
    pub changes: Changes,
    pub input: Editor,
    /// What the open thread waits for: a permission or an answer.
    pub request: Option<Panel>,
    /// A panel the user opened (`/delete`, actions of a thread); Esc drops it.
    pub choice: Option<Panel>,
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
    /// The `/init` run that goes on, for the line above the message.
    pub init_run: Option<super::init_run::RunBrief>,
    /// The model's todo list of the open thread.
    pub todos: Vec<TodoItem>,
    /// Custom commands of the open scope; reloaded while a `/name` is typed.
    pub custom: CustomCommandSet,
    /// `/login` asks for a key: the input shows dots, keys go to the controller's buffer.
    pub secret: Option<SecretPrompt>,
    /// The in-app vim editor, while a text of `/spec edit` or `/context` is open.
    pub embedded: Option<EmbeddedEditor>,
}

/// The id of the "+ New fleet" row; no thread has it.
const NEW_FLEET: &str = "+fleet";

/// What gets the keys. The drawing and the key map both read [`App::focus`], so what the
/// user sees is what the keys act on.
#[derive(Clone, Copy, Debug)]
pub enum Focus<'a> {
    /// The in-app editor; it has the whole screen.
    Editor,
    /// The `/login` key prompt.
    Secret,
    /// A panel the user opened, or the question of the window above it.
    Choice(&'a Panel),
    Overlay,
    Sheet,
    /// What the open thread waits for, in the chat.
    Request(&'a Panel),
    /// Nothing is open over the view.
    View,
}

impl App {
    /// The agent ended its turn, and the run goes on for its background work.
    pub fn only_background(&self) -> bool {
        self.status.activity.as_ref().is_some_and(|now| now.waits)
    }

    /// A run of the open thread reads the messages that the user sends during it: on a CLI
    /// instance only when its agent takes messages inside a turn.
    pub fn run_reads_messages(&self) -> bool {
        self.only_background()
            || self.status.priced.as_ref().is_some_and(|(provider, _)| {
                CliStates::instance_of(provider).is_none()
                    || self.status.cli.as_ref().is_some_and(|cli| cli.steers)
            })
    }

    /// What is open first in this order gets the keys.
    pub fn focus(&self) -> Focus<'_> {
        if self.embedded.is_some() {
            Focus::Editor
        } else if self.secret.is_some() {
            Focus::Secret
        } else if let Some(panel) = &self.choice {
            Focus::Choice(panel)
        } else if self.overlay.is_some() {
            Focus::Overlay
        } else if self.sheet.is_some() {
            Focus::Sheet
        } else if let Some(request) = &self.request
            && request.attention == Attention::Keys
            && self.view == View::Chat
        {
            Focus::Request(request)
        } else {
            Focus::View
        }
    }

    /// The panel that gets the keys: what the user opened, else a request in the chat.
    pub fn panel(&self) -> Option<&Panel> {
        match self.focus() {
            Focus::Choice(panel) | Focus::Request(panel) => Some(panel),
            _ => None,
        }
    }

    pub fn panel_mut(&mut self) -> Option<&mut Panel> {
        match self.focus() {
            Focus::Choice(_) => self.choice.as_mut(),
            Focus::Request(_) => self.request.as_mut(),
            _ => None,
        }
    }

    /// The conversation is not on screen.
    pub fn chat_covered(&self) -> bool {
        self.view != View::Chat
            || matches!(
                self.focus(),
                Focus::Editor | Focus::Choice(_) | Focus::Overlay | Focus::Sheet
            )
    }

    /// The next message denies the request first ("Tell Connor what to do instead").
    pub fn telling(&self) -> bool {
        let request = self.request.as_ref();
        request.is_some_and(|r| r.attention == Attention::Telling)
    }

    /// The screen was drawn: a panel that has the keys now can take an answer after its
    /// guard time, and a request that something hides starts over when it shows again.
    pub fn drawn(&mut self, now: Instant) {
        if !matches!(self.focus(), Focus::Request(_))
            && let Some(request) = &mut self.request
        {
            request.hidden();
        }
        if let Some(panel) = self.panel_mut() {
            panel.seen(now);
        }
    }

    /// The view on screen: the chat's message line can be open below another view.
    pub fn shown(&self) -> View {
        match self.view {
            View::Chat => self.over.unwrap_or_default(),
            view => view,
        }
    }

    pub fn key_context(&self) -> KeyContext {
        let focus = self.focus();
        let panel = self.panel();
        let typing = self.view == View::Chat && matches!(focus, Focus::View);
        KeyContext {
            view: self.view,
            panel: panel.is_some(),
            panel_ready: panel.is_none_or(Panel::ready),
            panel_types: panel.is_some_and(|p| p.types),
            request: self.request.is_some(),
            overlay: matches!(focus, Focus::Overlay),
            sheet: matches!(focus, Focus::Sheet),
            sheet_filter: self.sheet.as_ref().is_some_and(|s| s.query.is_some()),
            running: self.status.running,
            menu: self.menu_open(),
            input_empty: self.input.text().is_empty(),
            typing: typing && self.search.is_none(),
            start: typing && self.on_start() && !self.recents().is_empty(),
            recent: self.recent_cursor.is_some(),
            search: self.search.is_some(),
            mention: typing && self.mention.as_ref().is_some_and(|m| !m.items.is_empty()),
            mention_empty: typing && self.mention.as_ref().is_some_and(|m| m.items.is_empty()),
            secret: matches!(focus, Focus::Secret),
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
            && matches!(self.focus(), Focus::View)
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

    /// The Fleet view: "+ New fleet", groups of threads that match the filter, then "+ New thread" (the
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
        if self.thread_query.trim().is_empty() {
            rows.insert(
                0,
                SheetRow::Item(SheetItem {
                    id: NEW_FLEET.to_string(),
                    label: "+ New fleet".to_string(),
                    ..SheetItem::default()
                }),
            );
        }
        if rows.is_empty() && !self.threads.is_empty() {
            rows.push(SheetRow::Text("Nothing matches".to_string()));
        }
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
        let swarm = self.swarm_row(row);
        let state = swarm
            .as_ref()
            .and_then(SwarmRow::worker)
            .map_or_default(|w| format!(" {}", w.state.name()));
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
            words: format!("{reason} {place} {id}{state}"),
            waits: row.waits,
            indent: *depth,
            swarm: swarm.map(Box::new),
            ..SheetItem::default()
        }
    }

    /// The row's total, or its worker with what it does now and the files it changed.
    pub fn swarm_row(&self, row: &TreeRow) -> Option<SwarmRow> {
        let mut swarm = row.swarm.clone();
        if let Some(SwarmRow::Worker(worker)) = &mut swarm {
            worker.files = self.changed.get(&row.id).copied();
            if let Some(doing) = self.doing.get(&row.id).filter(|_| worker.state.runs()) {
                worker.doing.todo = doing.todo;
                if worker.state == WorkerState::Working {
                    worker.doing.text.clone_from(&doing.text);
                }
            }
        }
        swarm
    }

    /// Replaces the thread list and keeps the choice on `current` when it is listed, or on
    /// "+ New thread" when it was there.
    pub fn set_threads(&mut self, rows: Vec<TreeRow>, current: Option<&str>) {
        let on_fleet = !self.threads.is_empty() && self.on_new_fleet();
        let on_new =
            self.thread_cursor > 0 && !self.on_new_fleet() && self.selected_thread().is_none();
        let first = self.threads.is_empty();
        self.threads = rows;
        let shown = self.thread_rows();
        if on_new && current.is_none() {
            self.thread_cursor = SheetHelpers::items(&shown).count().saturating_sub(1);
            return;
        }
        let current = current.and_then(|id| SheetHelpers::position(&shown, id));
        self.thread_cursor = if let Some(at) = current {
            at
        } else if on_fleet {
            0
        } else if first {
            self.first_thread()
        } else {
            SheetHelpers::step(&shown, self.thread_cursor, 0)
        };
    }

    /// Puts the choice on `id`, when it is shown.
    pub fn select_thread(&mut self, id: &str) {
        if let Some(at) = SheetHelpers::position(&self.thread_rows(), id) {
            self.thread_cursor = at;
        }
    }

    /// The place of the first thread: "+ New fleet" is above it while nothing is typed.
    pub fn first_thread(&self) -> usize {
        usize::from(self.thread_query.trim().is_empty() && !self.threads.is_empty())
    }

    pub fn on_new_fleet(&self) -> bool {
        SheetHelpers::item(&self.thread_rows(), self.thread_cursor)
            .is_some_and(|item| item.id == NEW_FLEET)
    }

    /// The worker or lead under the choice, in words.
    pub fn thread_details(&self) -> Vec<String> {
        let id = self.selected_thread();
        let row = self.threads.iter().find(|row| Some(&row.id) == id.as_ref());
        row.and_then(|row| self.swarm_row(row))
            .map_or_default(|swarm| swarm.details())
    }

    /// The thread under the choice; `None` on "+ New thread" and "+ New fleet".
    pub fn selected_thread(&self) -> Option<String> {
        SheetHelpers::item(&self.thread_rows(), self.thread_cursor)
            .map(|item| item.id.clone())
            .filter(|id| !id.is_empty() && id != NEW_FLEET)
    }

    /// The choice is on a worker of a lead.
    pub fn on_worker(&self) -> bool {
        SheetHelpers::item(&self.thread_rows(), self.thread_cursor)
            .is_some_and(|item| matches!(item.swarm.as_deref(), Some(SwarmRow::Worker(_))))
    }

    /// Threads that wait for the user.
    pub fn waiting(&self) -> usize {
        self.threads
            .iter()
            .filter(|r| r.group == ThreadGroup::Needs && r.waits)
            .count()
    }

    /// The threads the start screen offers, best first.
    pub fn recents(&self) -> Vec<&TreeRow> {
        self.threads
            .iter()
            .filter(|r| r.depth == 0)
            .take(RECENTS)
            .collect()
    }

    /// ↓ from the message opens them at the first one, ↑ from it closes them.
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

    /// The mouse wheel: scrolls text by `lines` a notch, and moves the choice of a list by one.
    pub fn wheel(&mut self, notch: isize, lines: isize) {
        let list = match &self.overlay {
            Some(overlay) => overlay.picker.is_some(),
            None => self.sheet.is_some() || self.view == View::Threads,
        };
        self.page(if list { notch } else { notch * lines });
    }

    fn chat_lines(&self) -> usize {
        let (width, _) = Render::size(self);
        LineHelpers::layout(&self.transcript, usize::from(width)).len()
    }

    /// The line at the bottom of the chat while the user reads older ones; `None` at the end,
    /// where the chat follows the run.
    pub fn held_line(&self) -> Option<usize> {
        let scroll = self.transcript.scroll;
        (scroll > 0).then(|| self.chat_lines().saturating_sub(scroll))
    }

    /// Puts `line` at the bottom again after the chat changed.
    pub fn hold_line(&mut self, line: usize) {
        self.transcript.scroll = 0;
        let below = self.chat_lines().saturating_sub(line);
        self.scroll_chat(-below.cast_signed());
    }

    /// Negative = older. Stops at the first line.
    fn scroll_chat(&mut self, delta: isize) {
        let total = self.chat_lines();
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
    use std::time::Duration;

    use connor_backend::agent::Approval;

    use super::*;
    use crate::tui::panel::{PanelOption, RequestInput};
    use crate::tui::system::external::{EditRequest, EditTarget};

    fn request() -> Panel {
        Panel::request(RequestInput {
            approval: Approval::Command {
                argv: vec!["ls".into()],
            },
            scope: "a",
            diff: None,
            focused: true,
        })
    }

    fn editor() -> EmbeddedEditor {
        let request = EditRequest {
            target: EditTarget::Spec { folder: "a".into() },
            text: "# A\n".into(),
        };
        EmbeddedEditor::new(request, None)
    }

    #[test]
    fn the_request_guard_starts_when_the_request_first_gets_the_keys() {
        let guard = Duration::from_millis(500);
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let ready = |app: &App, ms| {
            let request = app.request.as_ref();
            request.is_some_and(|r| r.ready_at(at(ms), guard))
        };
        type Cover = fn(&mut App);
        let covers: [(Cover, Cover); 3] = [
            (|a| a.embedded = Some(editor()), |a| a.embedded = None),
            (
                |a| a.overlay = Some(Overlay::new("Status", Vec::new())),
                |a| a.overlay = None,
            ),
            (|a| a.view = View::Changes, |a| a.view = View::Chat),
        ];
        for (cover, uncover) in covers {
            let mut app = App {
                request: Some(request()),
                ..App::default()
            };
            cover(&mut app);
            app.drawn(at(0));
            assert!(app.panel().is_none());
            assert!(!ready(&app, 60_000), "it was never on screen");
            uncover(&mut app);
            assert!(!ready(&app, 60_000), "it is not drawn yet");
            app.drawn(at(60_000));
            assert!(!ready(&app, 60_100));
            app.drawn(at(60_400));
            assert!(ready(&app, 60_500), "a later draw does not start it over");
        }
    }

    #[test]
    fn what_is_drawn_has_the_keys() {
        // A panel, a window and a request are all there; the key prompt is in front.
        let panel = Panel::menu(
            "Write it?",
            Vec::new(),
            vec![PanelOption::new("Yes", PanelAct::Close)],
        );
        let mut app = App {
            request: Some(request()),
            choice: Some(panel),
            overlay: Some(Overlay::new("Init", Vec::new())),
            secret: Some(SecretPrompt {
                provider: "openai".into(),
                len: 0,
            }),
            ..App::default()
        };
        let keys = app.key_context();
        assert!(keys.secret && !keys.panel && !keys.overlay);
        assert!(app.panel().is_none(), "the prompt is drawn, not the panel");
        app.secret = None;
        let keys = app.key_context();
        assert!(keys.panel && !keys.overlay);
        app.choice = None;
        assert!(app.key_context().overlay);
        app.overlay = None;
        assert!(matches!(app.focus(), Focus::Request(_)));
        app.embedded = Some(editor());
        assert!(matches!(app.focus(), Focus::Editor));
        assert!(app.panel().is_none());
    }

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
            swarm: None,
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
        let nothing = SheetRow::Text("Nothing matches".to_string());
        assert!(!app.thread_rows().contains(&nothing));
        app.thread_query = "zzz".into();
        assert!(app.thread_rows().contains(&nothing));
        assert_eq!(app.selected_thread(), None);
    }

    #[test]
    fn the_wheel_scrolls_the_chat_and_new_output_does_not_move_it() {
        use crate::tui::transcript::Entry;
        let mut app = App {
            size: (60, 20),
            ..App::default()
        };
        app.status.thread_id = Some("t".into());
        for n in 0..40 {
            app.transcript.push(Entry::Assistant(format!("reply {n}")));
        }
        app.input.restore("my draft".into());
        app.wheel(-1, 3);
        app.wheel(-1, 3);
        assert_eq!(app.transcript.scroll, 6);
        assert_eq!(app.input.text(), "my draft");
        let held = app.held_line().unwrap();
        app.transcript.push(Entry::Assistant("new".into()));
        app.hold_line(held);
        assert_eq!(app.held_line(), Some(held));
        assert_eq!(app.transcript.scroll, 8, "the new reply and its gap");
        for _ in 0..5 {
            app.wheel(1, 3);
        }
        assert_eq!(app.held_line(), None, "at the end the chat follows the run");
        // In a list the wheel moves the choice, row by row.
        app.set_threads(
            vec![
                row("one", ThreadGroup::Recent),
                row("two", ThreadGroup::Recent),
            ],
            None,
        );
        app.view = View::Threads;
        app.wheel(1, 3);
        assert_eq!(app.selected_thread().as_deref(), Some("two"));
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
