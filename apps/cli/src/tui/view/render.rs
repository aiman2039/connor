//! Draws [`App`] into a frame. Reads state only.
//!
//! Every screen has the same rows: the top bar, the view (or the window or list open over
//! it), what is docked at the bottom (the message, or a choice), and one line that shows
//! the keys that work now.

use connor_backend::agent::TodoStatus;
use connor_backend::llm::{PriceTable, RateLimit};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::lines::{ACCENT, DIM, LineHelpers};
use super::panel_view::PanelView;
use crate::tui::diff::DiffHelpers;
use crate::tui::keys::View;
use crate::tui::menu::MenuHelpers;
use crate::tui::queue::QueueLines;
use crate::tui::sheet::{SheetHelpers, SheetKind, SheetLines};
use crate::tui::state::{App, Focus, Overlay, PickKind, Status};

/// The top bar and a blank row.
const TOP: usize = 2;
/// Rows the view keeps above a panel.
const MIN_BODY: usize = 3;
/// Rows of the `/` menu, with the one that counts the rest.
const MENU_ROWS: usize = 8;
/// Files the `@` picker shows at most.
const MENTION_ROWS: usize = 8;
/// Rows a long message takes at most.
const INPUT_ROWS: usize = 6;
/// Below this height the blank row above the bottom line goes away.
const ROOMY: usize = 20;
/// Below this width the tabs get short.
const NARROW: usize = 80;
/// Between two hints or two values of the bottom line.
const GAP: &str = "   ";

const BOLD: Style = Style::new().add_modifier(Modifier::BOLD);
const WAITS: Style = Style::new().fg(Color::Yellow);

/// What sits at the bottom above the keys, and where the cursor is in it.
#[derive(Default)]
struct Dock {
    lines: Vec<Line<'static>>,
    cursor: Option<(usize, usize)>,
}

pub struct Render;

impl Render {
    pub fn draw(frame: &mut Frame<'_>, app: &App) {
        if let Some(editor) = &app.embedded {
            super::editor_view::draw(frame, editor, app.request.is_some());
            return;
        }
        let area = frame.area();
        let (width, height) = (usize::from(area.width), usize::from(area.height));
        let dock = Self::dock(app, width, height);
        let room = height.saturating_sub(TOP + dock.lines.len() + 1);
        let mut lines = vec![Self::top(app, width), Line::raw("")];
        let mut body = Self::body(app, width, room);
        body.truncate(room);
        body.resize(room, Line::raw(""));
        lines.extend(body);
        let docked_at = lines.len();
        lines.extend(dock.lines);
        let message = app.flash.as_deref().map(|text| {
            let text = text.replace('\n', " ");
            LineHelpers::wrap(&text, width.saturating_sub(2))
        });
        match message {
            // A long message takes the blank row too.
            Some(rows) if rows.len() > 1 && height >= ROOMY => {
                lines.pop();
                let rest = rows[1..].join(" ");
                let rest = LineHelpers::cut(&rest, width.saturating_sub(2));
                lines.extend([&rows[0], &rest].map(|l| Line::styled(format!(" {l}"), WAITS)));
            }
            _ => lines.push(Self::bottom(app, width)),
        }
        let whole = Rect {
            height: area.height,
            ..area
        };
        frame.render_widget(Paragraph::new(lines), whole);
        if let Some((x, y)) = dock.cursor {
            frame.set_cursor_position((
                area.x + x.min(width.saturating_sub(1)) as u16,
                area.y + (docked_at + y).min(height.saturating_sub(1)) as u16,
            ));
        }
    }

    /// The terminal's size; a usual one before the first draw.
    pub fn size(app: &App) -> (u16, u16) {
        match app.size {
            (0, _) | (_, 0) => (96, 28),
            size => size,
        }
    }

    /// Rows the view has now.
    pub fn body_height(app: &App) -> usize {
        let (width, height) = Self::size(app);
        let (width, height) = (usize::from(width), usize::from(height));
        height.saturating_sub(TOP + Self::dock(app, width, height).lines.len() + 1)
    }

    // ----- the top bar -----

    fn top(app: &App, width: usize) -> Line<'static> {
        let files = app.changes.files.len();
        let waiting = app.waiting();
        let narrow = width < NARROW;
        let changes = match (files, narrow) {
            (0, _) => "Changes".to_string(),
            (1, true) => "1 file".to_string(),
            (n, true) => format!("{n} files"),
            (n, false) => format!("Changes {n}"),
        };
        let threads = match (waiting, narrow) {
            (0, _) => "Threads".to_string(),
            (n, true) => format!("{n} waits"),
            (n, false) => format!("Threads: {n} waiting"),
        };
        let mut tabs = vec![(View::Chat, "Chat".to_string())];
        if !app.on_start() {
            tabs.push((View::Changes, changes));
        }
        tabs.push((View::Threads, threads));
        let gap = if narrow { "  " } else { GAP };
        let used: usize = tabs
            .iter()
            .map(|(_, text)| text.chars().count() + gap.len())
            .sum();
        let title = match app.status.title.as_str() {
            "" => "Connor",
            title => title,
        };
        let room = width.saturating_sub(used + 2);
        let mut spans = vec![Span::styled(
            format!(" {:<room$}", LineHelpers::cut(title, room)),
            BOLD,
        )];
        for (view, text) in tabs {
            spans.push(Span::raw(gap));
            let style = if view == app.shown() {
                ACCENT.add_modifier(Modifier::BOLD)
            } else if view == View::Threads && waiting > 0 {
                WAITS
            } else {
                DIM
            };
            spans.push(Span::styled(text, style));
        }
        Line::from(spans)
    }

    // ----- the view -----

    fn body(app: &App, width: usize, height: usize) -> Vec<Line<'static>> {
        if let Some(overlay) = &app.overlay {
            return Self::overlay(overlay, width, height);
        }
        if let Some(sheet) = &app.sheet {
            return sheet.lines(width, height);
        }
        match app.shown() {
            View::Threads => Self::threads(app, width, height),
            View::Changes => DiffHelpers::view(&app.changes, width, height),
            View::Chat if app.on_start() => Self::start(app, width, height),
            View::Chat => Self::chat(app, width, height),
        }
    }

    /// The conversation: from the top while it fits, else its end (or where the user
    /// scrolled to).
    fn chat(app: &App, width: usize, height: usize) -> Vec<Line<'static>> {
        let lines = LineHelpers::layout(&app.transcript, width);
        let start = lines
            .len()
            .saturating_sub(height)
            .saturating_sub(app.transcript.scroll);
        lines.into_iter().skip(start).take(height).collect()
    }

    fn start(app: &App, width: usize, height: usize) -> Vec<Line<'static>> {
        let scope = match app.status.scope.as_str() {
            "" | "." => "this project",
            scope => scope,
        };
        let about = if app.status.scope == "." || app.status.scope.is_empty() {
            format!("It can read and edit files in {scope}.")
        } else {
            format!("It can edit files in {scope} and asks before touching anything else.")
        };
        let mut lines = vec![
            Line::raw(""),
            Line::styled(" What should Connor work on?", BOLD),
            Line::raw(""),
        ];
        let indent = |text: &str| {
            LineHelpers::wrap(text, width.saturating_sub(2))
                .into_iter()
                .map(|l| Line::raw(format!(" {l}")))
                .collect::<Vec<_>>()
        };
        lines.extend(indent(&about));
        let notes = LineHelpers::layout(&app.transcript, width);
        if !notes.is_empty() {
            lines.push(Line::raw(""));
            lines.extend(notes);
        }
        let recents = app.recents();
        if !recents.is_empty() {
            lines.extend([Line::raw(""), Line::raw("")]);
            lines.push(Line::styled(" Pick up where you left off", DIM));
            // Nothing is chosen until ↓: the message has the keys.
            let selected = app.recent_cursor;
            let rows: Vec<_> = recents
                .iter()
                .map(|row| {
                    crate::tui::sheet::SheetRow::Item(crate::tui::sheet::SheetItem {
                        label: row.label.clone(),
                        hint: if row.waits {
                            format!("{}, {}", row.reason, row.age)
                        } else {
                            row.age.clone()
                        },
                        ..Default::default()
                    })
                })
                .collect();
            lines.extend(SheetHelpers::lines(&SheetLines {
                rows: &rows,
                selected,
                width,
                height,
                cut_names: false,
            }));
        }
        lines
    }

    fn threads(app: &App, width: usize, height: usize) -> Vec<Line<'static>> {
        let mut lines = vec![
            Self::typed(&app.thread_query, "›", "Type to find a thread"),
            Line::raw(""),
        ];
        lines.extend(SheetHelpers::lines(&SheetLines {
            rows: &app.thread_rows(),
            selected: Some(app.thread_cursor),
            width,
            height: height.saturating_sub(2),
            cut_names: false,
        }));
        lines
    }

    fn typed(text: &str, mark: &str, empty: &str) -> Line<'static> {
        let mark = Span::styled(format!(" {mark} "), ACCENT);
        Line::from(if text.is_empty() {
            vec![mark, Span::styled(empty.to_string(), DIM)]
        } else {
            vec![mark, Span::raw(format!("{text}▏"))]
        })
    }

    /// A window of text: the title, then its lines wrapped. A picked row stays on screen
    /// with the lines that belong to it.
    fn overlay(view: &Overlay, width: usize, height: usize) -> Vec<Line<'static>> {
        let room = height.saturating_sub(2);
        let picked = view.picked().map(|(_, item)| item.line);
        let next = view.picker.as_ref().and_then(|p| {
            p.items
                .iter()
                .map(|i| i.line)
                .find(|line| Some(*line) > picked)
        });
        let mut rows = Vec::new();
        let mut keep = 0..0;
        for (at, line) in view.lines.iter().enumerate() {
            let start = rows.len();
            if view.diff {
                let line = LineHelpers::cut(line, width.saturating_sub(2));
                rows.push(Line::styled(format!(" {line}"), Self::diff_style(&line)));
            } else {
                let style = if Some(at) == picked {
                    ACCENT.add_modifier(Modifier::BOLD)
                } else {
                    Style::new()
                };
                for (n, row) in LineHelpers::wrap_hanging(line, width.saturating_sub(4))
                    .into_iter()
                    .enumerate()
                {
                    let mark = if Some(at) == picked && n == 0 {
                        "›"
                    } else {
                        " "
                    };
                    rows.push(Line::styled(format!(" {mark} {row}"), style));
                }
            }
            if Some(at) == picked {
                keep = start..rows.len();
            } else if Some(at) > picked && picked.is_some() && next.is_none_or(|n| at < n) {
                keep.end = rows.len().min(keep.start + room);
            }
            if picked.is_none() && at < view.scroll {
                keep.start = rows.len();
            }
        }
        let skip = if picked.is_some() {
            keep.end.saturating_sub(room)
        } else {
            keep.start
                .min(rows.len().saturating_sub(room.min(rows.len())))
        };
        let mut lines = vec![
            Line::styled(
                format!(
                    " {}",
                    LineHelpers::cut(&view.title, width.saturating_sub(2))
                ),
                BOLD,
            ),
            Line::raw(""),
        ];
        lines.extend(rows.into_iter().skip(skip).take(room));
        lines
    }

    fn diff_style(line: &str) -> Style {
        if line.starts_with("+++") || line.starts_with("---") || line.starts_with("@@") {
            DIM
        } else if line.starts_with('+') {
            Style::new().fg(Color::Green)
        } else if line.starts_with('-') {
            Style::new().fg(Color::Red)
        } else {
            Style::new()
        }
    }

    // ----- the bottom -----

    fn dock(app: &App, width: usize, height: usize) -> Dock {
        let mut dock = match app.focus() {
            Focus::Choice(panel) | Focus::Request(panel) => {
                let room = height.saturating_sub(TOP + MIN_BODY + 2);
                Dock {
                    lines: PanelView::lines(panel, width, room),
                    cursor: None,
                }
            }
            Focus::Secret => Self::secret(app, width),
            Focus::View if app.view == View::Chat => Self::composer(app, width, height),
            Focus::Editor | Focus::Overlay | Focus::Sheet | Focus::View => Dock::default(),
        };
        if height >= ROOMY {
            dock.lines.push(Line::raw(""));
        }
        dock
    }

    /// The `/login` key prompt.
    fn secret(app: &App, width: usize) -> Dock {
        let Some(prompt) = &app.secret else {
            return Dock::default();
        };
        let room = width.saturating_sub(5);
        let shown = prompt.len.min(room);
        Dock {
            lines: vec![
                Self::rule(width, &[], WAITS),
                Line::styled(format!(" API key for {} (hidden)", prompt.provider), BOLD),
                Line::styled(
                    LineHelpers::cut(
                        " Kept in memory until Connor stops, never saved or logged",
                        width,
                    ),
                    DIM,
                ),
                Line::from(vec![
                    Span::styled(" › ", ACCENT),
                    Span::raw("•".repeat(shown)),
                ]),
            ],
            cursor: Some((3 + shown, 3)),
        }
    }

    /// What goes on, the open list, a rule, and the message being written.
    fn composer(app: &App, width: usize, height: usize) -> Dock {
        let mut lines = if app.menu_open() {
            let mut lines = Self::progress(app, width);
            // The two rules, the message, the blank row and the keys.
            let room = height.saturating_sub(TOP + MIN_BODY + lines.len() + 5);
            lines.push(Self::rule(width, &["commands".to_string()], DIM));
            lines.extend(Self::menu(app, width, room.clamp(1, MENU_ROWS)));
            lines
        } else {
            let mut lines = Self::mention(app, width);
            lines.extend(Self::progress(app, width));
            lines
        };
        let mut marks = Vec::new();
        if app.status.plan {
            marks.push("plan mode, Shift+Tab ends it".to_string());
        }
        if app.transcript.scroll > 0 {
            marks.push(format!("{} more below", app.transcript.scroll));
        }
        let style = if app.request.is_some() || app.status.plan {
            WAITS
        } else {
            DIM
        };
        lines.push(Self::rule(width, &marks, style));
        let empty = if app.telling() {
            "Tell Connor what to do instead"
        } else if app.request.is_some() {
            "Connor waits for your answer: Esc shows it"
        } else if app.status.running {
            "Write the next message; it waits for this run"
        } else if app.on_start() {
            "Describe a change or ask a question"
        } else {
            "Message Connor"
        };
        let top = lines.len();
        let text = app.input.text();
        if text.is_empty() {
            lines.push(Line::from(vec![
                Span::styled(" › ", ACCENT),
                Span::styled(empty, DIM),
            ]));
            return Dock {
                lines,
                cursor: Some((3, top)),
            };
        }
        let (rows, (row, column)) =
            Self::input_rows(text, app.input.cursor(), width.saturating_sub(4));
        let skip = (row + 1).saturating_sub(INPUT_ROWS);
        for (at, text) in rows.into_iter().enumerate().skip(skip).take(INPUT_ROWS) {
            let mark = if at == 0 { " › " } else { "   " };
            lines.push(Line::from(vec![
                Span::styled(mark, ACCENT),
                Span::raw(text),
            ]));
        }
        Dock {
            lines,
            cursor: Some((3 + column, top + row - skip)),
        }
    }

    /// The commands in exactly `height` rows, so nothing moves while the user types. The
    /// last row says how many more there are, until ↓ goes to them.
    fn menu(app: &App, width: usize, height: usize) -> Vec<Line<'static>> {
        let rows = app.menu_rows();
        let selected = app.popup.selected.min(rows.len().saturating_sub(1));
        let short = height.saturating_sub(1).max(1);
        let more = rows.len() > height && selected < short && height > 1;
        let shown = if more { short } else { height };
        let skip = (selected + 1).saturating_sub(shown);
        let end = rows.len().min(skip + shown);
        let mut lines = SheetHelpers::lines(&SheetLines {
            rows: &rows[skip..end],
            selected: Some(selected - skip),
            width,
            height: shown,
            cut_names: true,
        });
        if rows.is_empty() {
            lines.push(Line::styled("   Nothing matches", DIM));
        }
        if more {
            let count = rows.len() - shown;
            let text = format!("   {count} more: keep typing, or press ↓");
            lines.push(Line::styled(LineHelpers::cut(&text, width), DIM));
        }
        lines.resize(height, Line::raw(""));
        lines
    }

    /// The text in rows of `width` chars, and the row and column of the cursor (a byte
    /// index).
    fn input_rows(text: &str, cursor: usize, width: usize) -> (Vec<String>, (usize, usize)) {
        let width = width.max(1);
        let mut rows = vec![String::new()];
        let mut column = 0;
        let mut at = (0, 0);
        for (index, c) in text.char_indices() {
            if column == width && c != '\n' {
                rows.push(String::new());
                column = 0;
            }
            if index == cursor {
                at = (rows.len() - 1, column);
            }
            if c == '\n' {
                rows.push(String::new());
                column = 0;
            } else if let Some(row) = rows.last_mut() {
                row.push(c);
                column += 1;
            }
        }
        if cursor >= text.len() {
            at = (rows.len() - 1, column);
        }
        (rows, at)
    }

    /// `──────── plan mode ─`
    fn rule(width: usize, marks: &[String], style: Style) -> Line<'static> {
        let text = if marks.is_empty() {
            String::new()
        } else {
            format!(" {} ─", marks.join(", "))
        };
        let line = "─".repeat(width.saturating_sub(text.chars().count()));
        Line::styled(format!("{line}{text}"), style)
    }

    /// The run and the step it is at, then the first queued message.
    fn progress(app: &App, width: usize) -> Vec<Line<'static>> {
        let status = &app.status;
        let mut spans = Vec::new();
        if status.cancelling {
            spans.push(Span::styled(" Stopping after this step", WAITS));
        } else if let Some(secs) = status.stalled_secs {
            let quiet = RateLimit::span(secs * 1000);
            spans.push(Span::styled(format!(" Nothing new for {quiet}"), WAITS));
        } else if status.running {
            spans.push(Span::styled(" Working", ACCENT));
        }
        if let Some((step, text)) = Self::step(app) {
            let gap = if spans.is_empty() { " " } else { GAP };
            spans.push(Span::raw(format!("{gap}{step}  ")));
            let used: usize = spans.iter().map(Span::width).sum();
            let room = width.saturating_sub(used + 1);
            spans.push(Span::styled(LineHelpers::cut(&text, room), DIM));
        }
        let mut lines = Vec::new();
        if !spans.is_empty() {
            lines.push(Line::from(spans));
        }
        if let Some(first) = app.queue.first() {
            let more = match app.queue.len() {
                1 => String::new(),
                n => format!(" (+{})", n - 1),
            };
            let text = format!(" Next{more}: {}", QueueLines::line(first));
            lines.push(Line::styled(LineHelpers::cut(&text, width), DIM));
        }
        lines
    }

    /// `Step 2 of 3` and its text; `None` without steps or when all are done.
    fn step(app: &App) -> Option<(String, String)> {
        let at = app
            .todos
            .iter()
            .position(|i| i.status == TodoStatus::InProgress)
            .or_else(|| app.todos.iter().position(|i| i.status != TodoStatus::Done))?;
        let text = app.todos.get(at)?.text.clone();
        Some((format!("Step {} of {}", at + 1, app.todos.len()), text))
    }

    /// The `@` picker: matching files above the message.
    fn mention(app: &App, width: usize) -> Vec<Line<'static>> {
        let Some(picker) = app.mention.as_ref().filter(|m| !m.items.is_empty()) else {
            return Vec::new();
        };
        let selected = picker.selected.min(picker.items.len() - 1);
        let skip = (selected + 1).saturating_sub(MENTION_ROWS);
        let mut lines = vec![Line::styled(" Attach a file", DIM)];
        for (at, path) in picker
            .items
            .iter()
            .enumerate()
            .skip(skip)
            .take(MENTION_ROWS)
        {
            let (mark, style) = if at == selected {
                ("›", ACCENT.add_modifier(Modifier::BOLD))
            } else {
                (" ", Style::new())
            };
            let path = LineHelpers::cut(path, width.saturating_sub(4));
            lines.push(Line::styled(format!(" {mark} {path}"), style));
        }
        lines
    }

    /// The keys that work now (or a message) at the left, the model and its use at the
    /// right. The right side gives way first.
    fn bottom(app: &App, width: usize) -> Line<'static> {
        let (mut hints, style) = Self::hints(app);
        let mut right = Self::use_parts(app);
        let length = |parts: &[String], gap: usize| {
            let text: usize = parts.iter().map(|p| p.chars().count()).sum();
            text + gap * parts.len().saturating_sub(1)
        };
        // A free column at each end, and a gap between the two sides.
        while !right.is_empty()
            && length(&hints, GAP.len()) + GAP.len() + length(&right, 2) + 2 > width
        {
            right.remove(0);
        }
        while hints.len() > 1 && length(&hints, GAP.len()) + 2 > width {
            hints.pop();
        }
        let left = LineHelpers::cut(&hints.join(GAP), width.saturating_sub(2));
        let right = right.join("  ");
        let gap = width.saturating_sub(left.chars().count() + right.chars().count() + 2);
        Line::from(vec![
            Span::styled(format!(" {left}"), style),
            Span::raw(" ".repeat(gap)),
            Span::styled(right, DIM),
        ])
    }

    fn hints(app: &App) -> (Vec<String>, Style) {
        let hints = |list: &[&str]| (list.iter().map(ToString::to_string).collect(), DIM);
        if let Some(flash) = &app.flash {
            return (vec![flash.clone()], WAITS);
        }
        let empty = app.input.text().is_empty();
        if app.secret.is_some() {
            return hints(&["Enter save", "Esc cancel"]);
        }
        if let Some(panel) = app.panel() {
            return if panel.approval.is_some() {
                hints(&[
                    "↑↓ choose",
                    "Enter confirm",
                    "Esc decide later",
                    "PgUp scroll",
                ])
            } else if app.overlay.is_some() {
                hints(&["↑↓ choose", "Enter confirm", "Esc close", "PgDn scroll"])
            } else {
                hints(&["↑↓ choose", "Enter confirm", "Esc close"])
            };
        }
        if let Some(overlay) = &app.overlay {
            let esc = if overlay.back.is_some() {
                "Esc back"
            } else {
                "Esc close"
            };
            return match overlay.picked() {
                None => hints(&["↑↓ scroll", esc]),
                Some((_, item)) if item.act.is_some() => hints(&["↑↓ choose", "Enter do it", esc]),
                Some((kind, _)) => hints(&["↑↓ choose", Self::pick_verb(kind), esc]),
            };
        }
        if let Some(sheet) = &app.sheet {
            return match sheet.kind {
                SheetKind::Models if sheet.choice.is_some() => hints(&[
                    "↑↓ model",
                    "←→ effort",
                    "Enter use",
                    "Esc close",
                    "type to filter",
                ]),
                SheetKind::Models => {
                    hints(&["↑↓ model", "Enter use", "Esc close", "type to filter"])
                }
                SheetKind::Permissions => hints(&["↑↓ choose", "Enter use", "Esc close"]),
                SheetKind::Context => {
                    hints(&["↑↓ choose", "Space on or off", "Enter open", "Esc close"])
                }
            };
        }
        if let Some(search) = &app.search {
            let found = if search.found.is_some() {
                "Enter use it"
            } else {
                "no match"
            };
            let query = format!("Search earlier messages: {}", search.query);
            let (mut list, style) = hints(&[found, "Ctrl+R older", "Esc cancel"]);
            list.insert(0, query);
            return (list, style);
        }
        match app.view {
            View::Threads if app.on_worker() => hints(&[
                "↑↓ choose",
                "/ answer, message, stop",
                "Enter open",
                "Tab chat",
            ]),
            View::Threads => hints(&[
                "↑↓ choose",
                "Enter open",
                "/ rename, archive, delete",
                "Tab chat",
            ]),
            View::Changes if app.changes.files.is_empty() => {
                hints(&["/ menu", "Tab threads", "Esc chat"])
            }
            View::Changes => hints(&[
                "↑↓ file",
                "PgUp PgDn scroll",
                "Enter review, apply or undo",
                "/ menu",
                "Tab threads",
            ]),
            View::Chat if app.menu_open() => {
                hints(&["↑↓ choose", "Enter run", "Tab complete", "Esc close"])
            }
            View::Chat if app.key_context().mention => {
                hints(&["↑↓ choose", "Enter attach", "Esc close"])
            }
            View::Chat if app.telling() => hints(&["Enter refuse and send", "Esc back"]),
            View::Chat if app.request.is_some() => hints(&["Esc answer", "Enter queue", "/ menu"]),
            View::Chat => {
                if let Some(usage) = Self::usage(app) {
                    return (vec![usage], DIM);
                }
                let next = if app.on_start() {
                    "Tab threads"
                } else {
                    "Tab changes"
                };
                match (app.status.running, empty) {
                    (true, _) => {
                        let enter = if app.run_reads_messages() {
                            "Enter send"
                        } else {
                            "Enter queue"
                        };
                        hints(&["Esc stop", enter, "/ menu", next])
                    }
                    (false, false) => hints(&["Enter send", "Shift+Enter new line", next]),
                    (false, true) if app.key_context().start => {
                        if app.recent_cursor.is_some() {
                            hints(&["Enter open", "↑↓ recent", "/ menu", "? keys"])
                        } else {
                            hints(&["Enter send", "↓ recent threads", "/ menu", "? keys"])
                        }
                    }
                    (false, true) => hints(&["Enter send", "/ menu", next, "? keys"]),
                }
            }
        }
    }

    fn pick_verb(kind: PickKind) -> &'static str {
        match kind {
            PickKind::Findings | PickKind::ReviewFindings => "Enter show the code",
            PickKind::Rewind => "Enter continue from it",
            PickKind::Components => "Enter start a thread there",
            PickKind::Queue => "Enter answer",
            PickKind::Requests => "Enter accept or dismiss",
            PickKind::Grants => "Enter forget it",
            PickKind::TerminalSetup => "Enter add it",
        }
    }

    /// How to go on with the command being typed.
    fn usage(app: &App) -> Option<String> {
        let line = app.input.text().strip_prefix('/')?;
        let name = line.split_whitespace().next()?;
        if let Some(custom) = app.custom.find(name) {
            return Some(custom.usage());
        }
        MenuHelpers::spec(line).map(|spec| spec.usage())
    }

    /// What the bottom line shows at the right; the first part goes first.
    fn use_parts(app: &App) -> Vec<String> {
        let Status {
            model,
            gate_off,
            priced,
            ..
        } = &app.status;
        let mut parts = Vec::new();
        if app.stashed > 0 {
            parts.push(format!("{} drafts kept (Ctrl+S)", app.stashed));
        }
        if app.view != View::Chat || app.overlay.is_some() || app.sheet.is_some() {
            return parts;
        }
        // First, so that a narrow terminal drops it before the rest.
        if let Some(tokens) = Self::token_use(app) {
            parts.insert(0, tokens);
        }
        if gate_off.is_some() {
            parts.push("checks off".to_string());
        }
        parts.push(model.clone());
        parts.extend(Self::speed(app));
        parts.extend(Self::context_use(app));
        if let Some((provider, model)) = priced {
            let cost = PriceTable::current().estimate(provider, model, app.transcript.tokens.usage);
            if cost.tokens_reported && app.transcript.tokens.context > 0 {
                let label = cost.label();
                parts.push(label.strip_suffix(" est.").unwrap_or(&label).to_string());
            }
        }
        parts
    }

    /// `↑210k ↓8.0k`: the tokens the thread sent (cached ones too) and got, all calls.
    fn token_use(app: &App) -> Option<String> {
        let usage = app.transcript.tokens.usage;
        let sent = usage.all_input(app.transcript.provider);
        (sent + usage.output_tokens > 0).then(|| {
            format!(
                "↑{} ↓{}",
                Self::short_number(sent),
                Self::short_number(usage.output_tokens)
            )
        })
    }

    /// `42 tok/s`: the average output speed of the thread's model calls.
    fn speed(app: &App) -> Option<String> {
        LineHelpers::speed(app.transcript.tokens.speed)
    }

    /// `13k of 150k`: the last call's tokens, and where older turns are shortened.
    pub fn context_use(app: &App) -> Option<String> {
        let used = app.transcript.tokens.context;
        (used > 0).then(|| match app.status.compact_at {
            0 => Self::short_number(used),
            limit => format!(
                "{} of {}",
                Self::short_number(used),
                Self::short_number(limit)
            ),
        })
    }

    fn short_number(n: u64) -> String {
        match n {
            0..1_000 => n.to_string(),
            1_000..10_000 => format!("{:.1}k", n as f64 / 1_000.0),
            10_000..1_000_000 => format!("{}k", n / 1_000),
            _ => format!("{:.1}M", n as f64 / 1_000_000.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::diff::{ChangedFile, Changes};
    use crate::tui::state::PickItem;
    use crate::tui::transcript::{Entry, ToolEntry, ToolStatus};
    use crate::tui::tree::{ThreadGroup, TreeRow};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn sized(app: &App, width: u16, height: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| Render::draw(f, app)).unwrap();
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| {
                let row: String = (0..width).map(|x| buffer[(x, y)].symbol()).collect();
                row.trim_end().to_string()
            })
            .collect()
    }

    fn screen(app: &App) -> String {
        sized(app, 96, 28).join("\n")
    }

    fn shows(text: &str, wants: &[&str]) {
        for want in wants {
            assert!(text.contains(want), "missing `{want}` in:\n{text}");
        }
    }

    fn app() -> App {
        let mut app = App::default();
        let row = |id: &str, label: &str, group| TreeRow {
            id: id.into(),
            depth: 0,
            label: label.into(),
            group,
            waits: group == ThreadGroup::Needs,
            reason: String::new(),
            age: "3h ago".into(),
            place: "src".into(),
            swarm: None,
        };
        app.set_threads(
            vec![
                row("t2", "Sign webhooks", ThreadGroup::Needs),
                row("t1", "Fix the parser", ThreadGroup::Recent),
            ],
            Some("t1"),
        );
        app.status = Status {
            model: "claude-opus-5-5".into(),
            scope: "apps/cli".into(),
            branch: Some("connor/t1".into()),
            thread_id: Some("t1".into()),
            title: "Fix the parser".into(),
            compact_at: 150_000,
            ..Status::default()
        };
        app.transcript.push(Entry::User("add a flag".into()));
        app.transcript.push(Entry::Tool(ToolEntry {
            id: "c1".into(),
            name: "write_file".into(),
            input: r#"{"path":"b/x.txt"}"#.into(),
            status: ToolStatus::Ok,
            result: Some("wrote b/x.txt (+3 -1, 9 bytes)".into()),
        }));
        app.transcript
            .push(Entry::Assistant("Added the flag.".into()));
        app
    }

    #[test]
    fn the_embedded_editor_draws_lines_gutter_status_and_command_line() {
        use crate::tui::embedded::EmbeddedEditor;
        use crate::tui::system::external::{EditRequest, EditTarget};
        let mut app = App::default();
        app.embedded = Some(EmbeddedEditor::new(
            EditRequest {
                target: EditTarget::Spec { folder: "a".into() },
                text: "# A\n\nbody text\n".into(),
            },
            None,
        ));
        let rows = sized(&app, 48, 8);
        let text = rows.join("\n");
        shows(
            &text,
            &["# A", "body text", "NORMAL", "a/.connor.md", ":w save"],
        );

        // A request behind the editor shows in its status line, also when it is narrow.
        app.request = Some(crate::tui::panel::Panel::request(
            crate::tui::panel::RequestInput {
                approval: connor_backend::agent::Approval::Command {
                    argv: vec!["ls".into()],
                },
                scope: "a",
                diff: None,
                focused: true,
            },
        ));
        for (width, want) in [
            (48, "  Connor waits"),
            (60, "  Connor waits for your answer"),
            (96, "  Connor waits for your answer"),
        ] {
            let rows = sized(&app, width, 8);
            assert!(rows[6].starts_with(" NORMAL  a/.connor.md"), "{rows:#?}");
            assert!(rows[6].trim_end().ends_with(want), "{rows:#?}");
            assert!(rows[7].contains(":w save"), "{rows:#?}");
        }
        app.request = None;

        let mut ed = app.embedded.take().unwrap();
        ed.press(editor::vim::Key::Char(':'));
        app.embedded = Some(ed);
        let rows = sized(&app, 48, 8);
        let text = rows.join("\n");
        shows(&text, &["COMMAND"]);
        assert_eq!(rows.last().map(|row| row.trim()), Some(":"));
    }

    #[test]
    fn the_chat_shows_the_title_the_tabs_the_steps_and_the_keys() {
        let mut app = app();
        app.changes = Changes {
            files: vec![ChangedFile::default(), ChangedFile::default()],
            ..Changes::default()
        };
        let opus = ("anthropic".to_string(), "claude-opus-5-5".to_string());
        app.status.priced = Some(opus);
        app.transcript.tokens.context = 13_400;
        app.transcript.tokens.usage.output_tokens = 8_000;
        app.transcript.tokens.usage.cache_read_tokens = 210_000;
        app.transcript.tokens.speed.add(8_000, 190_000);
        let rows = sized(&app, 110, 28);
        assert!(
            rows[27].ends_with("↑210k ↓8.0k  claude-opus-5-5  42 tok/s  13k of 150k  ~$0.20"),
            "{rows:#?}"
        );
        let rows = sized(&app, 96, 28);
        assert!(rows[0].starts_with(" Fix the parser"), "{rows:#?}");
        assert!(
            rows[0].ends_with("Chat   Changes 2   Threads: 1 waiting"),
            "{rows:#?}"
        );
        assert_eq!(rows[2], " add a flag");
        assert_eq!(rows[4], " Edited b/x.txt  +3 −1");
        assert_eq!(rows[6], " Added the flag.");
        assert_eq!(rows[25], " › Message Connor");
        assert!(
            rows[27].starts_with(" Enter send   / menu   Tab changes   ? keys"),
            "{rows:#?}"
        );
        assert!(
            rows[27].ends_with("claude-opus-5-5  42 tok/s  13k of 150k  ~$0.20"),
            "{rows:#?}"
        );
        let rows = sized(&app, 80, 24);
        assert!(
            rows[23].ends_with("? keys       42 tok/s  13k of 150k  ~$0.20"),
            "{rows:#?}"
        );
        // A narrow terminal keeps the keys and the cost.
        let rows = sized(&app, 60, 24);
        assert!(rows[0].ends_with("Chat  2 files  1 waits"), "{rows:#?}");
        assert!(rows[23].contains("? keys"), "{rows:#?}");
        assert!(rows[23].ends_with("~$0.20"), "{rows:#?}");
    }

    #[test]
    fn a_cli_instance_shows_no_cost_and_checks_that_are_off_are_said() {
        let mut app = app();
        app.status.priced = Some(("cli:claude".into(), "default".into()));
        app.status.gate_off = Some("repo not trusted".into());
        app.transcript.tokens.context = 5;
        let text = screen(&app);
        assert!(text.contains("checks off  claude-opus-5-5"), "{text}");
        assert!(!text.contains('$'), "{text}");
    }

    #[test]
    fn a_request_is_docked_and_waits_while_the_user_types() {
        use crate::tui::panel::{Attention, Panel, RequestInput};
        let mut app = app();
        app.request = Some(Panel::request(RequestInput {
            approval: connor_backend::agent::Approval::Write {
                path: "b/x.txt".into(),
                reason: String::new(),
            },
            scope: "a",
            diff: Some("+hello\n"),
            focused: true,
        }));
        for (width, height) in [(96, 28), (60, 24)] {
            shows(
                &sized(&app, width, height).join("\n"),
                &[
                    "edit a file outside a",
                    "b/x.txt  +1 −0",
                    "+ hello",
                    "› 1  Allow this edit",
                    "Esc decide later",
                    "Added the flag.",
                ],
            );
        }
        app.request.as_mut().unwrap().attention = Attention::Later;
        let text = screen(&app);
        assert!(text.contains("Connor waits for your answer"), "{text}");
        assert!(!text.contains("Allow this edit"), "{text}");
        app.request.as_mut().unwrap().attention = Attention::Telling;
        assert!(screen(&app).contains("Tell Connor what to do instead"));
    }

    #[test]
    fn the_menu_opens_above_the_message_and_moves_nothing_else() {
        let mut app = app();
        app.input.restore("/".into());
        for (width, height) in [(96, 28), (60, 24), (60, 16)] {
            let rows = sized(&app, width, height);
            let row = |text: &str| rows.iter().position(|r| r.contains(text));
            shows(
                &rows.join("\n"),
                &[
                    "Added the flag.",
                    "commands ─",
                    "› Model",
                    "claude-opus-5-5",
                    "more: keep typing, or press ↓",
                    "Enter run",
                ],
            );
            let line = row(" › /").unwrap();
            assert!(row("› Model") < Some(line), "{rows:#?}");
            // The list keeps its height and the message its row while the list gets short.
            app.input.restore("/undo".into());
            let after = sized(&app, width, height);
            assert_eq!(after[line], " › /undo", "{after:#?}");
            assert_eq!(
                after[..row("commands ─").unwrap()],
                rows[..row("commands ─").unwrap()]
            );
            assert!(after.iter().any(|r| r.contains("/rewind")), "{after:#?}");
            assert!(after.iter().all(|r| !r.contains("/fork")), "{after:#?}");
            app.input.restore("/".into());
        }
        app.input.restore("/zzz".into());
        shows(&screen(&app), &["Nothing matches", "Added the flag."]);
        app.input.restore("/".into());
        app.flash = Some("unknown command `/x`".into());
        assert!(screen(&app).contains("unknown command `/x`"));
        // While arguments are typed the bottom line shows what goes there.
        app.flash = None;
        app.input.restore("/new ".into());
        assert!(screen(&app).contains("/new [goal]"));
    }

    #[test]
    fn the_menu_scrolls_to_every_command_and_never_wraps_a_name() {
        let mut app = app();
        app.input.restore("/".into());
        app.status.permission = "auto".into();
        let rows = sized(&app, 60, 24);
        let long = rows.iter().find(|r| r.contains("/permissions")).unwrap();
        assert!(long.contains("…  most things"), "{rows:#?}");
        let count = app.menu_rows().len();
        for at in 0..count {
            let rows = sized(&app, 60, 24);
            let picked = rows.iter().filter(|r| r.starts_with(" › ")).count();
            assert_eq!(picked, 2, "the command {at} and the message: {rows:#?}");
            app.move_popup(1);
        }
        shows(&sized(&app, 60, 24).join("\n"), &["› Quit Connor"]);
    }

    #[test]
    fn a_menu_opened_in_changes_keeps_the_changes_on_screen() {
        let mut app = app();
        app.changes.files = vec![ChangedFile {
            path: "b/x.txt".into(),
            ..ChangedFile::default()
        }];
        app.over = Some(View::Changes);
        app.input.restore("/".into());
        let text = screen(&app);
        shows(&text, &["b/x.txt", "› Model"]);
        assert!(!text.contains("Added the flag."), "{text}");
    }

    #[test]
    fn plan_mode_steps_and_the_queue_show_above_the_message() {
        use connor_backend::agent::TodoItem;
        let mut app = app();
        app.status.plan = true;
        app.status.running = true;
        let item = |text: &str, status| TodoItem {
            text: text.into(),
            status,
        };
        app.todos = vec![
            item("read the parser", TodoStatus::Done),
            item("add the flag", TodoStatus::InProgress),
            item("run the tests", TodoStatus::Pending),
        ];
        for (id, text) in [(0, "then run the tests"), (1, "and lint")] {
            app.queue.push(connor_backend::agent::QueuedMessage {
                id,
                text: text.into(),
                from: connor_backend::agent::QueuedFrom::User,
                lead: None,
                call: None,
                queued_ms: 0,
            });
        }
        shows(
            &screen(&app),
            &[
                " plan mode, Shift+Tab ends it ─",
                "Working   Step 2 of 3  add the flag",
                "Next (+1): then run the tests",
                "Esc stop",
                "Enter queue",
            ],
        );
        // A run of an API thread reads the message; an agent CLI cannot.
        app.status.priced = Some(("cli:claude".into(), "default".into()));
        shows(&screen(&app), &["Enter queue"]);
        app.status.priced = Some(("anthropic".into(), "m".into()));
        shows(&screen(&app), &["Enter send"]);
        app.todos[1].status = TodoStatus::Done;
        app.todos[2].status = TodoStatus::Done;
        app.status.cancelling = true;
        let text = screen(&app);
        assert!(text.contains("Stopping after this step"), "{text}");
        assert!(!text.contains("Step 3"), "{text}");
    }

    #[test]
    fn search_files_and_kept_drafts_show() {
        let mut app = app();
        app.search = Some(crate::tui::history::HistorySearch {
            query: "pars".into(),
            found: Some("fix the parser".into()),
            ..Default::default()
        });
        shows(
            &screen(&app),
            &["Search earlier messages: pars   Enter use it"],
        );
        app.search = None;
        app.input.restore("see @ma".into());
        app.mention = Some(crate::tui::mention::MentionPicker {
            start: 4,
            query: "ma".into(),
            items: vec!["src/main.rs".into(), "Makefile".into()],
            selected: 1,
        });
        app.stashed = 2;
        shows(
            &screen(&app),
            &[
                "Attach a file",
                "src/main.rs",
                "› Makefile",
                "2 drafts kept",
            ],
        );
    }

    #[test]
    fn the_thread_list_and_the_start_screen_offer_threads() {
        let mut app = app();
        app.view = View::Threads;
        let text = screen(&app);
        shows(
            &text,
            &[
                "› Type to find a thread",
                "Needs you",
                "Sign webhooks",
                "› Fix the parser",
                "src, 3h ago",
                "+ New thread",
            ],
        );
        app.view = View::Chat;
        app.status = Status {
            scope: "src".into(),
            model: "m".into(),
            ..Status::default()
        };
        app.transcript = Default::default();
        let rows = sized(&app, 60, 24);
        shows(
            &rows.join("\n"),
            &[
                "What should Connor work on?",
                "It can edit files in src",
                "Sign webhooks",
                "Describe a change or ask a question",
                "Enter send   ↓ recent threads",
            ],
        );
        assert!(!rows.join("\n").contains("› Sign"), "nothing is chosen");
        app.move_recent(1);
        shows(
            &sized(&app, 60, 24).join("\n"),
            &["› Sign webhooks", "Enter open   ↑↓ recent"],
        );
        app.move_recent(-1);
        assert_eq!(app.recent_cursor, None);
        assert!(rows[0].ends_with("Chat  1 waits"), "{rows:#?}");
    }

    #[test]
    fn a_window_starts_under_the_top_bar_and_keeps_the_picked_row_on_screen() {
        let mut app = app();
        let lines: Vec<String> = (0..60).map(|n| format!("line {n}")).collect();
        let items = (0..30).map(|n| PickItem::new(n * 2, "")).collect();
        app.overlay = Some(Overlay::new("Findings", lines).with_picks(PickKind::Findings, items));
        let rows = sized(&app, 60, 24);
        assert_eq!(
            (rows[2].as_str(), rows[4].as_str()),
            (" Findings", " › line 0")
        );
        app.move_cursor(20);
        let rows = sized(&app, 60, 24);
        assert_eq!(rows[2], " Findings");
        assert!(rows.contains(&" › line 40".to_string()), "{rows:#?}");
        assert!(rows.contains(&"   line 41".to_string()), "{rows:#?}");
        app.overlay = Some(Overlay::new(
            "Help",
            vec!["  a long line that wraps".into(); 40],
        ));
        app.move_cursor(3);
        let rows = sized(&app, 20, 24);
        assert_eq!(rows[4], "     a long line");
        app.move_cursor(99);
        let rows = sized(&app, 20, 24);
        assert!(
            !rows[21].is_empty(),
            "the end stays at the bottom: {rows:#?}"
        );
    }

    #[test]
    fn a_long_message_wraps_and_keeps_its_cursor() {
        let (rows, at) = Render::input_rows("abcdef\ng", 8, 4);
        assert_eq!((rows.join("|"), at), ("abcd|ef|g".to_string(), (2, 1)));
        let (rows, at) = Render::input_rows("abcd", 2, 4);
        assert_eq!((rows.len(), at), (1, (0, 2)));
    }
}
