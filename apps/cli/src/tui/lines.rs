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
        Laid { lines, starts }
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
