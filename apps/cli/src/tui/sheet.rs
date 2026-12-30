//! Lists the user picks from: the menu, the thread list, models, permissions and the
//! context. One layout and one set of keys: groups, a value and a hint at the right, a
//! dimmed second line, and typing filters.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::state::Overlay;
use super::swarm::worker::SwarmRow;
use super::tree::ThreadGroup;
use super::view::lines::LineHelpers;
use super::view::palette::{ACCENT, BOLD, CHOSEN, CODE, DIM, Palette, WAITS};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SheetItem {
    pub id: String,
    pub label: String,
    /// The current value, at the right.
    pub value: String,
    /// At the far right: a command's name, an age, "in use".
    pub hint: String,
    /// A dimmed second line: its left and right text.
    pub detail: Option<(String, String)>,
    /// More words the filter finds it by.
    pub words: String,
    /// Below another item (a thread below its parent).
    pub indent: usize,
    /// The second line says what it needs from the user.
    pub waits: bool,
    /// Cannot be used now.
    pub dim: bool,
    /// A box before the name: on or off.
    pub on: Option<bool>,
    /// The setting at the bottom of the sheet does not work with this item.
    pub no_choice: bool,
    /// A lead with its total below it, or one of its workers on a line of its own form.
    pub swarm: Option<Box<SwarmRow>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SheetRow {
    Head(String),
    /// A group title with its sum, or the unit of its hints, at the right.
    Total(String, String),
    Text(String),
    Item(SheetItem),
}

/// What a pick in a sheet acts on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SheetKind {
    Models,
    Context,
    /// The parts of Connor's own prompt.
    ContextOwn,
    /// "+ Add text" for the next message: the filter line is the text.
    ContextNote,
    /// "+ Add text" for every message of the thread.
    ContextText,
    /// "+ Add a file": the rows are the files that match, best first.
    ContextPin,
    /// The conversation: one row for each message, reply, call and result.
    ContextHistory,
    Permissions,
    /// The words a command needs ([`Sheet::ask`]): the filter line is what the user writes.
    Ask,
}

/// The command a [`SheetKind::Ask`] list completes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SheetAsk {
    /// The command line without its `/`; what the user writes goes after it.
    pub line: String,
    /// Shown while nothing is written.
    pub empty: String,
    /// The window it covers, which Esc brings back.
    pub under: Option<Box<Overlay>>,
}

/// One setting changed with ← → while the sheet is open (the effort).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SheetChoice {
    pub label: String,
    pub options: Vec<String>,
    pub selected: usize,
}

/// An open list over the view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sheet {
    pub kind: SheetKind,
    pub title: String,
    pub subtitle: String,
    pub rows: Vec<SheetRow>,
    /// What the user typed to filter; `None` = the list has no filter.
    pub query: Option<String>,
    /// Among the items shown.
    pub selected: usize,
    pub choice: Option<SheetChoice>,
    pub ask: Option<SheetAsk>,
}

impl Sheet {
    /// The rows that match the filter.
    pub fn visible(&self) -> Vec<SheetRow> {
        if matches!(
            self.kind,
            SheetKind::ContextNote
                | SheetKind::ContextText
                | SheetKind::ContextPin
                | SheetKind::Ask
        ) {
            return self.rows.clone();
        }
        let query = self.query.as_deref().unwrap_or_default().trim();
        let rows = SheetHelpers::filter(&self.rows, query);
        // Any model id of a provider works, also one that is not listed.
        if self.kind == SheetKind::Models && rows.is_empty() && !query.is_empty() {
            return vec![SheetRow::Item(SheetItem {
                id: query.to_string(),
                label: format!("Use {query}"),
                ..SheetItem::default()
            })];
        }
        rows
    }

    pub fn picked(&self) -> Option<SheetItem> {
        SheetHelpers::item(&self.visible(), self.selected).cloned()
    }

    pub fn move_by(&mut self, delta: isize) {
        self.selected = SheetHelpers::step(&self.visible(), self.selected, delta);
    }

    /// The first item of the next group, or of the previous one (`forward` = false).
    pub fn move_group(&mut self, forward: bool) {
        let mut starts = Vec::new();
        let (mut at, mut fresh) = (0, true);
        for row in self.visible() {
            match row {
                SheetRow::Head(_) | SheetRow::Total(..) => fresh = true,
                SheetRow::Text(_) => {}
                SheetRow::Item(_) => {
                    if std::mem::take(&mut fresh) {
                        starts.push(at);
                    }
                    at += 1;
                }
            }
        }
        let next = if forward {
            starts.into_iter().find(|start| *start > self.selected)
        } else {
            starts
                .into_iter()
                .rev()
                .find(|start| *start < self.selected)
        };
        self.selected = next.unwrap_or(self.selected);
    }

    /// ← →
    pub fn side(&mut self, delta: isize) {
        if let Some(choice) = &mut self.choice {
            let last = choice.options.len().saturating_sub(1);
            choice.selected = choice.selected.saturating_add_signed(delta).min(last);
        }
    }

    /// Selects the item with `id`, when it is shown.
    pub fn select(&mut self, id: &str) {
        if let Some(at) = SheetHelpers::position(&self.visible(), id) {
            self.selected = at;
        }
    }

    /// The whole sheet as at most `height` lines.
    pub fn lines(&self, width: usize, height: usize) -> Vec<Line<'static>> {
        let mut head = vec![Line::from(vec![
            Span::styled(format!(" {}", self.title), BOLD),
            Span::styled(
                LineHelpers::cut(
                    &format!("   {}", self.subtitle),
                    width.saturating_sub(self.title.chars().count() + 2),
                ),
                DIM,
            ),
        ])];
        let asks = match self.kind {
            SheetKind::ContextNote | SheetKind::ContextText => Some("Write the text"),
            SheetKind::ContextPin => Some("Type to find a file"),
            SheetKind::Ask => self.ask.as_ref().map(|ask| ask.empty.as_str()),
            _ => None,
        };
        let typed = self.query.as_deref().filter(|q| !q.is_empty());
        if let (Some(asks), None) = (asks, typed) {
            head.push(Line::from(vec![
                Span::styled(" › ", ACCENT),
                Span::styled(asks.to_string(), DIM),
            ]));
        } else if let (
            SheetKind::ContextNote | SheetKind::ContextText | SheetKind::Ask,
            Some(note),
        ) = (self.kind, typed)
        {
            // The end of a long note stays on screen.
            let rows = LineHelpers::wrap(note, width.saturating_sub(4));
            let skip = rows.len().saturating_sub(height.saturating_sub(2).max(1));
            for (at, row) in rows.into_iter().enumerate().skip(skip) {
                let mark = if at == 0 { " › " } else { "   " };
                head.push(Line::from(vec![Span::styled(mark, ACCENT), Span::raw(row)]));
            }
        } else if let Some(query) = typed {
            head.push(Line::from(vec![
                Span::styled(" › ", ACCENT),
                Span::raw(query.to_string()),
            ]));
        }
        head.push(Line::raw(""));
        let foot = self.choice.as_ref().map_or(0, |_| 2);
        let room = height.saturating_sub(head.len() + foot);
        let mut lines = head;
        lines.extend(SheetHelpers::lines(&SheetLines {
            rows: &self.visible(),
            selected: Some(self.selected),
            width,
            height: room,
            cut_names: false,
            ahead: self.kind == SheetKind::Models,
        }));
        if let Some(choice) = &self.choice {
            lines.push(Line::raw(""));
            let mut spans = vec![Span::raw(format!(" {}  ", choice.label))];
            let used = !self.picked().is_some_and(|item| item.no_choice);
            if !used {
                spans.push(Span::styled(" not used by this model", DIM));
            }
            for (at, option) in choice.options.iter().enumerate().filter(|_| used) {
                let style = if at == choice.selected {
                    CHOSEN.add_modifier(Modifier::REVERSED)
                } else {
                    DIM
                };
                spans.push(Span::styled(format!(" {option} "), style));
            }
            lines.push(Line::from(spans));
        }
        lines
    }
}

/// Input for [`SheetHelpers::lines`].
pub struct SheetLines<'a> {
    pub rows: &'a [SheetRow],
    /// Among the items; `None` = nothing is selected.
    pub selected: Option<usize>,
    pub width: usize,
    pub height: usize,
    /// A long name is cut before the value and the hint are.
    pub cut_names: bool,
    /// Half of the height stays for what comes after the selected item (long lists).
    pub ahead: bool,
}

/// How the rows of one list share the width.
struct Columns {
    width: usize,
    /// The widest hint.
    hints: usize,
    /// The part the right side may take at most, in percent.
    most: usize,
}

pub struct SheetHelpers;

impl SheetHelpers {
    pub fn items(rows: &[SheetRow]) -> impl Iterator<Item = &SheetItem> {
        rows.iter().filter_map(|r| match r {
            SheetRow::Item(item) => Some(item),
            SheetRow::Head(_) | SheetRow::Total(..) | SheetRow::Text(_) => None,
        })
    }

    pub fn item(rows: &[SheetRow], at: usize) -> Option<&SheetItem> {
        Self::items(rows).nth(at)
    }

    pub fn position(rows: &[SheetRow], id: &str) -> Option<usize> {
        Self::items(rows).position(|i| i.id == id)
    }

    /// The selection moved by `delta`, inside the list.
    pub fn step(rows: &[SheetRow], at: usize, delta: isize) -> usize {
        let last = Self::items(rows).count().saturating_sub(1);
        at.saturating_add_signed(delta).min(last)
    }

    /// The items that hold every word of `query`, with their group titles.
    pub fn filter(rows: &[SheetRow], query: &str) -> Vec<SheetRow> {
        if query.is_empty() {
            return rows.to_vec();
        }
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        let mut out = Vec::new();
        let mut head = None;
        for row in rows {
            match row {
                SheetRow::Head(_) | SheetRow::Total(..) => head = Some(row.clone()),
                SheetRow::Text(_) => {}
                SheetRow::Item(item) => {
                    let text = format!("{} {} {}", item.label, item.words, item.hint);
                    let text = text.to_lowercase();
                    if words.iter().all(|w| text.contains(w)) {
                        out.extend(head.take());
                        out.push(row.clone());
                    }
                }
            }
        }
        out
    }

    /// The rows as at most `height` lines; the selected item stays on screen.
    pub fn lines(input: &SheetLines<'_>) -> Vec<Line<'static>> {
        let SheetLines {
            rows,
            selected,
            width,
            height,
            cut_names,
            ahead,
        } = *input;
        // Values end where the widest hint starts, so they form a column.
        let hints = Self::items(rows)
            .map(|i| i.hint.chars().count())
            .max()
            .unwrap_or(0);
        // The part of a row its right side may take at most, in percent.
        let most = if cut_names { 65 } else { 40 };
        let mut lines = Vec::new();
        let mut picked = 0..0;
        let mut at = 0;
        for row in rows {
            match row {
                SheetRow::Head(text) => {
                    if !lines.is_empty() {
                        lines.push(Line::raw(""));
                    }
                    lines.push(Line::styled(
                        format!(" {}", LineHelpers::cut(text, width.saturating_sub(2))),
                        Self::head_style(text),
                    ));
                }
                SheetRow::Total(text, sum) => {
                    // Words that do not fit whole are left out.
                    let fits = text.chars().count() + sum.chars().count() + 4 <= width;
                    let sum = if fits { sum.as_str() } else { "" };
                    if !lines.is_empty() {
                        lines.push(Line::raw(""));
                    }
                    lines.push(Self::two_ends(
                        Span::styled(format!(" {text}"), Self::head_style(text)),
                        &[(sum, DIM)],
                        &Columns { width, hints, most },
                    ));
                }
                SheetRow::Text(text) => {
                    lines.extend(
                        LineHelpers::wrap_hanging(text, width.saturating_sub(4))
                            .into_iter()
                            .map(|l| Line::styled(format!("   {l}"), DIM)),
                    );
                }
                SheetRow::Item(item) => {
                    let start = lines.len();
                    lines.extend(Self::item_lines(
                        item,
                        selected == Some(at),
                        &Columns { width, hints, most },
                    ));
                    if selected == Some(at) {
                        // The first item shows with the title of its group.
                        picked = if at == 0 { 0 } else { start }..lines.len();
                    }
                    at += 1;
                }
            }
        }
        if ahead {
            let end = (picked.end + height / 2).min(lines.len());
            // The selected item itself stays on screen.
            picked.end = end
                .min(picked.start + height.saturating_sub(1))
                .max(picked.end);
        }
        // The last row says that the list goes on.
        let skip = picked.end.saturating_sub(height);
        if height < 4 || skip + height >= lines.len() {
            return lines.into_iter().skip(skip).take(height).collect();
        }
        let room = height - 1;
        let skip = picked.end.saturating_sub(room);
        let mut shown: Vec<_> = lines.into_iter().skip(skip).take(room).collect();
        shown.push(Line::styled("   ↓ more", DIM));
        shown
    }

    fn item_lines(item: &SheetItem, selected: bool, columns: &Columns) -> Vec<Line<'static>> {
        let Columns { width, hints, most } = *columns;
        if let Some(SwarmRow::Worker(worker)) = item.swarm.as_deref() {
            return vec![worker.line(selected, item.indent, width)];
        }
        let most = width * most / 100;
        let indent = "  ".repeat(item.indent.min(4));
        // A command's name is something to type; a value beside it is a setting. Other values
        // say what is in use or open.
        let (value_style, hint_style) = match item.hint.starts_with('/') {
            _ if item.dim => (DIM, DIM),
            true => (Style::new(), CODE),
            false => (ACCENT, DIM),
        };
        let (value, hint) = if item.value.is_empty() {
            (String::new(), item.hint.clone())
        } else {
            let value = LineHelpers::cut(&item.value, most.saturating_sub(hints + 2).max(8));
            (value, format!("  {:>hints$}", item.hint))
        };
        let label_style = if selected {
            CHOSEN
        } else if item.dim {
            DIM
        } else {
            Style::new()
        };
        let mark = if selected { "›" } else { " " };
        let on = match item.on {
            Some(true) => "[x] ",
            Some(false) => "[ ] ",
            None => "",
        };
        let mut lines = vec![Self::two_ends(
            Span::styled(format!(" {mark} {indent}{on}{}", item.label), label_style),
            &[(&value, value_style), (&hint, hint_style)],
            columns,
        )];
        if let Some((left, right)) = &item.detail {
            lines.push(Self::two_ends(
                Span::styled(
                    format!("   {indent}{left}"),
                    if item.waits { WAITS } else { DIM },
                ),
                &[(right, DIM)],
                columns,
            ));
        }
        if let Some(SwarmRow::Lead(total)) = item.swarm.as_deref() {
            lines.push(total.line(item.indent, width));
        }
        lines
    }

    /// The groups of the thread list and the providers have their colors.
    fn head_style(text: &str) -> Style {
        if text == ThreadGroup::Needs.title() {
            BOLD.patch(WAITS)
        } else if text == ThreadGroup::Working.title() {
            CHOSEN
        } else {
            Palette::provider(text)
        }
    }

    /// `left` at the left and the parts of `right` at the right; the longer one gives way.
    fn two_ends(left: Span<'static>, right: &[(&str, Style)], columns: &Columns) -> Line<'static> {
        let Columns { width, most, .. } = *columns;
        let left_len = left.content.chars().count();
        let most = width.saturating_sub(left_len + 3).max(width * most / 100);
        let whole: String = right.iter().map(|(text, _)| *text).collect();
        let whole = LineHelpers::cut(whole.trim_end(), most);
        let used = whole.chars().count();
        let room = width.saturating_sub(if used == 0 { 1 } else { used + 3 });
        let text = LineHelpers::cut(&left.content, room);
        let gap = width.saturating_sub(text.chars().count() + used + 1);
        let mut spans = vec![Span::styled(text, left.style), Span::raw(" ".repeat(gap))];
        let mut rest = whole.chars();
        for (text, style) in right {
            let part: String = rest.by_ref().take(text.chars().count()).collect();
            spans.push(Span::styled(part, *style));
        }
        Line::from(spans)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, hint: &str) -> SheetRow {
        SheetRow::Item(SheetItem {
            id: id.into(),
            label: format!("Label {id}"),
            hint: hint.into(),
            ..SheetItem::default()
        })
    }

    fn sheet(kind: SheetKind) -> Sheet {
        Sheet {
            kind,
            title: "Model".into(),
            subtitle: "for this thread".into(),
            rows: vec![
                SheetRow::Head("One".into()),
                item("a", "in use"),
                SheetRow::Head("Two".into()),
                item("b", ""),
                item("c", ""),
            ],
            query: Some(String::new()),
            selected: 0,
            choice: None,
            ask: None,
        }
    }

    #[test]
    fn typing_filters_and_keeps_the_group_titles() {
        let mut s = sheet(SheetKind::Models);
        s.query = Some("label c".into());
        assert_eq!(s.visible(), [SheetRow::Head("Two".into()), item("c", "")]);
        assert_eq!(s.picked().unwrap().id, "c");
        // An id that is not listed can be used as typed; only for models.
        s.query = Some("openai/other".into());
        assert_eq!(s.picked().unwrap().id, "openai/other");
        s.kind = SheetKind::Context;
        assert_eq!(s.picked(), None);
    }

    #[test]
    fn tab_goes_from_group_to_group_and_shows_what_follows() {
        let mut s = sheet(SheetKind::Models);
        s.rows.push(SheetRow::Head("Three".into()));
        s.rows.extend((0..40).map(|n| item(&format!("n{n}"), "")));
        let mut ids = Vec::new();
        for forward in [true, true, true, false, false, false] {
            s.move_group(forward);
            ids.push(s.picked().unwrap().id);
        }
        assert_eq!(ids, ["b", "n0", "n0", "b", "a", "a"]);
        s.select("n0");
        let text: Vec<String> = s.lines(30, 12).iter().map(ToString::to_string).collect();
        let at = text.iter().position(|l| l.contains("› Label n0")).unwrap();
        assert!(text[at + 1].contains("Label n1"), "{text:#?}");
        assert_eq!(text.len(), 12);
        s.select("n39");
        let text: Vec<String> = s.lines(30, 12).iter().map(ToString::to_string).collect();
        assert!(text[11].contains("› Label n39"), "{text:#?}");
    }

    #[test]
    fn boxes_sums_and_the_setting_an_item_does_not_have() {
        let mut s = sheet(SheetKind::Models);
        s.rows = vec![
            SheetRow::Total("Prompt".into(), "640".into()),
            SheetRow::Item(SheetItem {
                label: "Rules".into(),
                on: Some(true),
                ..SheetItem::default()
            }),
            SheetRow::Item(SheetItem {
                label: "API".into(),
                on: Some(false),
                no_choice: true,
                ..SheetItem::default()
            }),
        ];
        s.choice = Some(SheetChoice {
            label: "Effort".into(),
            options: vec!["low".into(), "high".into()],
            selected: 1,
        });
        let text = |s: &Sheet| -> Vec<String> {
            s.lines(40, 12).iter().map(ToString::to_string).collect()
        };
        let shown = text(&s);
        assert!(shown[2].starts_with(" Prompt") && shown[2].ends_with("640"));
        assert!(shown[3].starts_with(" › [x] Rules"), "{shown:#?}");
        assert!(shown[4].starts_with("   [ ] API"), "{shown:#?}");
        assert!(shown[6].contains("low") && shown[6].contains("high"));
        s.move_by(1);
        let shown = text(&s);
        assert!(shown[6].contains("not used by this model"), "{shown:#?}");
        assert!(!shown[6].contains("high"), "{shown:#?}");
    }

    #[test]
    fn the_selection_stays_inside_and_on_screen() {
        let mut s = sheet(SheetKind::Context);
        s.move_by(9);
        assert_eq!(s.picked().unwrap().id, "c");
        let text: Vec<String> = s.lines(30, 5).iter().map(ToString::to_string).collect();
        assert_eq!(text.len(), 5);
        assert!(text[4].starts_with(" › Label c"), "{text:#?}");
        s.move_by(-1);
        let text: Vec<String> = s.lines(30, 6).iter().map(ToString::to_string).collect();
        assert!(text[4].starts_with(" › Label b"), "{text:#?}");
        assert_eq!(text[5], "   ↓ more");
        s.move_by(-9);
        let text: Vec<String> = s.lines(30, 5).iter().map(ToString::to_string).collect();
        assert_eq!(text[2], " One");
        assert!(text[3].starts_with(" › Label a") && text[3].ends_with("in use"));
        assert!(text.iter().all(|l| l.chars().count() <= 30), "{text:#?}");
    }
}
