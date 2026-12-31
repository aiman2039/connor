//! Markdown tables in a reply: columns with a rule under the header. Cells wrap in their
//! column; on a screen too narrow for the columns each row is a list of `header: value`.

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::lines::LineHelpers;
use super::palette::{BOLD, DIM};

/// Between two columns.
const GAP: usize = 3;
/// A column is not made narrower than this to fit the others.
const LEAST: usize = 8;

type Cell = Vec<(char, Style)>;

pub struct Table {
    head: Vec<Cell>,
    rows: Vec<Vec<Cell>>,
}

impl Table {
    /// The table that starts at the first of `lines`, and how many lines it has.
    pub fn read(lines: &[&str]) -> Option<(Self, usize)> {
        let [head, rule, ..] = lines else {
            return None;
        };
        let head = Self::split(head)?;
        let marks = Self::split(rule)?;
        let is_rule = |cell: &String| cell.contains('-') && cell.chars().all(|c| "-: ".contains(c));
        if marks.len() != head.len() || !marks.iter().all(is_rule) {
            return None;
        }
        let rows: Vec<Vec<String>> = lines[2..].iter().map_while(|l| Self::split(l)).collect();
        let count = rows.len() + 2;
        let columns = head.len();
        let table = Self {
            head: head.iter().map(|cell| Self::cell(cell, BOLD)).collect(),
            rows: rows
                .into_iter()
                .map(|mut row| {
                    row.resize(columns, String::new());
                    row.iter()
                        .map(|cell| Self::cell(cell, Style::new()))
                        .collect()
                })
                .collect(),
        };
        Some((table, count))
    }

    fn cell(text: &str, base: Style) -> Cell {
        LineHelpers::inline(text, base)
    }

    /// The cells of a `| a | b |` line. A `|` in `code` or after `\` is text.
    fn split(line: &str) -> Option<Vec<String>> {
        let inner = line.trim().strip_prefix('|')?;
        let mut cells = vec![String::new()];
        let mut code = false;
        let mut chars = inner.chars().peekable();
        while let Some(c) = chars.next() {
            let cell = cells.last_mut()?;
            match c {
                '\\' if chars.peek() == Some(&'|') => cell.extend(chars.next()),
                '|' if !code => cells.push(String::new()),
                _ => {
                    code ^= c == '`';
                    cell.push(c);
                }
            }
        }
        if cells.last().is_some_and(|cell| cell.trim().is_empty()) {
            cells.pop();
        }
        (!cells.is_empty()).then(|| cells.iter().map(|c| c.trim().to_string()).collect())
    }

    pub fn lines(&self, width: usize) -> Vec<Line<'static>> {
        let Some(widths) = self.widths(width) else {
            return self.list(width);
        };
        let mut out = Self::row(&self.head, &widths);
        let rule: Vec<String> = widths.iter().map(|w| "─".repeat(*w)).collect();
        out.push(Line::styled(format!(" {}", rule.join("─┼─")), DIM));
        for row in &self.rows {
            out.extend(Self::row(row, &widths));
        }
        out
    }

    /// The widest columns give way until all fit; `None` = they cannot.
    fn widths(&self, width: usize) -> Option<Vec<usize>> {
        let mut widths: Vec<usize> = (0..self.head.len())
            .map(|at| {
                std::iter::once(&self.head)
                    .chain(&self.rows)
                    .map(|row| {
                        row[at]
                            .iter()
                            .map(|(c, _)| LineHelpers::char_cells(*c))
                            .sum::<usize>()
                    })
                    .max()
                    .unwrap_or_default()
                    .max(1)
            })
            .collect();
        let room = width.checked_sub(GAP * (widths.len() - 1))?;
        while widths.iter().sum::<usize>() > room {
            let widest = widths.iter_mut().max()?;
            if *widest <= LEAST {
                return None;
            }
            *widest -= 1;
        }
        Some(widths)
    }

    fn row(cells: &[Cell], widths: &[usize]) -> Vec<Line<'static>> {
        let cells: Vec<_> = cells
            .iter()
            .zip(widths)
            .map(|(cell, width)| LineHelpers::wrap_styled(cell, *width))
            .collect();
        let height = cells.iter().map(Vec::len).max().unwrap_or_default();
        (0..height)
            .map(|at| {
                let mut spans = vec![Span::raw(" ")];
                for (n, (cell, width)) in cells.iter().zip(widths).enumerate() {
                    if n > 0 {
                        spans.push(Span::styled(" │ ", DIM));
                    }
                    let part = cell.get(at).cloned().unwrap_or_default();
                    let used: usize = part.iter().map(Span::width).sum();
                    spans.extend(part);
                    if n + 1 < widths.len() {
                        spans.push(Span::raw(" ".repeat(width.saturating_sub(used))));
                    }
                }
                Line::from(spans)
            })
            .collect()
    }

    fn list(&self, width: usize) -> Vec<Line<'static>> {
        let mut out = Vec::new();
        for row in &self.rows {
            if !out.is_empty() {
                out.push(Line::raw(""));
            }
            for (head, cell) in self.head.iter().zip(row).filter(|(_, c)| !c.is_empty()) {
                let mut text = head.clone();
                if !head.is_empty() {
                    text.extend([(':', Style::new()), (' ', Style::new())]);
                }
                text.extend(cell);
                out.extend(
                    LineHelpers::wrap_styled(&text, width)
                        .into_iter()
                        .map(|row| {
                            let mut spans = vec![Span::raw(" ")];
                            spans.extend(row);
                            Line::from(spans)
                        }),
                );
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "Work:\n| What | State |\n|:--|---|\n| **Scroll** | done |\n| `a|b` c \\| d | open, not merged |\nend";

    fn drawn(text: &str, width: usize) -> Vec<String> {
        LineHelpers::markdown(text, width)
            .iter()
            .map(|l| l.to_string().trim_end().to_string())
            .collect()
    }

    #[test]
    fn a_table_has_columns_that_wrap_to_the_screen() {
        assert_eq!(
            drawn(TEXT, 60),
            [
                " Work:",
                " What      │ State",
                " ──────────┼─────────────────",
                " Scroll    │ done",
                " a|b c | d │ open, not merged",
                " end",
            ]
        );
        assert_eq!(
            drawn(TEXT, 25)[4..],
            [" a|b c | d │ open, not", "           │ merged", " end"]
        );
    }

    #[test]
    fn a_table_too_wide_for_its_columns_is_a_list() {
        assert_eq!(
            drawn("| A | B |\n|---|---|\n| one long | two long |\n| x | |", 16),
            [" A: one long", " B: two long", "", " A: x"]
        );
    }

    #[test]
    fn lines_with_a_bar_and_no_rule_stay_text() {
        assert_eq!(drawn("| a | b |\nx", 40), [" | a | b |", " x"]);
        assert_eq!(
            drawn("```\n| a |\n|---|\n```", 40),
            ["   | a |", "   |---|"]
        );
    }
}
