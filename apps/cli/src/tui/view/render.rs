//! Draws [`App`] into a frame. Reads state only.
//!
//! Every screen has the same rows: the top bar, the view (or the window or list open over
//! it), what is docked at the bottom (the message, or a choice), and one line that shows
//! the keys that work now.

use connor_backend::agent::{CliThreadRecord, TodoStatus};
use connor_backend::llm::{CostEstimate, PriceTable, RateLimit};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::init_run_view::InitRunView;
use super::lines::LineHelpers;
use super::palette::{
    ACCENT, BAD, BOLD, CHOSEN, CODE, DIM, GOOD, OPEN_LABEL, Palette, WAITS, WAITS_LABEL,
};
use super::panel_view::PanelView;
use super::trace_view::TraceView;
use crate::tui::diff::DiffHelpers;
use crate::tui::keys::View;
use crate::tui::menu::MenuHelpers;
use crate::tui::panel::Panel;
use crate::tui::queue::QueueLines;
use crate::tui::sheet::{SheetHelpers, SheetItem, SheetKind, SheetLines, SheetRow};
use crate::tui::state::{App, Focus, Overlay, PickKind, Status};

/// The top bar.
const TOP: usize = 1;
/// The workspace row and the keys, at the bottom.
const FOOT: usize = 2;
/// Rows the view keeps above a panel.
const MIN_BODY: usize = 3;
/// Rows of the `/` menu, with the one that counts the rest.
const MENU_ROWS: usize = 8;
/// Files the `@` picker shows at most.
const MENTION_ROWS: usize = 8;
/// Rows a long message takes at most.
const INPUT_ROWS: usize = 6;
/// Below this height the blank row above the workspace row goes away.
const ROOMY: usize = 20;
/// Below this width the tabs get short.
const NARROW: usize = 80;
/// The recent threads of the start screen take at most this width.
const RECENT_WIDTH: usize = 80;
/// The mark of a run turns: one picture per `SPIN_MS` milliseconds.
const SPIN: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const SPIN_MS: u128 = 120;
/// Between two hints or two values of the bottom line.
const GAP: &str = "   ";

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
        let room = height.saturating_sub(TOP + dock.lines.len() + FOOT);
        let mut lines = vec![Self::top(app, width)];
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
            // A long message takes the workspace row too.
            Some(rows) if rows.len() > 1 => {
                let rest = rows[1..].join(" ");
                let rest = LineHelpers::cut(&rest, width.saturating_sub(2));
                lines.extend([&rows[0], &rest].map(|l| Line::styled(format!(" {l}"), WAITS)));
            }
            _ => lines.extend([
                Self::workspace(&app.status, width),
                Self::bottom(app, width),
            ]),
        }
        let whole = Rect {
            height: area.height,
            ..area
        };
        for (y, line) in (0..whole.height).zip(lines.iter()) {
            frame.render_widget(
                line,
                Rect {
                    y,
                    height: 1,
                    ..whole
                },
            );
            if matches!(app.view, View::Chat) && (TOP..docked_at).contains(&usize::from(y)) {
                Self::file_links(frame.buffer_mut(), (y, line), &app.status.directory);
            }
        }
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
        height.saturating_sub(TOP + Self::dock(app, width, height).lines.len() + FOOT)
    }

    /// Where the agent works: the folder, the branch, and whether it is a worktree. A
    /// narrow terminal drops the last one.
    fn workspace(status: &Status, width: usize) -> Line<'static> {
        let kind = match (&status.branch, status.worktree) {
            (None, _) => "",
            _ if width < NARROW => "",
            (_, true) => "  worktree",
            (_, false) => "  main checkout",
        };
        let width = width.saturating_sub(kind.len());
        let branch = status.branch.as_deref().unwrap_or_default();
        let gap = if branch.is_empty() { "" } else { "  ⎇ " };
        let space = width.saturating_sub(1 + Span::raw(gap).width());
        let branch_width = Span::raw(branch).width().min(space / 2);
        let tail = |text: &str, limit: usize| {
            if Span::raw(text).width() <= limit {
                return text.to_string();
            }
            if limit == 0 {
                return String::new();
            }
            let mut used = 1;
            let mut start = text.len();
            for (i, ch) in text.char_indices().rev() {
                used += Span::raw(ch.encode_utf8(&mut [0; 4]) as &str).width();
                if used > limit {
                    break;
                }
                start = i;
            }
            format!("…{}", &text[start..])
        };
        let path = tail(&status.directory, space - branch_width);
        let remaining = space.saturating_sub(Span::raw(&path).width());
        Line::from(vec![
            Span::styled(format!(" {path}"), CODE),
            Span::styled(format!("{gap}{}", tail(branch, remaining)), ACCENT),
            Span::styled(kind, DIM),
        ])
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
            (0, _) => "Fleet".to_string(),
            (n, true) => format!("{n} waits"),
            (n, false) => format!("Fleet: {n} waiting"),
        };
        let mut tabs = vec![(View::Chat, "Chat".to_string())];
        if !app.on_start() {
            tabs.push((View::Changes, changes));
        }
        tabs.push((View::Threads, threads));
        let gap = if narrow { "  " } else { GAP };
        let used: usize = tabs
            .iter()
            .map(|(_, text)| LineHelpers::cells(text) + gap.len())
            .sum();
        let title = match app.status.title.as_str() {
            "" => "Connor",
            title => title,
        };
        let room = width.saturating_sub(used + 2);
        let mut spans = vec![Span::styled(
            format!(
                " {}",
                LineHelpers::pad(&LineHelpers::cut(title, room), room)
            ),
            BOLD,
        )];
        // A filled label takes one blank of the gap at each side, so nothing moves.
        let mut blanks = gap.len();
        for (view, text) in tabs {
            let label = if view == app.shown() {
                Some(OPEN_LABEL)
            } else if view == View::Threads && waiting > 0 {
                Some(WAITS_LABEL)
            } else {
                None
            };
            if let Some(label) = label {
                // Two labels side by side keep one blank between them.
                let pad = usize::from(blanks > 1);
                spans.push(Span::raw(" ".repeat(blanks - pad)));
                spans.push(Span::styled(format!("{:pad$}{text} ", ""), label));
                blanks = gap.len() - 1;
            } else {
                spans.push(Span::raw(" ".repeat(blanks)));
                spans.push(Span::styled(text, DIM));
                blanks = gap.len();
            }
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

    /// Add OSC 8 after layout. Each cell must work on its own during partial redraws.
    fn file_links(
        buffer: &mut ratatui::buffer::Buffer,
        (y, line): (u16, &Line<'_>),
        directory: &str,
    ) {
        use ratatui::buffer::{CellDiffOption, CellWidth};
        let Ok(base) = url::Url::from_directory_path(directory) else {
            return;
        };
        let text = line.to_string();
        let mut link = |offset: usize, label: &str, path: &str| {
            if path.is_empty()
                || path.starts_with(['/', '#'])
                || path.contains(':')
                || path.chars().any(char::is_control)
            {
                return;
            }
            let Ok(uri) = base.join(path) else { return };
            if uri.scheme() != "file" || uri.host_str().is_some() {
                return;
            }
            let mut x = Span::raw(&text[..offset]).width();
            // Share one OSC 8 ID across the label, including partial redraws.
            let open = format!("\x1b]8;id=connor-{y}-{x};{uri}\x1b\\");
            let end = x + Span::raw(label).width();
            while x < end {
                let Ok(col) = u16::try_from(x) else { break };
                let Some(cell) = buffer.cell_mut((col, y)) else {
                    break;
                };
                let Some(width) = std::num::NonZeroU16::new(cell.cell_width()) else {
                    break;
                };
                let symbol = format!("{open}{}\x1b]8;;\x1b\\", cell.symbol());
                cell.set_symbol(&symbol)
                    .set_diff_option(CellDiffOption::ForcedWidth(width));
                x += usize::from(width.get());
            }
        };
        let mut rest = text.as_str();
        while let Some((before, after)) = rest.split_once("](") {
            let Some((path, tail)) = after.split_once(')') else {
                break;
            };
            if let Some((_, label)) = before.rsplit_once('[') {
                link(
                    text.len() - rest.len() + before.len() - label.len(),
                    label,
                    path,
                );
            }
            rest = tail;
        }
        let mut start = 0;
        for span in &line.spans {
            let end = start + span.content.len();
            let path = &text[start..end];
            if span.style == CODE
                && !path.contains(char::is_whitespace)
                && (path.contains('/') || path.contains('.'))
                && !text[end..].starts_with("](")
            {
                link(start, path, path);
            }
            start = end;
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
        } else if app.status.permission == "auto" {
            format!("It works in {scope}. It can also edit most other files without asking.")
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
        // Only while the user moves in them: ↓ opens them, Esc closes them.
        let recents = app.recents();
        if let Some(selected) = app.recent_cursor.filter(|_| !recents.is_empty()) {
            lines.push(Line::raw(""));
            lines.push(Line::styled(" Recent threads", DIM));
            let rows: Vec<_> = recents
                .iter()
                .map(|row| {
                    SheetRow::Item(SheetItem {
                        label: row.label.clone(),
                        hint: if row.waits && !row.reason.is_empty() {
                            format!("{}, {}", row.reason, row.age)
                        } else {
                            row.age.clone()
                        },
                        ..SheetItem::default()
                    })
                })
                .collect();
            let room = height.saturating_sub(lines.len());
            lines.extend(SheetHelpers::lines(&SheetLines {
                rows: &rows,
                selected: Some(selected),
                // On a wide terminal the age stays near its thread.
                width: width.min(RECENT_WIDTH),
                height: room,
                cut_names: false,
                ahead: false,
            }));
        }
        lines
    }

    fn threads(app: &App, width: usize, height: usize) -> Vec<Line<'static>> {
        let mut lines = vec![
            Self::typed(&app.thread_query, "›", "Type to find a thread"),
            Line::raw(""),
        ];
        // What the chosen worker or lead did and used, when the list keeps most of the rows.
        let details = app.thread_details();
        let room = if details.is_empty() || height < 14 {
            0
        } else {
            (details.len() + 1).min(height / 3)
        };
        let list = height.saturating_sub(2 + room);
        lines.extend(SheetHelpers::lines(&SheetLines {
            rows: &app.thread_rows(),
            selected: Some(app.thread_cursor),
            width,
            height: list,
            cut_names: false,
            ahead: false,
        }));
        if room > 0 {
            lines.resize(height - room, Line::raw(""));
            lines.push(Line::styled("─".repeat(width), DIM));
            lines.extend(details.into_iter().take(room - 1).map(|line| {
                let line = line.replace(char::is_control, " ");
                Line::styled(LineHelpers::cut(&format!(" {line}"), width), DIM)
            }));
        }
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
        if let Some(trace) = &view.trace {
            return TraceView::lines(trace, width, height);
        }
        if let Some(run) = &view.init_run {
            return InitRunView(run).lines(width, height);
        }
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
                    CHOSEN
                } else if view.title == "Init" {
                    if line.contains(" → ") {
                        CHOSEN
                    } else if line.contains("index gaps") {
                        WAITS
                    } else if line.starts_with("Stopped") {
                        BAD
                    } else if line.contains(" · ") {
                        ACCENT
                    } else {
                        Style::new()
                    }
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
            GOOD
        } else if line.starts_with('-') {
            BAD
        } else {
            Style::new()
        }
    }

    // ----- the bottom -----

    fn dock(app: &App, width: usize, height: usize) -> Dock {
        let mut dock = match app.focus() {
            Focus::Choice(panel) | Focus::Request(panel) => {
                // A short screen (a phone with its keyboard) is all for the question.
                let keep = if height >= ROOMY {
                    MIN_BODY + 1 + FOOT
                } else {
                    FOOT
                };
                let room = height.saturating_sub(TOP + keep);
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
            // The two rules, the message and the blank row.
            let room = height.saturating_sub(TOP + MIN_BODY + lines.len() + 4 + FOOT);
            lines.push(Self::rule(width, &["commands".to_string()], DIM));
            lines.extend(Self::menu(app, width, room.clamp(1, MENU_ROWS)));
            lines
        } else {
            let progress = Self::progress(app, width);
            let text = Self::input_rows(
                app.input.text(),
                app.input.cursor(),
                width.saturating_sub(4),
            );
            let text = text.0.len().min(INPUT_ROWS);
            // The title of the list, the rule, the message and the blank row.
            let room = height.saturating_sub(TOP + MIN_BODY + progress.len() + text + 3 + FOOT);
            let mut lines = Self::mention(app, width, room.clamp(1, MENTION_ROWS));
            lines.extend(progress);
            lines
        };
        // A draft keeps the keys, so the request says here what it wants.
        if let Some(approval) = app.request.as_ref().and_then(|r| r.approval.as_ref())
            && !app.telling()
        {
            let text = Panel::one_line(approval, &app.status.scope).replace('\n', " ");
            let text = LineHelpers::cut(&text, width.saturating_sub(2));
            lines.push(Line::from(Span::styled(format!(" {text} "), WAITS_LABEL)));
        }
        let mut marks = Vec::new();
        if app.status.plan {
            marks.push("plan mode, Shift+Tab ends it".to_string());
        }
        if app.transcript.scroll > 0 {
            marks.push(format!("{} more below", app.transcript.scroll));
        }
        let style = if app.request.is_some() {
            WAITS
        } else if app.status.plan {
            ACCENT
        } else {
            DIM
        };
        lines.push(Self::message_rule(
            &app.status.runs_on,
            width,
            &marks,
            style,
        ));
        let empty = if app.telling() {
            "Tell Connor what to do instead"
        } else if app.request.is_some() {
            "Connor waits for your answer: Enter shows it"
        } else if app.only_background() {
            "Message Connor; the background work goes on"
        } else if app.status.running && app.run_reads_messages() {
            "Write a message; Connor reads it after this step"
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

        let shell = Self::is_shell(text);
        let mark_style = if shell { BAD } else { ACCENT };
        let (rows, (row, column)) =
            Self::input_rows(text, app.input.cursor(), width.saturating_sub(4));
        let skip = (row + 1).saturating_sub(INPUT_ROWS);
        for (at, text) in rows.into_iter().enumerate().skip(skip).take(INPUT_ROWS) {
            let mark = if at == 0 { " › " } else { "   " };
            let typed = if shell {
                Span::styled(text, BAD)
            } else {
                Span::raw(text)
            };
            lines.push(Line::from(vec![Span::styled(mark, mark_style), typed]));
        }
        Dock {
            lines,
            cursor: Some((3 + column, top + row - skip)),
        }
    }

    /// A line that starts with `!` runs a command in the session, not a message.
    fn is_shell(text: &str) -> bool {
        text.trim_start().starts_with('!')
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
            ahead: false,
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

    /// The text in rows of `width` columns, and the row and column of the cursor (a byte
    /// index).
    fn input_rows(text: &str, cursor: usize, width: usize) -> (Vec<String>, (usize, usize)) {
        let width = width.max(1);
        let mut rows = vec![String::new()];
        let mut column = 0;
        let mut at = (0, 0);
        for (index, c) in text.char_indices() {
            let cells = LineHelpers::columns(c);
            // A character with no width stays with the one before it.
            if column > 0 && cells > 0 && column + cells > width && c != '\n' {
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
                column += cells;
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
        let line = "─".repeat(width.saturating_sub(LineHelpers::cells(&text)));
        Line::styled(format!("{line}{text}"), style)
    }

    /// `─ OpenRouter → openai/gpt-5 ──── plan mode ─`: what runs the thread, at every width.
    /// Without room the model's name is cut, not the provider or the effort.
    fn message_rule(
        runs_on: &[String],
        width: usize,
        marks: &[String],
        style: Style,
    ) -> Line<'static> {
        const ARROW: &str = " → ";
        let count = LineHelpers::cells;
        let right: usize = match marks {
            [] => 0,
            marks => count(&marks.join(", ")) + 3,
        };
        // `─ ` before the text, ` ─` after it.
        let room = width.saturating_sub(right + 4);
        let mut parts = runs_on.to_vec();
        let whole = count(&parts.join(ARROW));
        if let Some(model) = parts.get_mut(1)
            && whole > room
        {
            let rest = whole - count(model);
            *model = LineHelpers::cut(model, room.saturating_sub(rest).max(1));
        }
        let text = LineHelpers::cut(&parts.join(ARROW), room);
        if text.is_empty() {
            return Self::rule(width, marks, style);
        }
        let rest = Self::rule(width.saturating_sub(count(&text) + 3), marks, style);
        let mut spans = vec![Span::styled("─ ", style)];
        // The whole name: a cut one keeps its color.
        let provider = Palette::provider(runs_on.first().map_or("", String::as_str));
        for (at, part) in text.split(ARROW).enumerate() {
            if at == 0 {
                spans.push(Span::styled(part.to_string(), provider));
            } else {
                spans.push(Span::styled(ARROW, DIM));
                spans.push(Span::raw(part.to_string()));
            }
        }
        spans.push(Span::raw(" "));
        spans.extend(rest.spans.into_iter().map(|s| s.style(style)));
        Line::from(spans)
    }

    /// What the run does now and for how long, the step it is at, then the first queued
    /// message.
    fn progress(app: &App, width: usize) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        lines.extend(app.init_run.map(|run| InitRunView::brief(run, width)));
        lines.extend(Self::activity(app, width));
        if app.status.running
            && let Some((step, text)) = Self::step(app)
        {
            let used = LineHelpers::cells(&step) + 3;
            lines.push(Line::from(vec![
                Span::raw(format!(" {step}  ")),
                Span::styled(LineHelpers::cut(&text, width.saturating_sub(used + 1)), DIM),
            ]));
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

    /// `⠹ Running cargo test  12s             run 1m 40s`; `None` without a run. The mark
    /// turns, so a long step does not look like a hang.
    fn activity(app: &App, width: usize) -> Option<Line<'static>> {
        if let Some(start) = &app.startup {
            if start.ready() {
                if !start.queued {
                    return Some(Line::styled(" ✓ Ready", ACCENT));
                }
            } else {
                let elapsed = start.since.elapsed();
                let at = (elapsed.as_millis() / SPIN_MS) as usize % SPIN.len();
                let stage = if start.connected.is_some() {
                    format!("Connecting to {}", start.provider)
                } else {
                    "Preparing worktree".to_owned()
                };
                let queued = if start.queued {
                    " · Message queued"
                } else {
                    ""
                };
                let time = format!("{:.1}s ", elapsed.as_secs_f32());
                let label = LineHelpers::cut(
                    &format!(" {} {stage}{queued}", SPIN[at]),
                    width.saturating_sub(time.len() + 1),
                );
                let gap = width.saturating_sub(LineHelpers::cells(&label) + time.len());
                return Some(Line::from(vec![
                    Span::styled(label, ACCENT),
                    Span::raw(" ".repeat(gap)),
                    Span::styled(time, DIM),
                ]));
            }
        }
        let status = &app.status;
        if !status.running {
            return None;
        }
        let now = status.activity.clone().unwrap_or_default();
        let (text, style) = if status.cancelling {
            ("Stopping after this step".to_string(), WAITS)
        } else if app.request.is_some() {
            ("Waiting for your answer".to_string(), WAITS)
        } else if now.text.is_empty() {
            ("Working".to_string(), ACCENT)
        } else {
            (now.text.replace('\n', " "), ACCENT)
        };
        let (time, time_style) = match status.stalled_secs {
            Some(secs) => (
                format!("  nothing new for {}", RateLimit::span(secs * 1000)),
                WAITS,
            ),
            None if style == ACCENT && now.action.as_secs() > 0 => {
                (format!("  {}", Self::clock(now.action.as_secs())), DIM)
            }
            None => (String::new(), DIM),
        };
        let total = format!("run {}", Self::clock(now.run.as_secs()));
        let count = LineHelpers::cells;
        // The mark, a gap before the total, and a free column at the end.
        let room = width.saturating_sub(count(&time) + count(&total) + 6);
        let text = LineHelpers::cut(&text, room);
        let used = 3 + count(&text) + count(&time);
        let gap = width.saturating_sub(used + count(&total) + 1);
        let at = (now.run.as_millis() / SPIN_MS) as usize % SPIN.len();
        Some(Line::from(vec![
            Span::styled(format!(" {} ", SPIN[at]), style),
            Span::styled(text, style),
            Span::styled(time, time_style),
            Span::raw(" ".repeat(gap)),
            Span::styled(total, DIM),
        ]))
    }

    /// `8s`, `1m 05s`, `2h 03m`.
    pub(crate) fn clock(secs: u64) -> String {
        match secs {
            0..60 => format!("{secs}s"),
            60..3600 => format!("{}m {:02}s", secs / 60, secs % 60),
            _ => format!("{}h {:02}m", secs / 3600, secs % 3600 / 60),
        }
    }

    /// `Step 2 of 3` and its text; `None` when no item is `in_progress`: a list of
    /// `pending` and `done` items is not a step the run is at.
    fn step(app: &App) -> Option<(String, String)> {
        let at = app
            .todos
            .iter()
            .position(|i| i.status == TodoStatus::InProgress)?;
        let text = app.todos.get(at)?.text.clone();
        Some((format!("Step {} of {}", at + 1, app.todos.len()), text))
    }

    /// The `@` picker: its title, then the matching files in exactly `height` rows, so
    /// nothing moves while the user types.
    fn mention(app: &App, width: usize, height: usize) -> Vec<Line<'static>> {
        let Some(picker) = app.mention.as_ref() else {
            return Vec::new();
        };
        let selected = picker.selected.min(picker.items.len().saturating_sub(1));
        let skip = (selected + 1).saturating_sub(height);
        let mut lines = vec![Line::styled(" Attach a file", DIM)];
        for (at, path) in picker.items.iter().enumerate().skip(skip).take(height) {
            let (mark, style) = if at == selected {
                ("›", CHOSEN)
            } else {
                (" ", Style::new())
            };
            let path = LineHelpers::cut(path, width.saturating_sub(4));
            lines.push(Line::styled(format!(" {mark} {path}"), style));
        }
        if picker.items.is_empty() {
            lines.push(Line::styled("   Nothing matches", DIM));
        }
        lines.resize(height + 1, Line::raw(""));
        lines
    }

    /// The keys that work now (or a message) at the left, what the thread used at the
    /// right. The right side gives way first.
    fn bottom(app: &App, width: usize) -> Line<'static> {
        let (mut hints, style) = Self::hints(app);
        let mut right = Self::use_parts(app);
        let length = |parts: &[String], gap: usize| {
            let text: usize = parts.iter().map(|p| LineHelpers::cells(p)).sum();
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
        // More than one hint fits; a single one can be too long.
        if let [only] = hints.as_mut_slice() {
            *only = LineHelpers::cut(only, width.saturating_sub(2));
        }
        let right = right.join("  ");
        let used = length(&hints, GAP.len()) + LineHelpers::cells(&right) + 2;
        let mut spans = vec![Span::raw(" ")];
        for (at, hint) in hints.iter().enumerate() {
            if at > 0 {
                spans.push(Span::raw(GAP));
            }
            let (key, what) = hint.split_at(if style == DIM { Self::keys(hint) } else { 0 });
            spans.push(Span::raw(key.to_string()));
            spans.push(Span::styled(what.to_string(), style));
        }
        spans.push(Span::raw(" ".repeat(width.saturating_sub(used))));
        spans.push(Span::styled(right, DIM));
        Line::from(spans)
    }

    /// The length of the keys a hint starts with: `PgUp PgDn` of `PgUp PgDn scroll`.
    fn keys(hint: &str) -> usize {
        const NAMED: [&str; 6] = ["Enter", "Esc", "Tab", "Space", "PgUp", "PgDn"];
        let is_key = |word: &&str| {
            NAMED.contains(word)
                || word.starts_with("Ctrl+")
                || word.starts_with("Shift+")
                || (!word.is_empty() && word.chars().all(|c| "↑↓←→/?+−".contains(c)))
        };
        let words = hint.split(' ').take_while(is_key);
        words
            .map(|word| word.len() + 1)
            .sum::<usize>()
            .min(hint.len())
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
            if let Some(trace) = &overlay.trace {
                return hints(&trace.hints());
            }
            if let Some(run) = &overlay.init_run {
                return hints(&run.hints());
            }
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
                SheetKind::Providers => hints(&[
                    "↑↓ provider",
                    "Enter models",
                    "Esc close",
                    "type to filter",
                    "Ctrl+R reload",
                ]),
                SheetKind::Models if sheet.choice.is_some() => hints(&[
                    "↑↓ model",
                    "←→ effort",
                    "Enter use",
                    "Esc back",
                    "type to search",
                    "Ctrl+R reload",
                ]),
                SheetKind::Models => hints(&[
                    "↑↓ model",
                    "Enter use",
                    "Esc back",
                    "type to search",
                    "Ctrl+R reload",
                ]),
                SheetKind::Permissions => hints(&["↑↓ choose", "Enter use", "Esc close"]),
                SheetKind::Context => hints(&[
                    "↑↓ choose",
                    "Enter edit",
                    "x remove",
                    "←→ for",
                    "Space on/off",
                    "Esc close",
                ]),
                SheetKind::ContextOwn => {
                    hints(&["↑↓ choose", "Enter open", "Space on/off", "Esc back"])
                }
                SheetKind::ContextHistory => {
                    hints(&["↑↓ choose", "Enter open", "Esc back", "type to filter"])
                }
                SheetKind::ContextText => hints(&["Enter add", "←→ for", "Esc back"]),
                SheetKind::Ask => hints(&["Enter do it", "Esc back"]),
                SheetKind::ContextPin => {
                    hints(&["Enter add", "←→ for", "Esc back", "type to find"])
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
                "/ rename, hide, delete",
                "Tab chat",
            ]),
            View::Changes if app.changes.files.is_empty() => {
                hints(&["/ menu", "Tab fleet", "Esc chat"])
            }
            View::Changes => hints(&[
                "↑↓ file",
                "PgUp PgDn scroll",
                "Enter review, apply or undo",
                "/ menu",
                "Tab fleet",
            ]),
            View::Chat if app.menu_open() => {
                hints(&["↑↓ choose", "Enter run", "Tab complete", "Esc close"])
            }
            View::Chat if app.key_context().mention => {
                hints(&["↑↓ choose", "Enter attach", "Esc close"])
            }
            View::Chat if app.telling() => hints(&["Enter refuse and send", "Esc back"]),
            View::Chat if app.request.is_some() && empty => hints(&["Enter answer", "/ menu"]),
            View::Chat if app.request.is_some() => {
                hints(&["Enter queue, then answer", "Esc answer"])
            }
            View::Chat => {
                if let Some(note) = Self::shell_note(app) {
                    return (vec![note], BAD);
                }
                if let Some(usage) = Self::usage(app) {
                    return (vec![usage], CODE);
                }
                let next = if app.on_start() {
                    "Tab fleet"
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
                        let esc = if app.only_background() {
                            "Esc stop it"
                        } else {
                            "Esc stop"
                        };
                        hints(&[esc, enter, "/ menu", next])
                    }
                    (false, false) => hints(&["Enter send", "Shift+Enter new line", next]),
                    (false, true) if app.key_context().start => {
                        if app.recent_cursor.is_some() {
                            hints(&["Enter open", "↑↓ choose", "Esc close"])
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
            PickKind::Components => "Enter start a thread there",
            PickKind::Queue => "Enter answer",
            PickKind::Requests => "Enter accept or dismiss",
            PickKind::Grants => "Enter forget it",
            PickKind::TerminalSetup => "Enter add it",
        }
    }

    /// What the bottom line says for a `!` line: it runs a command, not a message.
    fn shell_note(app: &App) -> Option<String> {
        let text = app.input.text();
        if !Self::is_shell(text) {
            return None;
        }
        Some(if text.trim_start().starts_with("!!") {
            "!! sends a message that starts with !".to_string()
        } else {
            "! runs a command: Enter runs it, !! sends !".to_string()
        })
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
            gate_off,
            priced,
            cli,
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
        parts.extend(Self::speed(app));
        parts.extend(Self::context_use(app));
        if let Some(micro) = cli.as_ref().and_then(CliThreadRecord::micro_usd) {
            parts.push(CostEstimate::dollars(micro));
        } else if let Some((provider, model)) = priced {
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

    /// `13k of 150k`: the last call's tokens, and where older turns are shortened. For an
    /// agent CLI: its context now, and what it can hold.
    pub fn context_use(app: &App) -> Option<String> {
        let (used, limit) = match &app.status.cli {
            Some(cli) => cli.usage.map(|u| (u.context, u.window))?,
            None => (app.transcript.tokens.context, app.status.compact_at),
        };
        (used > 0).then(|| match limit {
            0 => Self::short_number(used),
            limit => format!(
                "{} of {}",
                Self::short_number(used),
                Self::short_number(limit)
            ),
        })
    }

    pub(crate) fn short_number(n: u64) -> String {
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

    #[test]
    fn file_links_use_the_thread_directory() {
        use ratatui::buffer::{Buffer, CellWidth};
        let lines = LineHelpers::markdown("[open](./sidebar.html) and `sidebar.html`", 80);
        let mut buffer = Buffer::with_lines(lines.clone());
        Render::file_links(&mut buffer, (0, &lines[0]), "/tmp/work tree");
        let code = u16::try_from(lines[0].to_string().rfind("sidebar.html").unwrap()).unwrap();
        for x in (2..6).chain(code..code + 12) {
            let cell = &buffer[(x, 0)];
            let start = if x < 6 { 2 } else { code };
            assert!(cell.symbol().starts_with(&format!(
                "\x1b]8;id=connor-0-{start};file:///tmp/work%20tree/sidebar.html\x1b\\"
            )));
            assert_eq!(cell.cell_width(), 1);
        }
        assert_eq!(buffer[(6, 0)].symbol(), "]");
    }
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

    #[test]
    fn workspace_keeps_suffixes() {
        let mut app = App::default();
        app.status.directory = "/long/working/directory".into();
        app.status.branch = Some("feature/long-branch".into());
        let rows = sized(&app, 32, 24);
        shows(&rows[22], &["…", "directory", "branch"]);
        assert!(!rows[22].contains("checkout"), "{rows:#?}");
        let row = |app: &App| sized(app, 96, 24)[22].clone();
        assert_eq!(
            row(&app),
            " /long/working/directory  ⎇ feature/long-branch  main checkout"
        );
        app.status.worktree = true;
        assert!(row(&app).ends_with("feature/long-branch  worktree"));
        app.status.directory = "/long".repeat(40);
        let long = row(&app);
        shows(&long, &[" …", "feature/long-branch  worktree"]);
        app.status.branch = None;
        assert!(!row(&app).contains("worktree"), "not a Git checkout");
        // A short terminal keeps the row; a long message takes it.
        shows(&sized(&app, 96, 12)[10], &["/long"]);
        app.flash = Some("word ".repeat(30));
        shows(&sized(&app, 96, 12)[10], &["word"]);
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
        let mut app = App {
            embedded: Some(EmbeddedEditor::new(
                EditRequest {
                    target: EditTarget::Spec { folder: "a".into() },
                    text: "# A\n\nbody text\n".into(),
                },
                None,
            )),
            ..App::default()
        };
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
            rows[27].ends_with("↑210k ↓8.0k  42 tok/s  13k of 150k  ~$0.20"),
            "{rows:#?}"
        );
        let rows = sized(&app, 96, 28);
        assert!(rows[0].starts_with(" Fix the parser"), "{rows:#?}");
        assert!(
            rows[0].ends_with("Chat   Changes 2   Fleet: 1 waiting"),
            "{rows:#?}"
        );
        assert_eq!(rows[1], " add a flag");
        assert_eq!(rows[3], " Edited b/x.txt  +3 −1");
        assert_eq!(rows[5], " Added the flag.");
        assert_eq!(rows[24], " › Message Connor");
        assert!(
            rows[27].starts_with(" Enter send   / menu   Tab changes   ? keys"),
            "{rows:#?}"
        );
        assert!(
            rows[27].ends_with("↑210k ↓8.0k  42 tok/s  13k of 150k  ~$0.20"),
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
    fn the_rule_above_the_message_says_what_runs_the_thread_at_every_width() {
        let mut app = app();
        let set = |app: &mut App, parts: &[&str]| {
            app.status.runs_on = parts.iter().map(ToString::to_string).collect();
        };
        set(&mut app, &["Claude (CLI)", "opus", "high"]);
        for width in [40, 60, 96] {
            let rows = sized(&app, width, 24);
            assert!(
                rows[19].starts_with("─ Claude (CLI) → opus → high ─"),
                "{rows:#?}"
            );
            assert_eq!(rows[19].chars().count(), usize::from(width));
        }
        // Little room: the model gives way, and the marks stay.
        app.status.plan = true;
        set(&mut app, &["Anthropic", "claude-opus-5-5", "high"]);
        let rows = sized(&app, 60, 24);
        assert!(rows[19].starts_with("─ Anthropic → c"), "{rows:#?}");
        assert!(rows[19].contains("… → high "), "{rows:#?}");
        assert!(
            rows[19].ends_with("plan mode, Shift+Tab ends it ─"),
            "{rows:#?}"
        );
        assert_eq!(rows[19].chars().count(), 60);
    }

    #[test]
    fn a_cli_thread_shows_what_its_agent_reports() {
        use connor_backend::agent::CliUse;
        let mut app = app();
        app.status.priced = Some(("cli:claude".into(), "default".into()));
        app.transcript.tokens.usage.cache_read_tokens = 210_000;
        app.transcript.tokens.usage.output_tokens = 8_000;
        app.transcript.tokens.speed.add(8_000, 190_000);
        // The sum of a turn's calls is not the size of the context.
        app.transcript.tokens.context = 218_000;
        let mut usage = CliUse {
            context: 21_818,
            window: 1_000_000,
            micro_usd: Some(1_140_000),
        };
        let status = |usage| CliThreadRecord {
            usage: Some(usage),
            ..CliThreadRecord::default()
        };
        app.status.cli = Some(status(usage));
        let text = screen(&app);
        shows(&text, &["↑210k ↓8.0k  42 tok/s  21k of 1.0M  ~$1.14"]);
        // Codex tells no cost.
        usage.micro_usd = None;
        app.status.cli = Some(status(usage));
        let text = screen(&app);
        shows(&text, &["42 tok/s  21k of 1.0M"]);
        assert!(!text.contains('$'), "{text}");
    }

    #[test]
    fn a_cli_instance_shows_no_cost_and_checks_that_are_off_are_said() {
        let mut app = app();
        app.status.priced = Some(("cli:claude".into(), "default".into()));
        app.status.gate_off = Some("repo not trusted".into());
        app.transcript.tokens.context = 5;
        let text = screen(&app);
        assert!(text.contains("checks off"), "{text}");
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
    fn a_bang_line_is_red_and_the_bottom_line_says_it_runs_a_command() {
        let mut app = app();
        app.input.restore("!git status".into());
        let text = screen(&app);
        shows(
            &text,
            &[
                "! runs a command: Enter runs it, !! sends !",
                "› !git status",
            ],
        );
        let mut terminal = Terminal::new(TestBackend::new(96, 28)).unwrap();
        terminal.draw(|f| Render::draw(f, &app)).unwrap();
        let buffer = terminal.backend().buffer();
        let found = (0..28u16).find_map(|y| {
            (0..96u16)
                .find(|x| buffer[(*x, y)].symbol() == "!")
                .map(|x| (x, y))
        });
        assert!(found.is_some(), "the bang is on screen");
        let (x, y) = found.unwrap_or((0, 0));
        assert_eq!(buffer[(x, y)].fg, BAD.fg.unwrap(), "the bang line is red");
        // `!!` sends a message; a plain message keeps its own hints.
        app.input.restore("!!git".into());
        shows(&screen(&app), &["!! sends a message that starts with !"]);
        app.input.restore("hello".into());
        let text = screen(&app);
        shows(&text, &["Enter send"]);
        assert!(!text.contains("runs a command"), "{text}");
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
            app.input.restore("/help".into());
            let after = sized(&app, width, height);
            assert_eq!(after[line], " › /help", "{after:#?}");
            assert_eq!(
                after[..row("commands ─").unwrap()],
                rows[..row("commands ─").unwrap()]
            );
            assert!(after.iter().any(|r| r.contains("/help")), "{after:#?}");
            assert!(after.iter().all(|r| !r.contains("/rewind")), "{after:#?}");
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
                "⠋ Working",
                "run 0s",
                " Step 2 of 3  add the flag",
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
        // An item `pending` is not a step the run is at: only `in_progress` is.
        app.status.cancelling = false;
        app.todos[2].status = TodoStatus::Pending;
        let text = screen(&app);
        assert!(text.contains(" Working"), "{text}");
        assert!(!text.contains("Step "), "{text}");
        // A step left in progress by a run that ended is not shown when no run goes on.
        app.status.running = false;
        app.todos[1].status = TodoStatus::InProgress;
        let text = screen(&app);
        assert!(!text.contains("Step 2"), "{text}");
    }

    #[test]
    fn startup_shows_one_progress_line_until_the_session_is_ready() {
        let mut app = app();
        let (tx, rx) = tokio::sync::watch::channel(false);
        app.startup = Some(crate::tui::state::Startup {
            since: std::time::Instant::now(),
            provider: "codex".into(),
            connected: None,
            queued: true,
        });
        assert!(screen(&app).contains("Preparing worktree · Message queued"));
        app.startup.as_mut().unwrap().connected = Some(rx);
        let text = screen(&app);
        assert!(
            text.contains("Connecting to codex · Message queued"),
            "{text}"
        );
        assert_eq!(text.matches("Message queued").count(), 1);
        tx.send_replace(true);
        assert!(!screen(&app).contains("Message queued"));
        app.startup.as_mut().unwrap().queued = false;
        assert!(screen(&app).contains("✓ Ready"));
    }

    #[test]
    fn a_run_says_what_it_does_and_for_how_long() {
        use crate::tui::view::steps::Activity;
        use std::time::Duration;
        let mut app = app();
        app.status.running = true;
        app.status.activity = Some(Activity {
            text: "Running cargo test --workspace".into(),
            action: Duration::from_secs(12),
            run: Duration::from_millis(100_240),
            waits: false,
        });
        let line = |app: &App, width| {
            let rows = sized(app, width, 24);
            rows.into_iter().find(|r| r.contains("run 1m")).unwrap()
        };
        let row = line(&app, 96);
        assert!(
            row.contains(" Running cargo test --workspace  12s "),
            "{row}"
        );
        assert!(row.ends_with("  run 1m 40s"), "{row}");
        // Little room: the text is cut, the times stay.
        let row = line(&app, 40);
        assert!(row.contains("…  12s  run 1m 40s"), "{row}");
        app.status.stalled_secs = Some(180);
        let row = line(&app, 96);
        assert!(row.contains("--workspace  nothing new for 3 min"), "{row}");
        app.status.stalled_secs = None;
        app.status.cancelling = true;
        assert!(line(&app, 96).contains("Stopping after this step"));
        app.status.running = false;
        assert!(!screen(&app).contains("run 1m"));
        assert_eq!(Render::clock(7_380), "2h 03m");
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
    fn the_file_list_keeps_its_height_and_leaves_room_on_a_short_screen() {
        let mut app = app();
        app.input.restore("see @m".into());
        let files = |count: usize| {
            Some(crate::tui::mention::MentionPicker {
                start: 4,
                query: "m".into(),
                items: (0..count)
                    .map(|n| format!("src/a/long/path/to/some/module/file{n}.rs"))
                    .collect(),
                selected: count.saturating_sub(1),
            })
        };
        for (width, height) in [(96, 28), (60, 16), (30, 24), (30, 12)] {
            let mut at = None;
            for count in [20, 3, 1, 0] {
                app.mention = files(count);
                let rows = sized(&app, width, height);
                let row = |text: &str| rows.iter().position(|r| r.contains(text));
                let message = row("› see @m");
                assert!(message.is_some(), "{width}x{height} {count}: {rows:#?}");
                assert_eq!(*at.get_or_insert(message), message, "{count}: {rows:#?}");
                let chosen = if count == 0 {
                    "Nothing matches"
                } else {
                    "› src/a"
                };
                assert!(row(chosen) > row("Attach a file"), "{rows:#?}");
                assert!(row(chosen) < message, "{rows:#?}");
            }
        }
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
                "Describe a change or ask a question",
                "Enter send   ↓ recent threads",
            ],
        );
        assert!(!rows.join("\n").contains("Recent threads"), "{rows:#?}");
        assert!(
            rows.join("\n").contains("asks before touching"),
            "{rows:#?}"
        );
        app.status.permission = "auto".into();
        let text = sized(&app, 60, 24).join(" ");
        assert!(!text.contains("asks before"), "{text}");
        assert!(text.contains("It can also edit most other"), "{text}");
        app.move_recent(1);
        shows(
            &sized(&app, 60, 24).join("\n"),
            &[
                "Recent threads",
                "› Sign webhooks",
                "Enter open   ↑↓ choose   Esc close",
            ],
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
            (rows[1].as_str(), rows[3].as_str()),
            (" Findings", " › line 0")
        );
        app.move_cursor(20);
        let rows = sized(&app, 60, 24);
        assert_eq!(rows[1], " Findings");
        assert!(rows.contains(&" › line 40".to_string()), "{rows:#?}");
        assert!(rows.contains(&"   line 41".to_string()), "{rows:#?}");
        app.overlay = Some(Overlay::new(
            "Help",
            vec!["  a long line that wraps".into(); 40],
        ));
        app.move_cursor(3);
        let rows = sized(&app, 20, 24);
        assert_eq!(rows[3], "     a long line");
        app.move_cursor(99);
        let rows = sized(&app, 20, 24);
        assert!(
            !rows[20].is_empty(),
            "the end stays at the bottom: {rows:#?}"
        );
    }

    #[test]
    fn a_long_message_wraps_and_keeps_its_cursor() {
        let (rows, at) = Render::input_rows("abcdef\ng", 8, 4);
        assert_eq!((rows.join("|"), at), ("abcd|ef|g".to_string(), (2, 1)));
        let (rows, at) = Render::input_rows("日本a", 6, 4);
        assert_eq!((rows.join("/").as_str(), at), ("日本/a", (1, 0)));
        let (rows, at) = Render::input_rows("abcd", 2, 4);
        assert_eq!((rows.len(), at), (1, (0, 2)));
    }
}
