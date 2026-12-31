//! Codex project instruction warnings. Keep unknown messages intact.
use super::lines::LineHelpers;
use super::palette::{ACCENT, CODE, DIM, GOOD, WAITS};
use ratatui::text::{Line, Span};

pub(super) struct Budget<'a> {
    loaded: u64,
    total: u64,
    limit: u64,
    path: &'a str,
}

impl Budget<'_> {
    pub(super) fn read(text: &str) -> Option<(Budget<'_>, &str)> {
        let (line, tail) = text.split_once('\n').unwrap_or((text, ""));
        let (loaded, rest) = line
            .strip_prefix("Warning: Loaded only ")?
            .split_once(" of ")?;
        let (total, rest) = rest.split_once(" bytes from ")?;
        let (path, rest) = rest.rsplit_once(" in environment local under the ")?;
        let limit = rest.trim_end().strip_suffix("-byte project instruction budget. Trim your project instructions to fit the budget. If you need to keep them all, increase project_doc_max_bytes.")?;
        let budget = Budget {
            loaded: loaded.parse().ok()?,
            total: total.parse().ok()?,
            limit: limit.parse().ok()?,
            path,
        };
        (path.ends_with("/AGENTS.md")
            && budget.loaded < budget.total
            && budget.loaded <= budget.limit)
            .then_some((budget, tail))
    }

    pub(super) fn combined(text: &str) -> Option<(&str, &str)> {
        let (line, tail) = text.split_once('\n').unwrap_or((text, ""));
        let (used, limit) = line.trim_end().strip_prefix("Warning: Combined user instructions use ")?.strip_suffix("-byte project_doc_max_bytes setting. The total includes global and thread instructions. The limit applies only to project files.")?.split_once(" bytes, above the ")?;
        used.parse::<u64>().ok()?;
        limit.parse::<u64>().ok()?;
        Some((line, tail))
    }

    pub(super) fn lines(&self, width: usize, expanded: bool) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        let mut row = |text: &str, style| {
            for part in LineHelpers::wrap(text, width.saturating_sub(4).max(1)) {
                lines.push(Line::from(vec![
                    Span::styled(" │  ", WAITS),
                    Span::styled(part, style),
                ]));
            }
        };
        row("⚠ Codex skipped part of AGENTS.md", WAITS);
        let size = |n: u64| {
            if n >= 1024 {
                format!("{} KiB", n.saturating_add(512) / 1024)
            } else {
                format!("{n} bytes")
            }
        };
        row(
            &format!(
                "Loaded  {} of {} · {} skipped",
                size(self.loaded),
                size(self.total),
                size(self.total - self.loaded)
            ),
            ACCENT,
        );
        row("Fix     Edit ~/.codex/config.toml", CODE);
        if let Some(target) = self
            .limit
            .checked_sub(self.loaded)
            .and_then(|n| n.checked_add(self.total))
            .and_then(u64::checked_next_power_of_two)
        {
            row(
                &format!("        project_doc_max_bytes = {}", target.max(131_072)),
                GOOD,
            );
        }
        if expanded {
            row(&format!("File    {}", self.path), DIM);
            row(
                &format!(
                    "Local   {} of {} bytes loaded, limit {} bytes",
                    self.loaded, self.total, self.limit
                ),
                DIM,
            );
        } else {
            row("Ctrl+O  Show file and limit details", DIM);
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::transcript::{Entry, StepView, Transcript};

    const FIRST: &str = "Warning: Loaded only 32768 of 58347 bytes from /repo/AGENTS.md in environment local under the 32768-byte project instruction budget. Trim your project instructions to fit the budget. If you need to keep them all, increase project_doc_max_bytes.";
    const SECOND: &str = "Warning: Combined user instructions use 33650 bytes, above the 32768-byte project_doc_max_bytes setting. The total includes global and thread instructions. The limit applies only to project files.";

    #[test]
    fn preserves_reply_and_expands_both_forms() {
        for entries in [
            vec![Entry::Assistant(format!("{FIRST}\n\n{SECOND}\n\nReply"))],
            vec![
                Entry::Notice(FIRST.into()),
                Entry::Assistant(format!("{SECOND}\nReply")),
            ],
        ] {
            let mut t = Transcript {
                entries,
                ..Transcript::default()
            };
            for mode in [StepView::Short, StepView::Each] {
                t.steps = mode;
                let lines = LineHelpers::layout(&t, 48);
                assert!(lines.iter().all(|line| line.width() <= 48));
                let text = lines.iter().map(ToString::to_string).collect::<String>();
                assert!(text.contains("Reply") && text.contains("131072"));
                assert_eq!(text.contains("/repo/"), mode == StepView::Each);
                assert_eq!(text.contains("33650"), mode == StepView::Each);
            }
        }
        assert!(Budget::read(&FIRST.replace("32768 of", "99999 of")).is_none());
    }
}
