//! Draws the choice panel ([`Panel`]) for a given width and height.

use connor_backend::agent::Approval;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::lines::LineHelpers;
use super::palette::{BAD, BOLD, CHOSEN, CODE, DANGER_LABEL, DIM, GOOD, WAITS, WAITS_LABEL};
use crate::tui::panel::{BODY_ROWS, BodyKind, Panel, PanelOption};

/// Rows the title takes at most (a question can be long).
const TITLE_ROWS: usize = 4;
/// Rows the body keeps when room is short.
const BODY_LEAST: usize = 3;

pub struct PanelView;

impl PanelView {
    /// The panel as at most `height` lines: a rule, the title, the body, the options.
    /// When room is short the body gets shorter first, then options away from the selected
    /// one go; the start of the body always shows.
    pub fn lines(panel: &Panel, width: usize, height: usize) -> Vec<Line<'static>> {
        let (rule, label) = if panel.danger {
            (BAD, DANGER_LABEL)
        } else if panel.approval.is_some() {
            (WAITS, WAITS_LABEL)
        } else {
            (DIM, BOLD)
        };
        let mut head = vec![Line::styled("─".repeat(width), rule)];
        let mut title = LineHelpers::wrap(&panel.title, width.saturating_sub(2));
        title.truncate(TITLE_ROWS);
        let widest = title
            .iter()
            .map(|l| LineHelpers::cells(l))
            .max()
            .unwrap_or(0);
        head.extend(title.iter().map(|l| {
            Line::from(Span::styled(
                format!(" {} ", LineHelpers::pad(l, widest)),
                label,
            ))
        }));
        let mut options = Vec::new();
        let mut picked = 0..0;
        for (at, option) in panel.options.iter().enumerate() {
            let start = options.len();
            options.extend(Self::option(at, option, at == panel.selected, width));
            if at == panel.selected {
                picked = start..options.len();
            }
        }
        let room = height.saturating_sub(head.len());
        // The user never answers a question whose subject is not on screen: the body keeps
        // some rows, also when the options do not all fit.
        let whole = Self::body(panel, width, usize::MAX).len();
        let least = whole.min(BODY_LEAST).min(room / 3);
        let left = room - least;
        if options.len() > left {
            head.extend(Self::body(panel, width, least));
            // The last row says that more follow, unless the end shows.
            let more = picked.end < options.len();
            let rows = left.saturating_sub(usize::from(more)).max(1);
            // The label of the picked option goes before its detail.
            let start = picked.end.saturating_sub(rows).min(picked.start);
            head.extend(options.into_iter().skip(start).take(rows));
            if more && left > 1 {
                head.push(Line::styled("   ↓ more choices", DIM));
            }
            return head;
        }
        // One blank row above the options, when there is a body and room for it.
        let body_room = room - options.len();
        let blank = usize::from(body_room > least);
        let body = Self::body(panel, width, (body_room - blank).min(BODY_ROWS + 1));
        if !body.is_empty() {
            head.extend(body);
            head.extend((blank > 0).then(|| Line::raw("")));
        }
        head.extend(options);
        head
    }

    fn body(panel: &Panel, width: usize, room: usize) -> Vec<Line<'static>> {
        let mut lines: Vec<Line<'static>> = Vec::new();
        let command = matches!(
            panel.approval,
            Some(Approval::Command { .. } | Approval::Unsandboxed { .. })
        );
        for (kind, text) in &panel.body {
            let style = match kind {
                BodyKind::Path { added, removed } => {
                    let counts = LineHelpers::counts(*added, *removed);
                    let used: usize = counts.iter().map(Span::width).sum();
                    let path = LineHelpers::cut(text, width.saturating_sub(used + 4));
                    let mut spans = vec![Span::styled(format!(" {path}  "), BOLD)];
                    spans.extend(counts);
                    lines.push(Line::from(spans));
                    continue;
                }
                BodyKind::Text if command => CODE,
                BodyKind::Text => Style::new(),
                BodyKind::Dim => DIM,
                BodyKind::Add => GOOD,
                BodyKind::Del => BAD,
            };
            let rows = match kind {
                BodyKind::Text | BodyKind::Dim => LineHelpers::wrap(text, width.saturating_sub(2)),
                BodyKind::Add | BodyKind::Del | BodyKind::Path { .. } => {
                    vec![LineHelpers::cut(text, width.saturating_sub(2))]
                }
            };
            lines.extend(
                rows.into_iter()
                    .map(|l| Line::styled(format!(" {l}"), style)),
            );
        }
        if room == 1 {
            lines.truncate(1);
        }
        if lines.len() > room {
            let hidden = lines.len() - room.saturating_sub(1);
            lines.truncate(room.saturating_sub(1));
            if room > 0 {
                lines.push(Line::styled(format!(" … {hidden} more lines"), DIM));
            }
        }
        lines
    }

    /// `› 2  label          detail`. A detail that does not fit beside its label shows
    /// below it, for the selected option only.
    fn option(at: usize, option: &PanelOption, selected: bool, width: usize) -> Vec<Line<'static>> {
        let mark = if selected { "›" } else { " " };
        let label = LineHelpers::cut(&option.label, width.saturating_sub(7));
        let used = 6 + LineHelpers::cells(&label);
        let (number, style) = if selected {
            (CHOSEN, CHOSEN)
        } else {
            (DIM, Style::new())
        };
        let mut spans = vec![
            Span::styled(format!(" {mark} {}  ", at + 1), number),
            Span::styled(label, style),
        ];
        let detail = &option.detail;
        let length = LineHelpers::cells(detail);
        let fits = used + 3 + length < width;
        if !detail.is_empty() && fits {
            spans.push(Span::raw(" ".repeat(width - used - length - 1)));
            spans.push(Span::styled(detail.clone(), DIM));
        }
        let mut lines = vec![Line::from(spans)];
        if selected && !fits {
            lines.extend(
                LineHelpers::wrap(detail, width.saturating_sub(7))
                    .into_iter()
                    .map(|l| Line::styled(format!("      {l}"), DIM)),
            );
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::panel::{PanelAct, RequestInput};

    fn text(panel: &Panel, width: usize, height: usize) -> Vec<String> {
        PanelView::lines(panel, width, height)
            .iter()
            .map(|l| l.to_string().trim_end().to_string())
            .collect()
    }

    #[test]
    fn the_options_stay_on_screen_when_room_is_short() {
        let diff = "+a\n+b\n+c\n+d\n+e\n";
        let panel = Panel::request(RequestInput {
            approval: Approval::Write {
                path: "b/x.txt".into(),
                reason: String::new(),
            },
            scope: "a",
            diff: Some(diff),
            focused: true,
        });
        let full = text(&panel, 60, 30);
        for want in [" b/x.txt  +5 −0", "      + e", " › 1  Allow this edit"] {
            assert!(full.iter().any(|l| l == want), "{want}: {full:#?}");
        }
        let short = text(&panel, 60, 9);
        assert_eq!(short.len(), 9);
        assert!(short.iter().any(|l| l.contains("more lines")), "{short:#?}");
        assert!(short.last().unwrap().contains("tell Connor"), "{short:#?}");
        // Every row fits a narrow terminal.
        for line in text(&panel, 30, 30) {
            assert!(line.chars().count() <= 30, "{line}");
        }
    }

    /// A phone with its keyboard open.
    #[test]
    fn a_short_screen_always_shows_what_the_answer_is_about() {
        let mut panel = Panel::request(RequestInput {
            approval: Approval::Command {
                argv: vec!["rm".into(), "-r".into(), "build".into()],
            },
            scope: "a",
            diff: None,
            focused: true,
        });
        let last = panel.options.len() - 1;
        for height in 5..20 {
            for selected in 0..=last {
                panel.selected = selected;
                let lines = text(&panel, 44, height);
                assert!(lines.len() <= height, "{height}: {lines:#?}");
                assert!(
                    lines.iter().any(|l| l == " rm -r build"),
                    "{height}: {lines:#?}"
                );
                assert!(
                    lines.iter().any(|l| l.starts_with(" › ")),
                    "{height}: {lines:#?}"
                );
                let all = lines.iter().any(|l| l.contains("tell Connor"));
                let more = lines.iter().any(|l| l.contains("↓ more choices"));
                assert!(all || more, "{height}: {lines:#?}");
            }
        }
    }

    #[test]
    fn a_long_detail_shows_under_the_selected_option_only() {
        let option = |label: &str| {
            PanelOption::new(label, PanelAct::Close).detail("a detail that is far too long")
        };
        let mut panel = Panel::confirm("Pick", Vec::new(), vec![option("one"), option("two")]);
        assert_eq!(text(&panel, 30, 20).len(), 6);
        panel.selected = 1;
        let lines = text(&panel, 30, 20);
        assert_eq!(lines[2], "   1  one");
        assert!(lines[4].contains("a detail"), "{lines:#?}");
        assert_eq!(text(&panel, 60, 20).len(), 4);
    }
}
