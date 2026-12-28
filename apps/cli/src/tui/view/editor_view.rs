//! Draws the embedded vim editor full screen: numbered lines with syntax
//! spans, the status line (mode, file, position) and the command/message line.

use editor::cells::{advance_cell, char_display_width, display_x};
use editor::doc::Buffer as _;
use editor::vim::{Cursor, ModalEngine as _, Mode};
use highlight::Span as HighlightSpan;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::lines::{ACCENT, DIM, LineHelpers};
use crate::tui::embedded::EmbeddedEditor;

/// Selected text in Visual modes; reversed, so it reads on light and dark terminals.
const SELECTION: Style = Style::new().add_modifier(Modifier::REVERSED);
/// Hints under everything when there is no command or message.
const HINTS: &str = ":w save   :q quit   :wq save and quit";
const INSERT_HINTS: &str = "Esc, then :w save   :q quit   :wq save and quit";

/// In the status line while a request of the agent waits behind the editor.
const WAITS: &str = "Connor waits for your answer";
const WAITS_SHORT: &str = "Connor waits";
/// Below this width the short text shows.
const NARROW: usize = 60;

/// `waits`: the agent waits for the user, who cannot see its request here.
pub fn draw(frame: &mut Frame<'_>, editor: &EmbeddedEditor, waits: bool) {
    let area = frame.area();
    let (width, height) = (usize::from(area.width), usize::from(area.height));
    if width == 0 || height == 0 {
        return;
    }
    let body_rows = height.saturating_sub(2);
    let gutter = editor.gutter();
    let tab = editor.tab_cells();
    let cursor = editor.engine.cursor();
    let mode = editor.engine.mode();
    let selection = editor.engine.selection();
    let window = Window {
        left: editor.left,
        columns: editor.columns(width),
    };
    let mut lines: Vec<Line<'static>> = Vec::with_capacity(height);
    for row in 0..body_rows {
        let number = editor.top + row;
        if number >= editor.doc.line_count() {
            lines.push(Line::raw(""));
            continue;
        }
        let text = editor.doc.line_text(number);
        let spans = editor
            .spans
            .as_ref()
            .and_then(|rows| rows.get(number))
            .map_or(&[][..], Vec::as_slice);
        let selected = selection_range(mode, selection, number);
        let mut out = vec![Span::styled(
            format!(
                "{:>width$} ",
                number.saturating_add(1),
                width = gutter.saturating_sub(1)
            ),
            DIM,
        )];
        out.extend(styled_spans(&text, spans, tab, selected, window));
        lines.push(Line::from(out));
    }
    let dirty = if editor.dirty() { " [+]" } else { "" };
    let status = format!(
        "{}  {}{}  {}:{}",
        mode_name(mode),
        editor.title(),
        dirty,
        cursor.line.saturating_add(1),
        cursor.col.saturating_add(1),
    );
    lines.push(status_line(&status, mode, width, waits));
    let (bottom, bottom_style, prompt_x) = match mode {
        Mode::Command => {
            let prompt = command_prompt(editor);
            // The end of a long command stays visible: that is where the typing is.
            let shown = tail(&prompt, width.saturating_sub(2));
            let x = 1usize.saturating_add(display_x(shown, usize::MAX, 1));
            (format!(" {shown}"), Style::default(), Some(x))
        }
        _ => match editor.message.as_deref() {
            Some(message) => (
                format!(" {}", LineHelpers::cut(message, width.saturating_sub(2))),
                Style::new().fg(Color::Yellow),
                None,
            ),
            None => (
                format!(
                    " {}",
                    LineHelpers::cut(
                        if mode == Mode::Insert {
                            INSERT_HINTS
                        } else {
                            HINTS
                        },
                        width.saturating_sub(2)
                    )
                ),
                DIM,
                None,
            ),
        },
    };
    lines.push(Line::styled(bottom, bottom_style));
    lines.truncate(height);
    let whole = Rect {
        height: area.height,
        ..area
    };
    frame.render_widget(Paragraph::new(lines), whole);
    let (cx, cy) = match prompt_x {
        Some(x) => (x, height.saturating_sub(1)),
        None => (
            gutter.saturating_add(editor.cursor_cell().saturating_sub(editor.left)),
            cursor.line.saturating_sub(editor.top),
        ),
    };
    let x = cx.min(width.saturating_sub(1)) as u16;
    let y = cy.min(height.saturating_sub(1)) as u16;
    frame.set_cursor_position((area.x + x, area.y + y));
}

/// The mode, the file and the position; at the right, that the agent waits.
fn status_line(status: &str, mode: Mode, width: usize, waits: bool) -> Line<'static> {
    let note = match waits {
        false => "",
        true if width < NARROW => WAITS_SHORT,
        true => WAITS,
    };
    let taken = if note.is_empty() { 2 } else { note.len() + 4 };
    let left = LineHelpers::cut(status, width.saturating_sub(taken));
    let gap = width.saturating_sub(left.chars().count() + note.len() + 2);
    let mut spans = vec![Span::styled(format!(" {left}"), mode_style(mode))];
    if waits {
        spans.push(Span::raw(" ".repeat(gap)));
        spans.push(Span::styled(note, Style::new().fg(Color::Yellow)));
    }
    Line::from(spans)
}

/// The end of `text` that fits in `max` cells.
fn tail(text: &str, max: usize) -> &str {
    let mut cells = 0usize;
    let mut from = text.len();
    for (at, ch) in text.char_indices().rev() {
        cells = cells.saturating_add(char_display_width(ch));
        if cells > max {
            break;
        }
        from = at;
    }
    text.get(from..).unwrap_or_default()
}

fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Normal => "NORMAL",
        Mode::Insert => "INSERT",
        Mode::Visual => "VISUAL",
        Mode::VisualLine => "V-LINE",
        Mode::VisualBlock => "V-BLOCK",
        Mode::Command => "COMMAND",
    }
}

fn mode_style(mode: Mode) -> Style {
    match mode {
        Mode::Normal => ACCENT.add_modifier(Modifier::BOLD),
        Mode::Insert => Style::new().fg(Color::Green),
        Mode::Visual | Mode::VisualLine | Mode::VisualBlock | Mode::Command => {
            Style::new().fg(Color::Yellow)
        }
    }
}

/// The vim command line: `:ex` commands get a colon, `/search` already has its `/`.
fn command_prompt(editor: &EmbeddedEditor) -> String {
    let line = editor.engine.command_line();
    if line.starts_with(['/', '?']) {
        line.to_string()
    } else {
        format!(":{line}")
    }
}

/// Selected char columns (inclusive) on `line`, if the selection covers it.
fn selection_range(
    mode: Mode,
    selection: Option<(Cursor, Cursor)>,
    line: usize,
) -> Option<(usize, usize)> {
    let (a, b) = selection?;
    if line < a.line || line > b.line {
        return None;
    }
    match mode {
        Mode::Visual => {
            let start = if line == a.line { a.col } else { 0 };
            let end = if line == b.line { b.col } else { usize::MAX };
            Some((start, end))
        }
        Mode::VisualLine => Some((0, usize::MAX)),
        Mode::VisualBlock => Some((a.col.min(b.col), a.col.max(b.col))),
        _ => None,
    }
}

/// The display cells of a line that are on screen.
#[derive(Clone, Copy)]
struct Window {
    left: usize,
    columns: usize,
}

/// The color of plain text in the highlight theme. It is made for a dark background, so
/// plain text uses the terminal's own color instead.
fn theme_text() -> Option<[u8; 3]> {
    let color = highlight::theme(true)?.settings.foreground?;
    Some([color.r, color.g, color.b])
}

/// The part of a buffer line inside `window` as styled spans: syntax color, italic/bold
/// from spans, selection, and tabs expanded to their display cells.
fn styled_spans(
    text: &str,
    spans: &[HighlightSpan],
    tab: usize,
    selected: Option<(usize, usize)>,
    window: Window,
) -> Vec<Span<'static>> {
    let end = window.left.saturating_add(window.columns);
    let plain = theme_text();
    let mut out: Vec<Span<'static>> = Vec::new();
    let mut buf = String::new();
    let mut buf_style: Option<Style> = None;
    let mut cell = 0usize;
    let mut span_at = 0usize;
    let flush = |out: &mut Vec<Span<'static>>, buf: &mut String, style: Option<Style>| {
        if let Some(style) = style
            && !buf.is_empty()
        {
            out.push(Span::styled(std::mem::take(buf), style));
        }
        buf.clear();
    };
    for (col, ch) in text.chars().enumerate() {
        if cell >= end {
            break;
        }
        while spans.get(span_at).is_some_and(|span| span.end <= col) {
            span_at = span_at.saturating_add(1);
        }
        let mut style = spans
            .get(span_at)
            .filter(|span| span.start <= col && col < span.end)
            .map_or_else(Style::default, |span| {
                let [r, g, b] = span.color;
                let mut style = if plain == Some(span.color) {
                    Style::new()
                } else {
                    Style::new().fg(Color::Rgb(r, g, b))
                };
                if span.style.italic {
                    style = style.add_modifier(Modifier::ITALIC);
                }
                if span.style.bold {
                    style = style.add_modifier(Modifier::BOLD);
                }
                style
            });
        if selected.is_some_and(|(start, end)| col >= start && col <= end) {
            style = style.patch(SELECTION);
        }
        let next = advance_cell(cell, ch, tab);
        let at = std::mem::replace(&mut cell, next);
        if next <= window.left {
            continue;
        }
        if buf_style != Some(style) {
            flush(&mut out, &mut buf, buf_style);
            buf_style = Some(style);
        }
        if ch == '\t' || at < window.left || next > end {
            // A tab, or a wide char that an edge cuts: blanks for the cells on screen.
            let shown = next.min(end).saturating_sub(at.max(window.left));
            buf.extend(std::iter::repeat_n(' ', shown));
        } else {
            buf.push(ch);
        }
    }
    flush(&mut out, &mut buf, buf_style);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDE: Window = Window {
        left: 0,
        columns: 80,
    };

    #[test]
    fn a_window_cuts_tabs_and_wide_chars_at_its_edges() {
        let shown = |text: &str, left: usize, columns: usize| -> String {
            styled_spans(text, &[], 4, None, Window { left, columns })
                .iter()
                .map(|span| span.content.as_ref())
                .collect()
        };
        assert_eq!(shown("abcdef", 2, 3), "cde");
        assert_eq!(shown("a\tbc", 2, 3), "  b");
        // `漢` has two cells: an edge through it leaves a blank.
        assert_eq!(shown("漢ab", 1, 2), " a");
        assert_eq!(shown("a漢", 0, 2), "a ");
    }

    #[test]
    fn plain_text_uses_the_terminals_own_color() {
        let span = HighlightSpan {
            start: 0,
            end: 3,
            color: theme_text().unwrap(),
            style: highlight::SpanStyle::default(),
        };
        assert_eq!(
            styled_spans("abc", &[span], 4, None, WIDE)[0].style.fg,
            None
        );
    }

    #[test]
    fn a_long_command_shows_its_end() {
        assert_eq!(tail(":s/abc/def", 4), "/def");
        assert_eq!(tail(":w", 4), ":w");
        assert_eq!(tail("x漢", 1), "");
    }

    #[test]
    fn tabs_and_styles_expand_to_display_cells() {
        let spans = [HighlightSpan {
            start: 0,
            end: 2,
            color: [1, 2, 3],
            style: highlight::SpanStyle::default(),
        }];
        let line = styled_spans("a\tb", &spans, 4, None, WIDE);
        let text: String = line.iter().map(|span| span.content.as_ref()).collect();
        assert_eq!(text, "a   b");
        assert_eq!(line[0].style.fg, Some(Color::Rgb(1, 2, 3)));
    }

    #[test]
    fn selection_maps_to_each_visual_mode() {
        let a = Cursor { line: 1, col: 2 };
        let b = Cursor { line: 3, col: 4 };
        assert_eq!(
            selection_range(Mode::Visual, Some((a, b)), 1),
            Some((2, usize::MAX))
        );
        assert_eq!(selection_range(Mode::Visual, Some((a, b)), 3), Some((0, 4)));
        assert_eq!(
            selection_range(Mode::Visual, Some((a, b)), 2),
            Some((0, usize::MAX))
        );
        assert_eq!(
            selection_range(Mode::VisualLine, Some((a, b)), 2),
            Some((0, usize::MAX))
        );
        assert_eq!(
            selection_range(Mode::VisualBlock, Some((a, b)), 2),
            Some((2, 4))
        );
        assert_eq!(selection_range(Mode::Visual, Some((a, b)), 4), None);
    }
}
