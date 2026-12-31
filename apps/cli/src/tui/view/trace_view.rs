//! Draws the session inspector (`/trace`): the calls at the left, the picked call's sections
//! at the right. A narrow screen shows the pane that has the keys.

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::lines::LineHelpers;
use super::palette::{ACCENT, BAD, BOLD, CHOSEN, DIM, GOOD, WAITS};
use crate::tui::trace::{Inspector, Pane, Place};

/// Below this width one pane shows at a time.
const TWO_PANES: usize = 72;
/// The calls take at most this width.
const CALLS_WIDTH: usize = 54;
/// The title and the row that says what each pane shows.
const HEAD: usize = 2;
/// The text of a section starts after this many columns.
const INDENT: usize = 4;

/// One row of the details.
struct Row {
    place: Place,
    /// A row with the searched text; `n` stops at the first one of a line.
    stop: bool,
    line: Line<'static>,
}

pub struct TraceView;

impl TraceView {
    pub fn lines(trace: &Inspector, width: usize, height: usize) -> Vec<Line<'static>> {
        let room = height.saturating_sub(HEAD);
        let mut rows = vec![Self::title(trace, width)];
        if trace.call().is_none() {
            trace.sized(room, false);
            rows.push(Line::styled(" No matching messages", DIM));
            return rows;
        }
        let calls_only = width < TWO_PANES && trace.pane == Pane::Calls;
        trace.sized(room, calls_only);
        if calls_only {
            rows.extend(Self::calls(trace, width, room));
        } else if width < TWO_PANES {
            rows.extend(Self::details(trace, width, room));
        } else {
            let left = (width / 3).min(CALLS_WIDTH);
            let calls = Self::calls(trace, left - 3, room);
            let details = Self::details(trace, width - left, room);
            rows.extend(calls.into_iter().zip(details).map(|(mut row, detail)| {
                row.spans.push(Span::styled(" │ ", DIM));
                row.spans.extend(detail.spans);
                row
            }));
        }
        rows
    }

    /// The goal is cut first: the search text and its count stay on the screen.
    fn title(trace: &Inspector, width: usize) -> Line<'static> {
        let goal = LineHelpers::cut(&Self::clean(trace.goal()), width / 3);
        let text = format!(" Trace · {goal} · {}", Self::clean(&trace.status()));
        Line::styled(LineHelpers::cut(&text, width), ACCENT)
    }

    /// The head of the calls, then one row per call, the picked one in the middle.
    fn calls(trace: &Inspector, width: usize, room: usize) -> Vec<Line<'static>> {
        let count = trace.visible.len();
        let head = format!(
            " Calls {}/{count} · + new context · ! error",
            trace.selected + 1
        );
        let mut rows = vec![Line::styled(Self::fit(&head, width), DIM)];
        let top = trace
            .selected
            .saturating_sub(room / 2)
            .min(count.saturating_sub(room));
        for at in top..top + room {
            let call = trace.visible.get(at).and_then(|i| trace.calls.get(*i));
            let Some(call) = call else {
                rows.push(Line::raw(" ".repeat(width)));
                continue;
            };
            let mark = match (call.error, call.changed) {
                (true, _) => "!",
                (false, true) => "+",
                (false, false) => "·",
            };
            let (pick, style) = match (at == trace.selected, trace.pane) {
                (true, Pane::Calls) => ("›", CHOSEN),
                (true, Pane::Details) => ("•", BOLD),
                (false, _) if call.error => (" ", BAD),
                (false, _) => (" ", DIM),
            };
            let gap = if call.time.is_empty() { "" } else { " " };
            let text = format!("{pick} {}{gap}{mark} {}", call.time, call.label);
            rows.push(Line::styled(Self::fit(&Self::clean(&text), width), style));
        }
        rows
    }

    /// The head of the details, then the rows of the picked call that fit.
    fn details(trace: &Inspector, width: usize, room: usize) -> Vec<Line<'static>> {
        let Some(call) = trace.call() else {
            return Vec::new();
        };
        let head = if call.time.is_empty() {
            call.model.clone()
        } else {
            format!("{} UTC · {}", call.time, call.model)
        };
        let head = LineHelpers::cut(&Self::clean(&head), width);
        let body = Self::body(trace, width);
        let owners: Vec<usize> = body.iter().map(|row| row.place.section).collect();
        let target = trace.wanted().and_then(|want| {
            body.iter()
                .position(|row| row.place == want && (row.stop || want.line.is_none()))
        });
        let top = trace.first_row(&owners, target);
        let mut rows = vec![Line::styled(head, DIM)];
        // The pick can move with the scroll, so its mark comes last.
        let picked = trace.section();
        for row in body.into_iter().skip(top).take(room) {
            let mut line = row.line;
            if row.place.line.is_none()
                && row.place.section == picked
                && trace.pane == Pane::Details
            {
                line.spans.insert(0, Span::styled("›", CHOSEN));
                if let Some(title) = line.spans.get_mut(1) {
                    title.style = CHOSEN;
                }
            } else if row.place.line.is_none() {
                line.spans.insert(0, Span::raw(" "));
            }
            rows.push(line);
        }
        rows.resize(room + 1, Line::raw(""));
        rows
    }

    fn body(trace: &Inspector, width: usize) -> Vec<Row> {
        let needle = trace.needle();
        let current = trace.current_match();
        let has = |text: &str| {
            needle
                .as_ref()
                .is_some_and(|n| text.to_lowercase().contains(n))
        };
        let mut body = Vec::new();
        let sections = trace.call().map_or(&[][..], |c| c.sections.as_slice());
        for (section, part) in sections.iter().enumerate() {
            let open = trace.is_open(section);
            let count = part.text.lines().count();
            let lines = if count == 1 { "line" } else { "lines" };
            let fold = if open { "▾" } else { "▸" };
            let count = format!("  {count} {lines}");
            let room = width.saturating_sub(count.chars().count() + 1);
            let title = LineHelpers::cut(&Self::clean(&format!("{fold} {}", part.title)), room);
            let style = if part.title == "Error" { BAD } else { GOOD };
            body.push(Row {
                place: Place {
                    section,
                    line: None,
                },
                stop: false,
                line: Line::from(vec![Span::styled(title, style), Span::styled(count, DIM)]),
            });
            if !open {
                continue;
            }
            for (n, text) in part.text.lines().enumerate() {
                let place = Place {
                    section,
                    line: Some(n),
                };
                let rows = LineHelpers::wrap(&Self::clean(text), width.saturating_sub(INDENT));
                // A text that the wrap splits is on no row: then the line's first row counts.
                let stop = has(text).then(|| rows.iter().position(|r| has(r)).unwrap_or(0));
                for (r, row) in rows.into_iter().enumerate() {
                    let stop = stop == Some(r);
                    let here = stop && current == Some(place);
                    let style = if stop || has(&row) {
                        WAITS
                    } else {
                        Style::default()
                    };
                    body.push(Row {
                        place,
                        stop,
                        line: Line::from(vec![
                            Span::styled(if here { "  → " } else { "    " }, WAITS),
                            Span::styled(row, style),
                        ]),
                    });
                }
            }
        }
        body
    }

    fn clean(text: &str) -> String {
        text.replace('\t', "    ").replace(char::is_control, " ")
    }

    /// `text` in exactly `width` columns, so the panes stay apart also after wide letters.
    fn fit(text: &str, width: usize) -> String {
        let mut text = LineHelpers::cut(text, width);
        while Span::raw(text.as_str()).width() > width {
            text.pop();
        }
        let used = Span::raw(text.as_str()).width();
        text.push_str(&" ".repeat(width - used));
        text
    }
}
