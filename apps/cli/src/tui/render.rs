//! Draws [`App`] into a frame. Reads state only.

use connor_backend::agent::{Approval, TodoStatus};
use connor_backend::llm::{PriceTable, RateLimit};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};

use super::diff::DiffHelpers;
use super::keys::Focus;
use super::lines::LineHelpers;
use super::queue::QueueLines;
use super::state::{App, SecretPrompt};
use super::transcript::TokenUse;

const THREADS_WIDTH: u16 = 24;
const INPUT_HEIGHT: u16 = 5;
const FOOTER_HEIGHT: u16 = 2;
/// Rows the `/` popup shows at most.
const POPUP_ROWS: usize = 8;
/// Todo items shown above the input at most (Ctrl+T folds the list).
const TODO_ROWS: usize = 6;

pub struct Render;

impl Render {
    pub fn draw(frame: &mut Frame<'_>, app: &App) {
        let [main, todos, input, footer] = Layout::vertical([
            Constraint::Min(3),
            Constraint::Length(Self::todo_height(app)),
            Constraint::Length(INPUT_HEIGHT),
            Constraint::Length(FOOTER_HEIGHT),
        ])
        .areas(frame.area());
        let [threads, transcript] =
            Layout::horizontal([Constraint::Length(THREADS_WIDTH), Constraint::Min(10)])
                .areas(main);
        Self::threads(frame, app, threads);
        Self::transcript(frame, app, transcript);
        Self::todos(frame, app, todos);
        Self::input(frame, app, input);
        Self::footer(frame, app, footer);
        if app.overlay.is_some() {
            Self::overlay(frame, app, main);
        }
        Self::popup(frame, app, main, input);
        Self::mention(frame, app, main, input);
        if let Some(approval) = &app.modal {
            Self::modal(frame, approval, main);
        }
    }

    fn pane(title: String, focused: bool) -> Block<'static> {
        let style = if focused {
            Style::new().fg(Color::Cyan)
        } else {
            Style::new().fg(Color::DarkGray)
        };
        Block::new()
            .borders(Borders::ALL)
            .border_style(style)
            .title(title)
    }

    fn threads(frame: &mut Frame<'_>, app: &App, area: Rect) {
        let current = app.status.thread_id.as_deref();
        let width = usize::from(area.width.saturating_sub(2));
        let items: Vec<ListItem<'_>> = app
            .threads
            .iter()
            .map(|row| {
                let mark = if Some(row.id.as_str()) == current {
                    "●"
                } else {
                    " "
                };
                let indent = "  ".repeat(row.depth.min(4));
                let text = format!("{mark} {indent}{}", row.label);
                let style = if Some(row.id.as_str()) == current {
                    Style::new().add_modifier(Modifier::BOLD)
                } else {
                    Style::new()
                };
                let label = LineHelpers::cut(&text, width);
                // The dimmed detail (age, other scope) takes what the label leaves.
                let room = width.saturating_sub(label.chars().count() + 2);
                let mut spans = vec![Span::styled(label, style)];
                if !row.detail.is_empty() && room > 0 {
                    spans.push(Span::styled(
                        format!("  {}", LineHelpers::cut(&row.detail, room)),
                        Style::new().fg(Color::DarkGray),
                    ));
                }
                ListItem::new(Line::from(spans))
            })
            .collect();
        let focused = app.focus == Focus::Threads;
        let list = List::new(items)
            .block(Self::pane(" Threads ".to_string(), focused))
            .highlight_style(Style::new().add_modifier(Modifier::REVERSED));
        let mut state = ListState::default().with_selected(focused.then_some(app.thread_cursor));
        frame.render_stateful_widget(list, area, &mut state);
    }

    fn transcript(frame: &mut Frame<'_>, app: &App, area: Rect) {
        let focused = app.focus == Focus::Transcript;
        let title = match &app.status.thread_id {
            Some(id) => format!(" Thread {id} "),
            None => " New thread ".to_string(),
        };
        let block = Self::pane(title, focused);
        let inner = block.inner(area);
        let laid = LineHelpers::layout(&app.transcript, usize::from(inner.width));
        let height = usize::from(inner.height);
        let total = laid.lines.len();
        let bottom = total.saturating_sub(height);
        let mut start = bottom.saturating_sub(app.transcript.scroll);
        if focused && let Some(first) = app.transcript.selected.and_then(|i| laid.starts.get(i)) {
            if *first < start {
                start = *first;
            } else if *first >= start + height {
                start = first + 1 - height;
            }
        }
        let visible: Vec<Line<'_>> = laid.lines.into_iter().skip(start).take(height).collect();
        frame.render_widget(Paragraph::new(visible).block(block), area);
    }

    /// Rows of the todo list: none without items, one when folded, else a header and up
    /// to [`TODO_ROWS`] items.
    fn todo_height(app: &App) -> u16 {
        match (app.todos.len(), app.todos_hidden) {
            (0, _) => 0,
            (_, true) => 1,
            (n, false) => (n.min(TODO_ROWS) + 1) as u16,
        }
    }

    /// The model's checklist: a count, then the items around the first unfinished one.
    fn todos(frame: &mut Frame<'_>, app: &App, area: Rect) {
        if area.height == 0 {
            return;
        }
        let width = usize::from(area.width);
        let done = app
            .todos
            .iter()
            .filter(|i| i.status == TodoStatus::Done)
            .count();
        let fold = if app.todos_hidden { "show" } else { "fold" };
        let mut lines = vec![Line::styled(
            LineHelpers::cut(
                &format!("Todo {done}/{} done · Ctrl+T {fold}", app.todos.len()),
                width,
            ),
            Style::new().fg(Color::DarkGray),
        )];
        if !app.todos_hidden {
            let first_open = app
                .todos
                .iter()
                .position(|i| i.status != TodoStatus::Done)
                .unwrap_or(0);
            let start = first_open
                .saturating_sub(1)
                .min(app.todos.len().saturating_sub(TODO_ROWS));
            for item in app.todos.iter().skip(start).take(TODO_ROWS) {
                let style = match item.status {
                    TodoStatus::Done => Style::new().fg(Color::DarkGray),
                    TodoStatus::InProgress => Style::new().add_modifier(Modifier::BOLD),
                    TodoStatus::Pending => Style::new(),
                };
                let text = format!(" {} {}", item.status.mark(), item.text);
                lines.push(Line::styled(LineHelpers::cut(&text, width), style));
            }
        }
        frame.render_widget(Paragraph::new(lines), area);
    }

    /// The `/login` prompt in place of the input: dots, never the key.
    fn secret(frame: &mut Frame<'_>, prompt: &SecretPrompt, area: Rect) {
        let block = Self::pane(format!(" API key for {} (hidden) ", prompt.provider), true)
            .title_bottom(Line::styled(
                " kept in memory for this process only · never saved or logged ",
                Style::new()
                    .fg(Color::DarkGray)
                    .add_modifier(Modifier::ITALIC),
            ));
        let inner = block.inner(area);
        let dots = "•".repeat(prompt.len);
        frame.render_widget(Paragraph::new(Line::raw(dots)).block(block), area);
        let x = inner.x + (prompt.len as u16).min(inner.width.saturating_sub(1));
        frame.set_cursor_position((x, inner.y));
    }

    fn input(frame: &mut Frame<'_>, app: &App, area: Rect) {
        if let Some(prompt) = &app.secret {
            Self::secret(frame, prompt, area);
            return;
        }
        let focused = app.focus == Focus::Input;
        let title = if app.status.running {
            " Message (running… Enter queues) ".to_string()
        } else {
            " Message ".to_string()
        };
        let mut block = Self::pane(title, focused);
        if let Some(first) = app.queue.first() {
            let width = usize::from(area.width.saturating_sub(34)).max(8);
            let more = match app.queue.len() {
                1 => String::new(),
                n => format!(" (+{})", n - 1),
            };
            block = block.title_bottom(Line::styled(
                format!(
                    " queued{more}: {} · /queue lists ",
                    LineHelpers::cut(&QueueLines::line(first), width)
                ),
                Style::new()
                    .fg(Color::DarkGray)
                    .add_modifier(Modifier::ITALIC),
            ));
        }
        let inner = block.inner(area);
        let (row, column) = app.input.cursor_position();
        let height = usize::from(inner.height.max(1));
        let top = (row + 1).saturating_sub(height);
        let lines: Vec<Line<'_>> = app
            .input
            .text()
            .split('\n')
            .skip(top)
            .take(height)
            .map(Line::raw)
            .collect();
        frame.render_widget(Paragraph::new(lines).block(block), area);
        if focused && app.modal.is_none() && app.overlay.is_none() {
            let x = inner.x + (column as u16).min(inner.width.saturating_sub(1));
            let y = inner.y + (row - top) as u16;
            frame.set_cursor_position((x, y));
        }
    }

    fn footer(frame: &mut Frame<'_>, app: &App, area: Rect) {
        let search = app.search.as_ref().map(|search| {
            let found = search.found.as_deref().map_or_else(
                || "no match".to_string(),
                |f| f.lines().next().unwrap_or("").to_string(),
            );
            format!(
                "reverse search `{}`: {found} · Ctrl+R older · Enter use · Esc cancel",
                search.query
            )
        });
        let keys = if let Some(search) = &search {
            search.as_str()
        } else if app.secret.is_some() {
            "type or paste the key · Enter save · Esc cancel · the key is not shown, saved or logged"
        } else if app.modal.is_some() {
            "o allow once · a allow always · d deny"
        } else if app.overlay.is_some() {
            "↑↓ scroll · q/Esc close"
        } else if !app.popup_matches().is_empty() {
            "↑↓ select · Tab complete · Enter run · Esc close"
        } else if app.key_context().mention {
            "↑↓ select · Tab/Enter insert the path · Esc close · @@ types a literal @"
        } else if app.status.running {
            "Enter queue · Esc/Ctrl+C cancel after this step · Tab focus · Ctrl+Q quit"
        } else {
            match app.focus {
                Focus::Input => {
                    "Enter send · / commands · @ files · ! run · ? help · Shift+Tab plan · ↑ history · Ctrl+R search · Ctrl+G editor · Ctrl+S stash · Esc Esc rewind · Alt+Enter newline · Tab focus · Ctrl+Q quit"
                }
                Focus::Threads => {
                    "↑↓ select · Enter open · n new · f fork · c context · Tab focus · q quit"
                }
                Focus::Transcript => {
                    "↑↓ select · Enter expand · c context · n new · f fork · Tab focus · q quit"
                }
            }
        };
        let status = &app.status;
        let usage = &app.transcript.tokens;
        let mut parts = vec![
            status.model.clone(),
            format!("scope `{}`", status.scope),
            status
                .branch
                .as_ref()
                .map_or_else(|| "main tree".to_string(), |b| format!("branch {b}")),
            Self::tokens(status.priced.as_ref(), usage),
        ];
        if let Some(reason) = &status.gate_off {
            parts.insert(0, format!("gate off: {reason}"));
        }
        if let Some(secs) = status.stalled_secs {
            parts.insert(
                0,
                format!("stalled: no events for {}", RateLimit::span(secs * 1000)),
            );
        }
        if status.cancelling {
            parts.insert(0, "cancelling…".to_string());
        }
        if app.stashed > 0 {
            parts.insert(
                0,
                format!("stash {} (Ctrl+S on empty input restores)", app.stashed),
            );
        }
        let width = usize::from(area.width);
        let first = match &app.flash {
            Some(error) if search.is_none() => {
                Line::styled(LineHelpers::cut(error, width), Style::new().fg(Color::Red))
            }
            _ => Line::styled(
                LineHelpers::cut(keys, width),
                Style::new().fg(Color::DarkGray),
            ),
        };
        let lines = vec![
            first,
            Self::status_line(status.plan, &parts.join(" · "), width),
        ];
        frame.render_widget(Paragraph::new(lines), area);
    }

    /// The status parts, after a PLAN badge in plan mode.
    fn status_line(plan: bool, text: &str, width: usize) -> Line<'static> {
        const BADGE: &str = " PLAN ";
        if !plan {
            return Line::from(Span::raw(LineHelpers::cut(text, width)));
        }
        let rest = width.saturating_sub(BADGE.len() + 1);
        Line::from(vec![
            Span::styled(
                BADGE,
                Style::new()
                    .fg(Color::Black)
                    .bg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(format!(" {}", LineHelpers::cut(text, rest))),
        ])
    }

    fn overlay(frame: &mut Frame<'_>, app: &App, area: Rect) {
        let Some(view) = &app.overlay else {
            return;
        };
        let area = Self::centered(area, 90, 90);
        if let Some(nav) = &view.diff {
            DiffHelpers::draw(frame, view, nav, area);
            return;
        }
        let picked = view.picked().map(|(_, item)| item.line);
        // Keep the picked row on screen.
        let height = usize::from(area.height.saturating_sub(2)).max(1);
        let scroll = picked.map_or(view.scroll, |line| {
            view.scroll.min(line).max((line + 2).saturating_sub(height))
        });
        let lines: Vec<Line<'_>> = view
            .lines
            .iter()
            .enumerate()
            .skip(scroll)
            .map(|(at, l)| {
                if Some(at) == picked {
                    Line::styled(l.as_str(), Style::new().add_modifier(Modifier::REVERSED))
                } else {
                    Line::raw(l.as_str())
                }
            })
            .collect();
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new(lines).block(Self::pane(format!(" {} (q closes) ", view.title), true)),
            area,
        );
    }

    /// The `/` popup: matching commands above the input, the selected one reversed.
    fn popup(frame: &mut Frame<'_>, app: &App, main: Rect, input: Rect) {
        let matches = app.popup_matches();
        if matches.is_empty() {
            return;
        }
        let selected = app.popup.selected.min(matches.len() - 1);
        let rows = matches.len().min(POPUP_ROWS);
        let height = (rows as u16 + 2).min(main.height);
        let area = Rect {
            x: input.x,
            y: input.y.saturating_sub(height),
            width: input.width,
            height,
        };
        let usage_width = matches
            .iter()
            .map(|c| c.usage().chars().count())
            .max()
            .unwrap_or(0);
        let width = usize::from(area.width.saturating_sub(2));
        let items: Vec<ListItem<'_>> = matches
            .iter()
            .map(|c| {
                let text = format!("{:usage_width$}  {}", c.usage(), c.summary());
                ListItem::new(Line::raw(LineHelpers::cut(&text, width)))
            })
            .collect();
        let list = List::new(items)
            .block(Self::pane(" Commands ".to_string(), true))
            .highlight_style(Style::new().add_modifier(Modifier::REVERSED));
        let mut state = ListState::default().with_selected(Some(selected));
        frame.render_widget(Clear, area);
        frame.render_stateful_widget(list, area, &mut state);
    }

    /// The `@` picker: matching files above the input, the selected one reversed.
    fn mention(frame: &mut Frame<'_>, app: &App, main: Rect, input: Rect) {
        let Some(picker) = app.mention.as_ref().filter(|_| app.key_context().mention) else {
            return;
        };
        let rows = picker.items.len().min(POPUP_ROWS);
        let height = (rows as u16 + 2).min(main.height);
        let area = Rect {
            x: input.x,
            y: input.y.saturating_sub(height),
            width: input.width,
            height,
        };
        let width = usize::from(area.width.saturating_sub(2));
        let items: Vec<ListItem<'_>> = picker
            .items
            .iter()
            .map(|path| ListItem::new(Line::raw(LineHelpers::cut(path, width))))
            .collect();
        let title = format!(" Files: @{} ", picker.query);
        let list = List::new(items)
            .block(Self::pane(title, true))
            .highlight_style(Style::new().add_modifier(Modifier::REVERSED));
        let selected = picker.selected.min(picker.items.len().saturating_sub(1));
        let mut state = ListState::default().with_selected(Some(selected));
        frame.render_widget(Clear, area);
        frame.render_stateful_widget(list, area, &mut state);
    }

    fn modal(frame: &mut Frame<'_>, approval: &Approval, area: Rect) {
        let (what, always) = Self::describe(approval);
        let area = Self::centered(area, 80, 70);
        let lines = vec![
            Line::raw(what),
            Line::raw(""),
            Line::from(vec![
                Span::styled("o", Style::new().add_modifier(Modifier::BOLD)),
                Span::raw(" allow once   "),
                Span::styled("a", Style::new().add_modifier(Modifier::BOLD)),
                Span::raw(format!(" allow always ({always})   ")),
                Span::styled("d", Style::new().add_modifier(Modifier::BOLD)),
                Span::raw(" deny"),
            ]),
        ];
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new(lines).wrap(Wrap { trim: false }).block(
                Block::new()
                    .borders(Borders::ALL)
                    .border_style(Style::new().fg(Color::Magenta))
                    .title(" Permission "),
            ),
            area,
        );
    }

    /// The request in words, and what "always" means for it.
    pub(super) fn describe(approval: &Approval) -> (String, &'static str) {
        match approval {
            Approval::Write { path, reason } => {
                (format!("Write `{path}`: {reason}"), "widen the scope")
            }
            Approval::Command { argv } => (
                format!("Run `{}`", argv.join(" ")),
                "this exact command, this thread",
            ),
            Approval::Unsandboxed { argv, output } => (
                format!(
                    "The sandbox blocked a write by `{}`. Run it WITHOUT the sandbox?\n{}",
                    argv.join(" "),
                    LineHelpers::cut(output, 400)
                ),
                "unsandboxed, this exact command",
            ),
            Approval::Mcp {
                server,
                tool,
                input,
            } => (
                format!(
                    "Call MCP tool `{tool}` of server `{server}` with {}",
                    LineHelpers::cut(&input.to_string(), 400)
                ),
                "this MCP tool, this thread",
            ),
            Approval::TurnGate { reason } => (
                format!(
                    "The turn-end gate holds this turn: {}\nAllow overrides it; deny sends the model back.",
                    LineHelpers::cut(reason, 1200)
                ),
                "the same as once",
            ),
            Approval::Question {
                question, choices, ..
            } => (
                format!(
                    "The agent asks: {question} ({}). Pick a choice in the web UI; an answer here lets the agent decide.",
                    choices
                        .iter()
                        .map(|c| c.label.as_str())
                        .collect::<Vec<_>>()
                        .join(" / ")
                ),
                "the same as once",
            ),
        }
    }

    fn centered(area: Rect, width_pct: u16, height_pct: u16) -> Rect {
        let [_, middle, _] = Layout::vertical([
            Constraint::Percentage((100 - height_pct) / 2),
            Constraint::Percentage(height_pct),
            Constraint::Percentage((100 - height_pct) / 2),
        ])
        .areas(area);
        let [_, center, _] = Layout::horizontal([
            Constraint::Percentage((100 - width_pct) / 2),
            Constraint::Percentage(width_pct),
            Constraint::Percentage((100 - width_pct) / 2),
        ])
        .areas(middle);
        center
    }

    /// `tok 1.2k in / 300 out · ctx 900 · ~$0.04 est.`; a CLI instance reports no tokens:
    /// `tok n/a`.
    fn tokens(priced: Option<&(String, String)>, usage: &TokenUse) -> String {
        let cost = priced
            .map(|(provider, model)| PriceTable::current().estimate(provider, model, usage.usage));
        if cost.as_ref().is_some_and(|c| !c.tokens_reported) {
            return "tok n/a".to_string();
        }
        let tokens = format!(
            "tok {} in / {} out · ctx {}",
            Self::short_number(usage.usage.input_tokens + usage.usage.cache_read_tokens),
            Self::short_number(usage.usage.output_tokens),
            Self::short_number(usage.context)
        );
        match cost {
            Some(cost) => format!("{tokens} · {}", cost.label()),
            None => tokens,
        }
    }

    fn short_number(n: u64) -> String {
        match n {
            0..1_000 => n.to_string(),
            1_000..1_000_000 => format!("{:.1}k", n as f64 / 1_000.0),
            _ => format!("{:.1}M", n as f64 / 1_000_000.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::state::Status;
    use crate::tui::transcript::{Entry, ToolEntry, ToolStatus};
    use crate::tui::tree::TreeRow;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn screen(app: &App) -> String {
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|f| Render::draw(f, app)).unwrap();
        let buffer = terminal.backend().buffer();
        let mut text = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                text.push_str(buffer[(x, y)].symbol());
            }
            text.push('\n');
        }
        text
    }

    fn app() -> App {
        let mut app = App::default();
        app.set_threads(
            vec![
                TreeRow {
                    id: "t1".into(),
                    depth: 0,
                    label: "fix the parser".into(),
                    detail: "3h ago".into(),
                },
                TreeRow {
                    id: "t2".into(),
                    depth: 1,
                    label: "fork of parser".into(),
                    detail: String::new(),
                },
            ],
            Some("t1"),
        );
        app.status = Status {
            model: "anthropic claude-opus-5-5".into(),
            scope: "apps/cli".into(),
            branch: Some("connor/t1".into()),
            thread_id: Some("t1".into()),
            running: false,
            cancelling: false,
            stalled_secs: None,
            plan: false,
            gate_off: None,
            priced: None,
        };
        app.transcript.push(Entry::User("add a flag".into()));
        app.transcript.push(Entry::Tool(ToolEntry {
            id: "c1".into(),
            name: "write_file".into(),
            input: r#"{"path":"b/x.txt"}"#.into(),
            status: ToolStatus::Waiting,
            result: None,
            expanded: false,
        }));
        app.transcript
            .push(Entry::Assistant("Added the flag.".into()));
        app
    }

    #[test]
    fn screen_shows_panes_transcript_and_footer() {
        let text = screen(&app());
        for want in [
            "Threads",
            "● fix the parser",
            "fork of parser",
            "you ›",
            "add a flag",
            "? write_file",
            "connor ›",
            "Added the flag.",
            "Enter send",
            "scope `apps/cli`",
            "branch connor/t1",
        ] {
            assert!(text.contains(want), "missing `{want}` in:\n{text}");
        }
        assert!(!text.contains("gate off"), "{text}");
    }

    #[test]
    fn footer_shows_the_estimated_cost_or_n_a_for_a_cli_instance() {
        let mut tokens = TokenUse::default();
        tokens.usage.output_tokens = 1_000_000;
        let opus = ("anthropic".to_string(), "claude-opus-5-5".to_string());
        let text = Render::tokens(Some(&opus), &tokens);
        assert_eq!(text, "tok 0 in / 1.0M out · ctx 0 · ~$20.00 est.");
        let cli = ("cli:claude".to_string(), "default".to_string());
        assert_eq!(Render::tokens(Some(&cli), &tokens), "tok n/a");
        assert!(!Render::tokens(None, &tokens).contains("est."));
    }

    #[test]
    fn footer_says_why_the_turn_gate_is_off() {
        let mut app = app();
        app.status.gate_off = Some("repo not trusted".into());
        let text = screen(&app);
        assert!(text.contains("gate off: repo not trusted"), "{text}");
    }

    #[test]
    fn permission_modal_shows_request_and_keys() {
        let mut app = app();
        app.modal = Some(Approval::Write {
            path: "b/x.txt".into(),
            reason: "outside the scope `a`".into(),
        });
        let text = screen(&app);
        for want in ["Permission", "Write `b/x.txt`", "allow once", "deny"] {
            assert!(text.contains(want), "missing `{want}` in:\n{text}");
        }
    }

    #[test]
    fn slash_popup_lists_matching_commands_and_flash_shows_errors() {
        let mut app = app();
        for c in "/f".chars() {
            app.input.insert(c);
        }
        let text = screen(&app);
        for want in ["Commands", "/fork", "Fork this thread", "Tab complete"] {
            assert!(text.contains(want), "missing `{want}` in:\n{text}");
        }
        assert!(
            !text.contains("/help [command]"),
            "only matches are listed:\n{text}"
        );
        app.flash = Some("unknown command `/x`".into());
        assert!(screen(&app).contains("unknown command `/x`"));
    }

    #[test]
    fn plan_badge_and_todo_list_show_and_fold() {
        use connor_backend::agent::TodoItem;
        let mut app = app();
        assert!(!screen(&app).contains(" PLAN "));
        app.status.plan = true;
        app.todos = vec![
            TodoItem {
                text: "read the parser".into(),
                status: TodoStatus::Done,
            },
            TodoItem {
                text: "add the flag".into(),
                status: TodoStatus::InProgress,
            },
            TodoItem {
                text: "run the tests".into(),
                status: TodoStatus::Pending,
            },
        ];
        let text = screen(&app);
        for want in [
            " PLAN  anthropic",
            "Todo 1/3 done · Ctrl+T fold",
            "[x] read the parser",
            "[~] add the flag",
            "[ ] run the tests",
        ] {
            assert!(text.contains(want), "missing `{want}` in:\n{text}");
        }
        app.todos_hidden = true;
        let text = screen(&app);
        assert!(text.contains("Todo 1/3 done · Ctrl+T show"), "{text}");
        assert!(!text.contains("[~] add the flag"), "{text}");
    }

    #[test]
    fn queued_message_and_reverse_search_show() {
        let mut app = app();
        app.status.running = true;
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
        let text = screen(&app);
        for want in ["queued (+1): then run the tests", "Enter queues"] {
            assert!(text.contains(want), "missing `{want}` in:\n{text}");
        }
        app.search = Some(crate::tui::history::HistorySearch {
            query: "pars".into(),
            found: Some("fix the parser".into()),
            ..Default::default()
        });
        let text = screen(&app);
        assert!(
            text.contains("reverse search `pars`: fix the parser"),
            "{text}"
        );
    }

    #[test]
    fn mention_picker_and_stash_count_show() {
        let mut app = app();
        app.input.restore("see @ma".into());
        app.mention = Some(crate::tui::mention::MentionPicker {
            start: 4,
            query: "ma".into(),
            items: vec!["src/main.rs".into(), "Makefile".into()],
            selected: 1,
        });
        app.stashed = 2;
        let text = screen(&app);
        for want in [
            "Files: @ma",
            "src/main.rs",
            "Makefile",
            "Tab/Enter insert",
            "stash 2",
        ] {
            assert!(text.contains(want), "missing `{want}` in:\n{text}");
        }
    }
}
