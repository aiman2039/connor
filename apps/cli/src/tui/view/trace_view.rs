//! Draws the session inspector (`/trace`): the calls at the left, the picked call's sections
//! at the right. A narrow screen shows the pane that has the keys.

use std::cell::RefCell;
use std::sync::Arc;

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::lines::LineHelpers;
use super::palette::{ACCENT, BAD, BOLD, CHOSEN, DIM};
use crate::tui::trace::{Inspector, Pane, Place};

/// Below this width one pane shows at a time.
const TWO_PANES: usize = 72;
/// The calls take at most this width.
const CALLS_WIDTH: usize = 54;
/// The title and the row that says what each pane shows.
const HEAD: usize = 2;
/// The text of a section starts after this many columns.
const INDENT: usize = 4;
/// A goal cut shorter than this says nothing.
const SHORTEST_GOAL: usize = 8;

/// What the rows of the details are made of; a reload drops them.
#[derive(Clone, Debug, PartialEq, Eq)]
struct RowsKey {
    call: usize,
    width: usize,
    open: Vec<bool>,
}

/// The rows of the details; `places` and `texts` have one item for each.
#[derive(Debug, Default)]
struct Rows {
    places: Vec<Place>,
    texts: Vec<String>,
}

/// The rows of the last draw: only a new call, width or fold wraps the text again.
#[derive(Clone, Debug, Default)]
pub struct KeptRows(RefCell<Option<(RowsKey, Arc<Rows>)>>);

/// What is kept for speed does not make two inspectors different.
impl PartialEq for KeptRows {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for KeptRows {}

pub struct TraceView;

impl TraceView {
    pub fn lines(trace: &Inspector, width: usize, height: usize) -> Vec<Line<'static>> {
        let room = height.saturating_sub(HEAD);
        let mut rows = vec![Line::styled(Self::title(trace, width), ACCENT)];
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

    /// The search and its count come first, then the thread and the filter; the goal gets
    /// the room that is left.
    fn title(trace: &Inspector, width: usize) -> String {
        const NAME: &str = " Trace";
        let mut search = String::new();
        if trace.searching || !trace.query.is_empty() {
            let cursor = if trace.searching { "▏" } else { "" };
            let count = trace
                .found()
                .map_or_else(String::new, |f| format!("   {f}"));
            let used = Self::columns(NAME) + Self::columns(" · /▏") + Self::columns(&count);
            let query = Self::clip_start(&trace.query, width.saturating_sub(used));
            search = format!(" · /{query}{cursor}{count}");
        }
        let mut left = width.saturating_sub(Self::columns(NAME) + Self::columns(&search));
        let mut status = format!(" · {}", trace.status());
        if Self::columns(&status) > left {
            status.clear();
        }
        left = left.saturating_sub(Self::columns(&status) + Self::columns(" · "));
        let goal = if left >= SHORTEST_GOAL {
            format!(" · {}", Self::clip(&Self::clean(trace.goal()), left))
        } else {
            String::new()
        };
        Self::clip(&format!("{NAME}{goal}{status}{search}"), width)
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

    /// The head of the details, then the rows of the picked call that fit. A row with the
    /// searched text has a `·`, the match the user is on a `→`.
    fn details(trace: &Inspector, width: usize, room: usize) -> Vec<Line<'static>> {
        let Some(call) = trace.call() else {
            return Vec::new();
        };
        let body = Self::rows(trace, width);
        let needle = trace.needle();
        let has = |row: usize| {
            needle.as_ref().is_some_and(|n| {
                let text = body.texts.get(row);
                text.is_some_and(|t| t.to_lowercase().contains(n))
            })
        };
        // The row of a place that has the searched text. A text that the wrap splits is on no
        // row: then it is the first.
        let marked = |start: usize| {
            let place = body.places.get(start);
            (start..body.places.len())
                .take_while(|row| body.places.get(*row) == place)
                .find(|row| has(*row))
                .unwrap_or(start)
        };
        let row_of = |place: Place| body.places.iter().position(|p| *p == place).map(marked);
        let current = trace.current_match().and_then(row_of);
        let top = trace.first_row(&body.places, trace.wanted().and_then(row_of));

        // The pick can move with the scroll, so it is read after it.
        let picked = Place {
            section: trace.section(),
            line: None,
        };
        let mut head = if call.time.is_empty() {
            call.model.clone()
        } else {
            format!("{} UTC · {}", call.time, call.model)
        };
        let titled = body
            .places
            .iter()
            .skip(top)
            .take(room)
            .any(|p| *p == picked);
        if !titled && let Some(section) = call.sections.get(picked.section) {
            head = format!("In {} · {head}", section.title);
        }
        let mut rows = vec![Line::styled(Self::clip(&Self::clean(&head), width), DIM)];

        let shown = body.places.iter().zip(&body.texts).enumerate();
        for (row, (place, text)) in shown.skip(top).take(room) {
            let Some(_) = place.line else {
                rows.push(Self::section_title(trace, *place, text, width));
                continue;
            };
            let first = row
                .checked_sub(1)
                .is_none_or(|before| body.places.get(before) != Some(place));
            let split = first && trace.has_match(*place) && marked(row) == row;
            let (mark, style) = if current == Some(row) {
                ("  → ", BOLD)
            } else if has(row) || split {
                ("  · ", BOLD)
            } else {
                ("    ", Style::default())
            };
            rows.push(Line::from(vec![
                Span::styled(mark, CHOSEN),
                Span::styled(text.clone(), style),
            ]));
        }
        rows.resize(room + 1, Line::raw(""));
        rows
    }

    /// `›▾ Input  12 lines`; `count` is the part after the title.
    fn section_title(trace: &Inspector, place: Place, count: &str, width: usize) -> Line<'static> {
        let section = trace.call().and_then(|c| c.sections.get(place.section));
        let title = section.map_or("", |s| s.title.as_str());
        let fold = if trace.is_open(place.section) {
            "▾"
        } else {
            "▸"
        };
        let picked = trace.pane == Pane::Details && trace.section() == place.section;
        let mark = match (picked, trace.has_match(place)) {
            (true, _) => "›",
            (false, true) => "·",
            (false, false) => " ",
        };
        let style = match (picked, title) {
            (true, _) => CHOSEN,
            (false, "Error") => BAD,
            (false, _) => BOLD,
        };
        let room = width.saturating_sub(Self::columns(count) + 1);
        let title = Self::clip(&Self::clean(&format!("{fold} {title}")), room);
        Line::from(vec![
            Span::styled(mark, CHOSEN),
            Span::styled(title, style),
            Span::styled(count.to_owned(), DIM),
        ])
    }

    fn rows(trace: &Inspector, width: usize) -> Arc<Rows> {
        let sections = trace.call().map_or(&[][..], |c| c.sections.as_slice());
        let key = RowsKey {
            call: trace.visible.get(trace.selected).copied().unwrap_or(0),
            width,
            open: (0..sections.len()).map(|s| trace.is_open(s)).collect(),
        };
        let mut kept = trace.rows.0.borrow_mut();
        if let Some((of, rows)) = kept.as_ref()
            && *of == key
        {
            return Arc::clone(rows);
        }
        let mut rows = Rows::default();
        for (section, part) in sections.iter().enumerate() {
            let count = part.text.lines().count();
            let lines = if count == 1 { "line" } else { "lines" };
            rows.places.push(Place {
                section,
                line: None,
            });
            rows.texts.push(format!("  {count} {lines}"));
            if !trace.is_open(section) {
                continue;
            }
            for (n, text) in part.text.lines().enumerate() {
                for row in LineHelpers::wrap(&Self::clean(text), width.saturating_sub(INDENT)) {
                    rows.places.push(Place {
                        section,
                        line: Some(n),
                    });
                    rows.texts.push(row);
                }
            }
        }
        let rows = Arc::new(rows);
        *kept = Some((key, Arc::clone(&rows)));
        rows
    }

    fn clean(text: &str) -> String {
        text.replace('\t', "    ").replace(char::is_control, " ")
    }

    fn columns(text: &str) -> usize {
        text.chars().map(LineHelpers::columns).sum()
    }

    /// The chars that fit in `width` columns.
    fn take(chars: impl Iterator<Item = char>, width: usize) -> Vec<char> {
        let mut used = 0;
        chars
            .take_while(|ch| {
                used += LineHelpers::columns(*ch);
                used <= width
            })
            .collect()
    }

    /// `text` in at most `width` columns; `…` stands for a cut end.
    fn clip(text: &str, width: usize) -> String {
        if Self::columns(text) <= width {
            return text.to_owned();
        }
        let mut kept = Self::take(text.chars(), width.saturating_sub(1));
        kept.extend((width > 0).then_some('…'));
        kept.into_iter().collect()
    }

    /// [`Self::clip`] that keeps the end: where the user types.
    fn clip_start(text: &str, width: usize) -> String {
        if Self::columns(text) <= width {
            return text.to_owned();
        }
        let mut kept = Self::take(text.chars().rev(), width.saturating_sub(1));
        kept.extend((width > 0).then_some('…'));
        kept.into_iter().rev().collect()
    }

    /// `text` in exactly `width` columns, so the panes stay apart.
    fn fit(text: &str, width: usize) -> String {
        let mut text = Self::clip(text, width);
        let used = Self::columns(&text);
        text.push_str(&" ".repeat(width.saturating_sub(used)));
        text
    }
}
