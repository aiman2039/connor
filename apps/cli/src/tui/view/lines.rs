//! Transcript entries as wrapped, styled lines for a given width.

use connor_backend::llm::ModelSpeed;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::budget::Budget;
use super::fold::Fold;
use super::palette::{ACCENT, BAD, CODE, DIM, GOOD, HEADING, THOUGHT, USER_ROW, WAITS};
use super::plan_view::PlanView;
use super::steps::Steps;
use super::table::Table;
use crate::tui::transcript::{Entry, StepView, ToolEntry, Transcript};

/// Names longer than this are not a column: the text after them wraps to the left edge.
const COLUMN: usize = 20;
/// The live reasoning shows at most this many lines (its end).
const LIVE_REASONING_LINES: usize = 6;

/// What the last laid block was: steps and notices follow their own kind without a gap.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Block {
    Text,
    Step,
    Notice,
}

pub struct LineHelpers;

impl LineHelpers {
    /// The conversation: messages, the steps as [`StepView`] says, plans, notices, and
    /// the reply that streams now.
    pub fn layout(transcript: &Transcript, width: usize) -> Vec<Line<'static>> {
        let width = width.max(8);
        let all = transcript.steps == StepView::Full;
        let short = transcript.steps == StepView::Short;
        let mut laid = transcript.laid.pass(width);
        let mut lines = Vec::new();
        let mut last = None;
        let mut folded: Vec<&ToolEntry> = Vec::new();
        let mut own_command = false;
        let mut paired = false;
        for entry in &transcript.entries {
            let previous = std::mem::take(&mut paired);
            if let Entry::Tool(tool) = entry
                && Steps::hidden(tool)
            {
                continue;
            }
            if let Entry::Tool(tool) = entry
                && !own_command
                && if short {
                    Fold::takes(tool)
                } else {
                    Steps::folds(tool) && !all
                }
            {
                folded.push(tool);
                continue;
            }
            Self::flush(&mut folded, &mut lines, &mut last, width);
            let (kind, block) = match entry {
                Entry::User(text) => (Block::Text, laid.lines("user", text, Self::user)),
                Entry::Assistant(text) | Entry::Notice(text) => {
                    let mut rest = text.as_str();
                    let budget = Budget::read(rest.trim_start());
                    if let Some((warning, tail)) = &budget {
                        Self::add(
                            &mut lines,
                            &mut last,
                            Block::Notice,
                            warning.lines(width, !short),
                        );
                        rest = tail.trim_start();
                        paired = rest.is_empty();
                        own_command = false;
                    }
                    if (previous || budget.is_some())
                        && let Some((detail, tail)) = Budget::combined(rest.trim_start())
                    {
                        if !short {
                            Self::add(
                                &mut lines,
                                &mut last,
                                Block::Notice,
                                Self::notice(detail, width),
                            );
                        }
                        rest = tail.trim_start();
                    }
                    if rest.is_empty() {
                        continue;
                    }
                    if matches!(entry, Entry::Notice(_)) {
                        (Block::Notice, laid.lines("notice", rest, Self::notice))
                    } else {
                        (Block::Text, laid.lines("reply", rest, Self::markdown))
                    }
                }
                Entry::Plan(plan) => (Block::Text, PlanView::lines(plan, width, all)),
                // The output of a command the user typed belongs under it.
                Entry::Tool(tool) if own_command => (Block::Text, Steps::output(tool, width, all)),
                Entry::Tool(tool) => {
                    let mut block = vec![Steps::line(tool, width)];
                    if all {
                        block.extend(Steps::output(tool, width, true));
                    }
                    (Block::Step, block)
                }
            };
            if own_command && matches!(entry, Entry::Tool(_)) {
                lines.extend(block);
                last = Some(kind);
            } else {
                Self::add(&mut lines, &mut last, kind, block);
            }
            own_command = matches!(entry, Entry::User(text) if text.starts_with("! "));
        }
        Self::flush(&mut folded, &mut lines, &mut last, width);
        let live = Self::live(transcript, width);
        if !live.is_empty() {
            Self::add(&mut lines, &mut last, Block::Text, live);
        }
        lines
    }

    fn add(
        lines: &mut Vec<Line<'static>>,
        last: &mut Option<Block>,
        kind: Block,
        block: Vec<Line<'static>>,
    ) {
        if last.is_some_and(|l| l != kind || kind == Block::Text) {
            lines.push(Line::raw(""));
        }
        lines.extend(block);
        *last = Some(kind);
    }

    /// The steps that fold, as one line.
    fn flush(
        folded: &mut Vec<&ToolEntry>,
        lines: &mut Vec<Line<'static>>,
        last: &mut Option<Block>,
        width: usize,
    ) {
        if let Some(line) = Fold::line(folded, width) {
            Self::add(lines, last, Block::Step, vec![line]);
        }
        folded.clear();
    }

    /// The reply that streams now: the end of its reasoning, then its text so far. Not an
    /// entry: the full message replaces it.
    fn live(transcript: &Transcript, width: usize) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        let live = &transcript.live;
        if let Some(child) = &live.child {
            lines.extend(
                Self::wrap(child, width.saturating_sub(2))
                    .into_iter()
                    .map(|l| Line::styled(format!(" {l}"), ACCENT)),
            );
        }
        if !live.reasoning.trim().is_empty() {
            let wrapped = Self::wrap(live.reasoning.trim(), width.saturating_sub(2));
            let skip = wrapped.len().saturating_sub(LIVE_REASONING_LINES);
            lines.extend(
                wrapped
                    .into_iter()
                    .skip(skip)
                    .map(|l| Line::styled(format!(" {l}"), THOUGHT)),
            );
        }
        if !live.text.trim().is_empty() {
            if !lines.is_empty() {
                lines.push(Line::raw(""));
            }
            let mut rest = live.text.trim_start();
            if let Some((warning, tail)) = Budget::read(rest) {
                let expanded = transcript.steps != StepView::Short;
                lines.extend(warning.lines(width, expanded));
                rest = tail.trim_start();
                if let Some((detail, tail)) = Budget::combined(rest) {
                    if expanded {
                        lines.extend(Self::notice(detail, width));
                    }
                    rest = tail.trim_start();
                }
            } else {
                rest = &live.text;
            }
            lines.extend(Self::markdown(rest, width));
        }
        lines
    }

    fn user(text: &str, width: usize) -> Vec<Line<'static>> {
        Self::wrap(text, width.saturating_sub(2))
            .into_iter()
            .map(|l| {
                let row = Self::pad(&l, width.saturating_sub(1));
                Line::styled(format!(" {row}"), USER_ROW)
            })
            .collect()
    }

    /// Red for an error, yellow when something else needs a look, green for a check that
    /// passed, else dim.
    fn notice(text: &str, width: usize) -> Vec<Line<'static>> {
        const TROUBLE: [&str; 4] = ["stopped", "declined:", "cannot ", "check `"];
        let style = if text.starts_with("error:") {
            BAD
        } else if text.starts_with("check `") && text.ends_with(" passed") {
            GOOD
        } else if TROUBLE.iter().any(|t| text.starts_with(t)) && !text.ends_with(" passed") {
            WAITS
        } else {
            DIM
        };
        Self::wrap(text, width.saturating_sub(2))
            .into_iter()
            .map(|l| Line::styled(format!(" {l}"), style))
            .collect()
    }

    /// A reply: `code` in color, **bold**, headings underlined, tables in columns, fenced
    /// blocks as they are.
    pub fn markdown(text: &str, width: usize) -> Vec<Line<'static>> {
        let room = width.saturating_sub(2);
        let mut out = Vec::new();
        let mut fenced = false;
        let lines: Vec<&str> = text.trim_end().lines().collect();
        let mut at = 0;
        while let Some(&raw) = lines.get(at) {
            if !fenced && let Some((table, count)) = Table::read(&lines[at..]) {
                out.extend(table.lines(room));
                at += count;
                continue;
            }
            at += 1;
            if raw.trim_start().starts_with("```") {
                fenced = !fenced;
                continue;
            }
            if fenced {
                out.extend(
                    Self::wrap(raw, room.saturating_sub(2))
                        .into_iter()
                        .map(|l| Line::styled(format!("   {l}"), CODE)),
                );
                continue;
            }
            let title = raw.trim_start_matches('#');
            let heading = title.len() < raw.len() && title.starts_with(' ');
            let (line, base) = if heading {
                (title.trim(), HEADING)
            } else {
                (raw, Style::new())
            };
            for row in Self::wrap_styled(&Self::inline(line, base), room) {
                let mut spans = vec![Span::raw(" ")];
                spans.extend(row);
                out.push(Line::from(spans));
            }
        }
        out
    }

    /// The characters of a line with the style of its `code` and **bold** parts. A mark
    /// without its closing mark stays as it is.
    pub(super) fn inline(line: &str, base: Style) -> Vec<(char, Style)> {
        let mut out = Vec::new();
        let mut rest = line;
        while !rest.is_empty() {
            let part = ["`", "**"].into_iter().find_map(|mark| {
                let inner = rest.strip_prefix(mark)?;
                let end = inner.find(mark).filter(|e| *e > 0)?;
                Some((mark, &inner[..end], &inner[end + mark.len()..]))
            });
            if let Some((mark, inner, after)) = part {
                let style = if mark == "`" {
                    CODE
                } else {
                    base.add_modifier(Modifier::BOLD)
                };
                out.extend(inner.chars().map(|c| (c, style)));
                rest = after;
            } else {
                let mut chars = rest.chars();
                out.extend(chars.next().map(|c| (c, base)));
                rest = chars.as_str();
            }
        }
        out
    }

    /// [`Self::wrap`] for styled characters: rows of spans.
    pub(super) fn wrap_styled(chars: &[(char, Style)], width: usize) -> Vec<Vec<Span<'static>>> {
        let plain: String = chars.iter().map(|(c, _)| *c).collect();
        let mut at = 0;
        let mut rows = Vec::new();
        for row in Self::wrap(&plain, width) {
            // The wrap drops the space it breaks at.
            while at < chars.len() && row.chars().next().is_some_and(|c| c != chars[at].0) {
                at += 1;
            }
            let mut spans: Vec<Span<'static>> = Vec::new();
            for (c, style) in chars.iter().skip(at).take(row.chars().count()) {
                match spans.last_mut() {
                    Some(span) if span.style == *style => span.content.to_mut().push(*c),
                    _ => spans.push(Span::styled(c.to_string(), *style)),
                }
            }
            at += row.chars().count();
            rows.push(spans);
        }
        rows
    }

    /// `+2 −1`, green and red.
    pub fn counts(added: usize, removed: usize) -> Vec<Span<'static>> {
        vec![
            Span::styled(format!("+{added}"), GOOD),
            Span::styled(format!(" −{removed}"), BAD),
        ]
    }

    /// `42 tok/s`; `None` before a timed call.
    pub fn speed(speed: ModelSpeed) -> Option<String> {
        speed.per_second().map(|speed| {
            if speed < 10.0 {
                format!("{speed:.1} tok/s")
            } else {
                format!("{speed:.0} tok/s")
            }
        })
    }

    /// The terminal columns `text` takes: CJK and emoji take two.
    pub fn cells(text: &str) -> usize {
        if text.is_ascii() {
            return text.len();
        }
        Span::raw(text).width()
    }

    /// The columns a char takes: two for wide ones (CJK, emoji).
    pub fn columns(ch: char) -> usize {
        if ch.is_ascii() {
            1
        } else {
            Span::raw(ch.encode_utf8(&mut [0; 4]) as &str).width()
        }
    }

    /// `text` with spaces after it up to `width` columns.
    pub fn pad(text: &str, width: usize) -> String {
        let gap = width.saturating_sub(Self::cells(text));
        format!("{text}{}", " ".repeat(gap))
    }

    /// `text` cut to `max` columns with an ellipsis.
    pub fn cut(text: &str, max: usize) -> String {
        let one_line = text.replace('\n', " ⏎ ");
        if Self::cells(&one_line) <= max {
            return one_line;
        }
        let mut used = 0;
        let kept: String = one_line
            .chars()
            .take_while(|ch| {
                used += Self::columns(*ch);
                used < max
            })
            .collect();
        format!("{kept}…")
    }

    /// Word wrap by columns; words longer than `width` are split. The first row keeps the
    /// spaces the line starts with.
    pub fn wrap(text: &str, width: usize) -> Vec<String> {
        let width = width.max(1);
        let mut out = Vec::new();
        for raw in text.lines() {
            let rest = raw.trim_start_matches(' ');
            let mut len = Some(raw.len() - rest.len())
                .filter(|indent| *indent < width)
                .unwrap_or(0);
            let mut line = " ".repeat(len);
            // No word on this row yet.
            let mut empty = true;
            for word in rest.split(' ') {
                let chars: Vec<char> = word.chars().collect();
                let mut word = chars.as_slice();
                let mut columns: usize = word.iter().copied().map(Self::columns).sum();
                if !empty && len + 1 + columns > width {
                    out.push(std::mem::take(&mut line));
                    len = 0;
                    empty = true;
                }
                if !empty {
                    line.push(' ');
                    len += 1;
                }
                while len + columns > width {
                    let mut fits = 0;
                    let mut used = 0;
                    for ch in word {
                        let next = used + Self::columns(*ch);
                        // A wide char on a one-column row: no row has room for it.
                        if len + next > width && (len > 0 || fits > 0) {
                            break;
                        }
                        fits += 1;
                        used = next;
                    }
                    let (head, tail) = word.split_at(fits);
                    line.extend(head);
                    out.push(std::mem::take(&mut line));
                    len = 0;
                    columns -= used;
                    word = tail;
                }
                empty = empty && word.is_empty();
                len += columns;
                line.extend(word);
            }
            out.push(line);
        }
        if out.is_empty() {
            out.push(String::new());
        }
        out
    }

    /// [`Self::wrap`] where every row keeps the indent of the line.
    pub fn wrap_hanging(line: &str, width: usize) -> Vec<String> {
        let text = line.trim_start_matches(' ');
        let mut indent = (line.len() - text.len()).min(width / 2);
        let mut first = " ".repeat(indent);
        let mut text = text;
        // `Name       what it is`: the rows go on below "what it is".
        if let Some(gap) = text.find("  ") {
            let after = text[gap..].trim_start_matches(' ');
            let (name, column) = text.split_at(text.len() - after.len());
            let at = indent + Self::cells(name);
            if !after.is_empty() && at <= COLUMN.min(width / 2) {
                first.push_str(name);
                (indent, text) = (at, column);
            }
        }
        Self::wrap(text, width.saturating_sub(indent))
            .into_iter()
            .enumerate()
            .map(|(n, row)| {
                if n == 0 {
                    format!("{first}{row}")
                } else {
                    format!("{}{row}", " ".repeat(indent))
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::transcript::ToolStatus;

    #[test]
    fn wraps_words_and_splits_long_ones() {
        assert_eq!(
            LineHelpers::wrap("aa bb cc\n\nabcdefgh", 5),
            ["aa bb", "cc", "", "abcde", "fgh"]
        );
        assert_eq!(LineHelpers::wrap("  let x = 1;", 9), ["  let x =", "1;"]);
        // Wide chars take two columns; one that fits nowhere still ends the loop.
        assert_eq!(LineHelpers::wrap("日本語 ab", 5), ["日本", "語 ab"]);
        assert_eq!(LineHelpers::wrap("日本", 1), ["日", "本", ""]);
        assert_eq!(LineHelpers::wrap_hanging("  aa bb", 5), ["  aa", "  bb"]);
        assert_eq!(
            LineHelpers::wrap_hanging(" Tab  next view", 12),
            [" Tab  next", "      view"]
        );
        assert_eq!(LineHelpers::cut("abcdef", 4), "abc…");
    }

    #[test]
    fn wide_characters_take_two_columns() {
        assert_eq!(LineHelpers::wrap("日本語 ab", 5), ["日本", "語 ab"]);
        assert_eq!(LineHelpers::wrap("日本", 1), ["日", "本", ""]);
        assert_eq!(LineHelpers::cut("日本語", 6), "日本語");
        assert_eq!(LineHelpers::cut("日本語", 5), "日本…");
        assert_eq!(LineHelpers::pad("日本", 6), "日本  ");
        let table = LineHelpers::markdown("| A | B |\n|---|---|\n| 日本 | x |\n| ab | y |", 40);
        let bar = |line: &Line| {
            let text = line.to_string();
            LineHelpers::cells(text.split('│').next().unwrap())
        };
        assert_eq!(bar(&table[2]), bar(&table[3]));
    }

    #[test]
    fn a_streamed_reply_is_laid_out_under_the_entries() {
        let mut t = Transcript::default();
        t.push(Entry::User("hello".into()));
        t.live.reasoning = (1..=9)
            .map(|i| format!("thought {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        t.live.text = "Hi th".into();
        let text = plain(&t, 40);
        // The end of the reasoning, then the text so far.
        assert_eq!(text[2], " thought 4");
        assert_eq!(text[7..], [" thought 9", "", " Hi th"]);
    }

    fn plain(t: &Transcript, width: usize) -> Vec<String> {
        LineHelpers::layout(t, width)
            .iter()
            .map(|l| l.to_string().trim_end().to_string())
            .collect()
    }

    fn tool(name: &str, input: &str) -> Entry {
        Entry::Tool(ToolEntry {
            id: "1".into(),
            name: name.into(),
            input: input.into(),
            status: ToolStatus::Ok,
            result: Some("out".into()),
        })
    }

    #[test]
    fn steps_fold_and_ctrl_o_shows_their_output() {
        let mut t = Transcript::default();
        t.push(Entry::User("go".into()));
        t.push(tool("read_file", r#"{"path":"a/x.rs"}"#));
        t.push(tool("todo", "{}"));
        t.push(tool("read_file", r#"{"path":"a/y.rs"}"#));
        t.push(tool("run_command", r#"{"argv":["ls"]}"#));
        t.push(tool("edit_file", r#"{"path":"a/x.rs"}"#));
        t.push(Entry::Assistant("Done with `x`.".into()));
        assert_eq!(
            plain(&t, 40)[2..4],
            [" Looked at 3 things              Ctrl+O", " Edited a/x.rs"]
        );
        t.steps = StepView::Each;
        assert_eq!(
            plain(&t, 40),
            [
                " go",
                "",
                " Read x.rs and y.rs",
                " Ran ls",
                " Edited a/x.rs",
                "",
                " Done with x."
            ]
        );
        t.steps = StepView::Full;
        let text = plain(&t, 40);
        assert_eq!(text[2..5], [" Read a/x.rs", "   out", " Read a/y.rs"]);
    }

    #[test]
    fn the_output_of_the_users_command_is_under_it() {
        let mut t = Transcript::default();
        t.push(Entry::User("! ls".into()));
        t.push(tool("run_command", r#"{"argv":["ls"]}"#));
        assert_eq!(plain(&t, 40), [" ! ls", "   out"]);
    }

    #[test]
    fn replies_keep_their_code_and_bold_across_a_wrap() {
        let lines = LineHelpers::markdown(
            "# Title\nUse `cargo test` and **do it**\n```\nlet x;\n```",
            16,
        );
        let text: Vec<String> = lines.iter().map(ToString::to_string).collect();
        assert_eq!(
            text,
            [" Title", " Use cargo test", " and do it", "   let x;"]
        );
        let code = &lines[1].spans[2];
        assert_eq!((code.content.as_ref(), code.style), ("cargo test", CODE));
        assert!(
            lines[2].spans[2]
                .style
                .add_modifier
                .contains(Modifier::BOLD)
        );
        // A lone mark is text.
        assert_eq!(
            LineHelpers::markdown("2 ** 3 `", 40)[0].to_string(),
            " 2 ** 3 `"
        );
    }
}
