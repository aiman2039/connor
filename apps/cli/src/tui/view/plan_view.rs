//! The agent's plan in the conversation: its title and one short row for each step. The files,
//! the order and how to verify show only with the details.

use ratatui::text::{Line, Span};

use super::lines::LineHelpers;
use super::palette::{ACCENT, BOLD, DIM, OPEN_LABEL};
use crate::tui::transcript::PlanEntry;

pub struct PlanView;

impl PlanView {
    pub fn lines(entry: &PlanEntry, width: usize, all: bool) -> Vec<Line<'static>> {
        const LABEL: &str = " PLAN ";
        let plan = &entry.plan;
        let details = all || entry.details;
        let mut lines = Vec::new();
        let title = LineHelpers::wrap(&plan.title, width.saturating_sub(LABEL.len() + 3));
        for (at, row) in title.into_iter().enumerate() {
            let mark = if at == 0 {
                Span::styled(LABEL, OPEN_LABEL)
            } else {
                Span::raw(" ".repeat(LABEL.len()))
            };
            lines.push(Line::from(vec![
                Span::raw(" "),
                mark,
                Span::styled(format!(" {row}"), BOLD),
            ]));
        }
        lines.push(Line::raw(""));
        for (at, step) in plan.steps.iter().enumerate() {
            let number = at + 1;
            for (row, text) in LineHelpers::wrap(&step.text, width.saturating_sub(7))
                .into_iter()
                .enumerate()
            {
                let mark = if row == 0 {
                    format!(" {number:>3}  ")
                } else {
                    " ".repeat(6)
                };
                lines.push(Line::from(vec![
                    Span::styled(mark, ACCENT),
                    Span::raw(text),
                ]));
            }
            if details {
                for file in &step.files {
                    lines.push(Self::side(file, width));
                }
                if let Some(after) = &step.after {
                    lines.push(Self::side(&Self::order(after), width));
                }
            }
        }
        if details {
            let links = plan.links.iter().map(|l| l.line());
            let verify = Some(&plan.verify).filter(|v| !v.is_empty());
            let more: Vec<String> = links
                .chain(verify.map(|v| format!("Verify: {v}")))
                .collect();
            if !more.is_empty() {
                lines.push(Line::raw(""));
            }
            for text in more {
                let rows = LineHelpers::wrap(&text, width.saturating_sub(2));
                lines.extend(rows.into_iter().map(|r| Line::styled(format!(" {r}"), DIM)));
            }
        }
        lines
    }

    fn side(text: &str, width: usize) -> Line<'static> {
        let text = LineHelpers::cut(text, width.saturating_sub(7));
        Line::styled(format!("      {text}"), DIM)
    }

    fn order(after: &[usize]) -> String {
        if after.is_empty() {
            return "can start at once".to_string();
        }
        let list: Vec<String> = after.iter().map(ToString::to_string).collect();
        format!("after step {}", list.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_is_short_steps_and_its_details_name_the_files() {
        let plan = serde_json::from_value(serde_json::json!({
            "title": "Fast paste",
            "steps": [
                { "text": "Read a paste as one piece of text", "files": ["a/x.rs"] },
                { "text": "Test it", "files": ["a/y.rs"], "after": [] }
            ],
            "verify": "Run the tests"
        }))
        .unwrap();
        let mut entry = PlanEntry {
            plan,
            details: false,
        };
        let text = |entry: &PlanEntry, width| -> Vec<String> {
            PlanView::lines(entry, width, false)
                .iter()
                .map(|l| l.to_string().trim_end().to_string())
                .collect()
        };
        assert_eq!(
            text(&entry, 32),
            [
                "  PLAN  Fast paste",
                "",
                "   1  Read a paste as one piece",
                "      of text",
                "   2  Test it"
            ]
        );
        entry.details = true;
        let all = text(&entry, 60).join("\n");
        for want in [
            "      a/x.rs",
            "      can start at once",
            " Verify: Run the tests",
        ] {
            assert!(all.contains(want), "{all}");
        }
    }
}
