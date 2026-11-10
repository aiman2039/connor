//! Transcript entries as wrapped, styled lines for a given width.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::transcript::{Entry, ToolEntry, ToolStatus, Transcript};

/// The transcript laid out for one width.
pub struct Laid {
    pub lines: Vec<Line<'static>>,
    /// Index of the first line of each entry.
    pub starts: Vec<usize>,
}

/// The live reasoning shows at most this many lines (its end).
const LIVE_REASONING_LINES: usize = 6;

pub struct LineHelpers;

impl LineHelpers {
    pub fn layout(transcript: &Transcript, width: usize) -> Laid {
        let width = width.max(8);
        let mut lines = Vec::new();
        let mut starts = Vec::with_capacity(transcript.entries.len());
        for (index, entry) in transcript.entries.iter().enumerate() {
            starts.push(lines.len());
            let selected = transcript.selected == Some(index);
            let mut entry_lines = Self::entry(entry, width);
            if selected && let Some(first) = entry_lines.first_mut() {
                *first = first
                    .clone()
                    .patch_style(Style::new().add_modifier(Modifier::REVERSED));
            }
            lines.extend(entry_lines);
        }
        lines.extend(Self::live(transcript, width));
        Laid { lines, starts }
    }

    /// The reply that streams now: the end of its reasoning, then its text so far. Not an
    /// entry: it cannot be selected, and the full message replaces it.
    fn live(transcript: &Transcript, width: usize) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        if let Some(child) = &transcript.live.child {
            lines.extend(
                Self::wrap(child, width.saturating_sub(2))
                    .into_iter()
                    .enumerate()
                    .map(|(i, l)| {
                        let mark = if i == 0 { "⇢ " } else { "  " };
                        Line::styled(format!("{mark}{l}"), Style::new().fg(Color::Magenta))
                    }),
            );
        }
        if !transcript.live.reasoning.trim().is_empty() {
            let thought = Style::new()
                .fg(Color::DarkGray)
                .add_modifier(Modifier::ITALIC);
            let wrapped = Self::wrap(transcript.live.reasoning.trim(), width.saturating_sub(2));
            let skip = wrapped.len().saturating_sub(LIVE_REASONING_LINES);
            lines.push(Line::styled("thinking ›", thought));
            lines.extend(
                wrapped
                    .into_iter()
                    .skip(skip)
                    .map(|l| Line::styled(format!("  {l}"), thought)),
            );
        }
        if !transcript.live.text.trim().is_empty() {
            lines.extend(Self::block(
                "connor",
                Color::Green,
                &transcript.live.text,
                width,
            ));
        }
        lines
    }

    fn entry(entry: &Entry, width: usize) -> Vec<Line<'static>> {
        match entry {
            Entry::User(text) => Self::block("you", Color::Cyan, text, width),
            Entry::Assistant(text) => Self::block("connor", Color::Green, text, width),
            Entry::Tool(tool) => Self::tool(tool, width),
            Entry::Notice(text) => Self::wrap(text, width.saturating_sub(2))
                .into_iter()
                .enumerate()
                .map(|(i, l)| {
                    let mark = if i == 0 { "! " } else { "  " };
                    Line::styled(format!("{mark}{l}"), Style::new().fg(Color::Yellow))
                })
                .collect(),
        }
    }

    fn block(who: &str, color: Color, text: &str, width: usize) -> Vec<Line<'static>> {
        let mut lines = vec![Line::styled(
            format!("{who} ›"),
            Style::new().fg(color).add_modifier(Modifier::BOLD),
        )];
        lines.extend(
            Self::wrap(text, width.saturating_sub(2))
                .into_iter()
                .map(|l| Line::raw(format!("  {l}"))),
        );
        lines
    }

    /// One line per call; the result below it when expanded.
    fn tool(tool: &ToolEntry, width: usize) -> Vec<Line<'static>> {
        let (mark, color) = match tool.status {
            ToolStatus::Running => ("…", Color::Gray),
            ToolStatus::Waiting => ("?", Color::Magenta),
            ToolStatus::Ok => ("✓", Color::Green),
            ToolStatus::Failed => ("✗", Color::Red),
        };
        let hint = match (&tool.result, tool.expanded) {
            (Some(_), false) => " ▸",
            (Some(_), true) => " ▾",
            (None, _) => "",
        };
        let head = format!("{} {}", tool.name, tool.input);
        let room = width.saturating_sub(4 + hint.chars().count());
        let mut lines = vec![Line::from(vec![
            Span::styled(format!("  {mark} "), Style::new().fg(color)),
            Span::raw(Self::cut(&head, room)),
            Span::styled(hint, Style::new().fg(Color::DarkGray)),
        ])];
        if tool.expanded
            && let Some(result) = &tool.result
        {
            lines.extend(
                Self::wrap(result, width.saturating_sub(4))
                    .into_iter()
                    .map(|l| Line::styled(format!("    {l}"), Style::new().fg(Color::DarkGray))),
            );
        }
        lines
    }

    /// `text` cut to `max` chars with an ellipsis.
    pub fn cut(text: &str, max: usize) -> String {
        let one_line = text.replace('\n', " ⏎ ");
        if one_line.chars().count() <= max {
            return one_line;
        }
        let keep = max.saturating_sub(1);
        format!("{}…", one_line.chars().take(keep).collect::<String>())
    }

    /// Word wrap by chars; words longer than `width` are split.
    pub fn wrap(text: &str, width: usize) -> Vec<String> {
        let width = width.max(1);
        let mut out = Vec::new();
        for raw in text.lines() {
            let mut line = String::new();
            let mut len = 0;
            for word in raw.split(' ') {
                let mut word: Vec<char> = word.chars().collect();
                if len > 0 && len + 1 + word.len() > width {
                    out.push(std::mem::take(&mut line));
                    len = 0;
                }
                if len > 0 {
                    line.push(' ');
                    len += 1;
                }
                while len + word.len() > width {
                    let rest = word.split_off(width - len);
                    line.extend(word);
                    out.push(std::mem::take(&mut line));
                    len = 0;
                    word = rest;
                }
                len += word.len();
                line.extend(word);
            }
            out.push(line);
        }
        if out.is_empty() {
            out.push(String::new());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_words_and_splits_long_ones() {
        assert_eq!(
            LineHelpers::wrap("aa bb cc\n\nabcdefgh", 5),
            ["aa bb", "cc", "", "abcde", "fgh"]
        );
        assert_eq!(LineHelpers::cut("abcdef", 4), "abc…");
    }

    #[test]
    fn a_streamed_reply_is_laid_out_under_the_entries() {
        let mut t = Transcript::default();
        t.push(Entry::User("hello".into()));
        let before = LineHelpers::layout(&t, 40).lines.len();
        t.live.reasoning = (1..=9)
            .map(|i| format!("thought {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        t.live.text = "Hi th".into();
        let laid = LineHelpers::layout(&t, 40);
        let text: Vec<String> = laid.lines[before..].iter().map(Line::to_string).collect();
        // The end of the reasoning, then the text so far; neither is an entry.
        assert_eq!(text[0], "thinking ›");
        assert_eq!(text[1], "  thought 4");
        assert_eq!(text[6..], ["  thought 9", "connor ›", "  Hi th"]);
        assert_eq!(laid.starts, [0]);

        t.live = super::super::transcript::LiveReply {
            child: Some("delegated `a/c` (thread c9): step 2 · read_file".into()),
            ..Default::default()
        };
        let laid = LineHelpers::layout(&t, 60);
        assert_eq!(
            laid.lines[before..]
                .iter()
                .map(Line::to_string)
                .collect::<Vec<_>>(),
            ["⇢ delegated `a/c` (thread c9): step 2 · read_file"]
        );
    }

    #[test]
    fn tool_results_show_only_when_expanded() {
        let mut t = Transcript::default();
        t.push(Entry::User("hello".into()));
        t.push(Entry::Tool(ToolEntry {
            id: "1".into(),
            name: "run".into(),
            input: "{}".into(),
            status: ToolStatus::Ok,
            result: Some("out".into()),
            expanded: false,
        }));
        let laid = LineHelpers::layout(&t, 40);
        assert_eq!(laid.starts, [0, 2]);
        assert_eq!(laid.lines.len(), 3);
        t.selected = Some(1);
        t.toggle_selected();
        assert_eq!(LineHelpers::layout(&t, 40).lines.len(), 4);
    }
}
