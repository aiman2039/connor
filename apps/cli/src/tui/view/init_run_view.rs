//! Draws the run: how far it is, its components in groups, and the picked one.

use std::time::Instant;

use connor_backend::llm::{CostEstimate, RateLimit};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::lines::LineHelpers;
use super::palette::{ACCENT, BAD, BOLD, CHOSEN, DIM, GOOD, OPEN_LABEL, WAITS, WAITS_LABEL};
use super::render::Render;
use crate::init_run::{Count, Group, Mark, Phase, Row, RunProgress};
use crate::tui::init_run::{RunBrief, RunView};

/// From this width the details show next to the list.
const TWO_PANES: usize = 100;
/// The cells of the progress bar, and on a narrow screen.
const BAR: usize = 50;
const SHORT_BAR: usize = 24;
/// The cells of the bar of one step.
const STEP_BAR: usize = 10;
/// Columns of the four marks, and of the state at the end of a row.
const MARKS: usize = 7;
const STATE: usize = 22;
/// Below this width a row has no state.
const NO_STATE: usize = 36;
/// Between two numbers of a line.
const GAP: &str = "   ";

pub struct InitRunView<'a>(pub &'a RunView);

impl InitRunView<'_> {
    pub fn lines(&self, width: usize, height: usize) -> Vec<Line<'static>> {
        self.lines_at(width, height, Instant::now())
    }

    fn lines_at(&self, width: usize, height: usize, now: Instant) -> Vec<Line<'static>> {
        let mut out = vec![
            self.title(width, now),
            self.bar(width),
            self.numbers(width, now),
            Line::raw(""),
        ];
        let room = height.saturating_sub(out.len());
        self.0.sized(room);
        if self.0.details {
            out.extend(self.details(width, room, now));
        } else if width < TWO_PANES {
            out.extend(self.list(width, room, now));
        } else {
            let left = width * 4 / 7;
            let list = self.list(left, room, now);
            let details = self.details(width - left - 2, room, now);
            out.extend(list.into_iter().zip(details).map(|(mut row, detail)| {
                let used: usize = row.spans.iter().map(Span::width).sum();
                row.spans
                    .push(Span::raw(" ".repeat(left.saturating_sub(used))));
                row.spans.push(Span::styled("│ ", DIM));
                row.spans.extend(detail.spans);
                row
            }));
        }
        out
    }

    fn left_ms(run: &RunProgress, now: Instant) -> Option<u64> {
        let left = run.left(now)?;
        u64::try_from(left.as_millis()).ok()
    }

    /// The state and the time; the model at the right when it fits.
    fn title(&self, width: usize, now: Instant) -> Line<'static> {
        let (state, label) = if self.0.run.waits() {
            (" Needs you ", WAITS_LABEL)
        } else if self.0.run.paused() {
            (" Paused ", WAITS_LABEL)
        } else {
            (" Running ", OPEN_LABEL)
        };
        let mut time = format!("  {}", Render::clock(self.0.run.elapsed(now).as_secs()));
        let label_cells = LineHelpers::cells(" Init  ") + state.len();
        if let Some(left) = Self::left_ms(&self.0.run, now) {
            let long = format!("{time}{GAP}about {} left", RateLimit::span(left));
            if label_cells + LineHelpers::cells(&long) <= width {
                time = long;
            }
        }
        let used = label_cells + LineHelpers::cells(&time);
        let mut spans = vec![
            Span::styled(" Init  ", BOLD),
            Span::styled(state, label),
            Span::raw(time),
        ];
        let right = LineHelpers::cells(&self.0.runs_on);
        if used + GAP.len() + right < width {
            spans.push(Span::raw(" ".repeat(width - used - right - 1)));
            spans.push(Span::styled(self.0.runs_on.clone(), DIM));
        }
        Line::from(spans)
    }

    fn cells(done: usize, of: usize, cells: usize) -> (String, String) {
        let full = (done * cells).checked_div(of).unwrap_or(0).min(cells);
        ("█".repeat(full), "░".repeat(cells - full))
    }

    fn bar(&self, width: usize) -> Line<'static> {
        let (ended, estimate) = (self.0.run.ended(), self.0.run.estimate);
        let text = format!("  {ended} of ~{estimate} requests");
        // The percent and the free columns take 8.
        let room = width.saturating_sub(LineHelpers::cells(&text) + 8);
        let cells = if width < TWO_PANES { SHORT_BAR } else { BAR }.min(room);
        let (full, rest) = Self::cells(ended, estimate, cells);
        let part = (ended * 100).checked_div(estimate).unwrap_or(0).min(100);
        Line::from(vec![
            Span::styled(format!(" {full}"), GOOD),
            Span::styled(rest, DIM),
            Span::raw(format!("  {part}%")),
            Span::styled(text, DIM),
        ])
    }

    /// Tokens, cost, workers, speed and failures; a narrow screen drops the less important.
    fn numbers(&self, width: usize, now: Instant) -> Line<'static> {
        let run = &self.0.run;
        // How soon a number goes away (the highest first), its text and its color.
        let mut parts: Vec<(u8, String, Style)> = Vec::new();
        if run.tokens() > 0 {
            let tokens = Render::short_number(run.tokens());
            parts.push((3, format!("{tokens} tokens"), Style::new()));
        }
        if let Some(cost) = run.cost() {
            parts.push((1, CostEstimate::dollars(cost), Style::new()));
        }
        let workers = match run.workers {
            1 => "1 worker".to_string(),
            n => format!("{n} workers"),
        };
        parts.push((0, workers, Style::new()));
        if run.waits() {
            parts.push((1, "nothing else to do".to_string(), WAITS));
        } else if run.paused() {
            let open = match run.open() {
                0 => "nothing open".to_string(),
                n => format!("{n} still open"),
            };
            parts.push((1, open, WAITS));
        } else if let Some(rate) = run.rate(now) {
            parts.push((4, format!("{rate} requests/min"), Style::new()));
        }
        if let Some(most) = run.max_calls {
            parts.push((2, format!("at most {most} requests"), Style::new()));
        }
        if let Some(most) = run.max_cost {
            let most = CostEstimate::dollars(most);
            let most = most.trim_start_matches('~');
            let (text, style) = if run.over_cost() {
                (format!("{most} limit reached"), WAITS)
            } else {
                (format!("pause at {most}"), Style::new())
            };
            parts.push((2, text, style));
        }
        if run.failed > 0 {
            parts.push((0, format!("{} failed", run.failed), BAD));
        }
        let used = |parts: &[(u8, String, Style)]| -> usize {
            parts
                .iter()
                .map(|(_, text, _)| LineHelpers::cells(text) + GAP.len())
                .sum()
        };
        while used(&parts) > width
            && let Some(least) = parts.iter().map(|(order, ..)| *order).max()
            && least > 0
        {
            parts.retain(|(order, ..)| *order != least);
        }
        let mut spans = vec![Span::raw(" ")];
        for (at, (_, text, style)) in parts.into_iter().enumerate() {
            if at > 0 {
                spans.push(Span::raw(GAP));
            }
            spans.push(Span::styled(text, style));
        }
        Line::from(spans)
    }

    // ----- the list -----

    fn list(&self, width: usize, room: usize, now: Instant) -> Vec<Line<'static>> {
        let picked = self.0.picked();
        let mut lines = Vec::new();
        // The component of each line; a title has none.
        let mut folders = Vec::new();
        for (group, rows) in self.0.run.groups() {
            let style = match group {
                Group::NeedsYou => WAITS,
                Group::Working => ACCENT,
                Group::Ready | Group::Applied => GOOD,
                Group::Waiting | Group::Skipped => DIM,
            };
            lines.push(Line::from(vec![
                Span::styled(format!(" {}", group.title()), style.patch(BOLD)),
                Span::styled(format!("  {}", rows.len()), DIM),
            ]));
            folders.push(None);
            for folder in rows {
                lines.push(self.row(folder, group, Some(folder) == picked, width, now));
                folders.push(Some(folder));
            }
        }
        let at = folders
            .iter()
            .position(|folder| folder.is_some() && *folder == picked)
            .unwrap_or(0);
        let total = lines.len();
        // The last row counts what is below it.
        let fits = if total > room {
            room.saturating_sub(1)
        } else {
            room
        };
        let top = at.saturating_sub(fits / 2).min(total.saturating_sub(fits));
        let below = folders.iter().skip(top + fits).flatten().count();
        let mut lines: Vec<_> = lines.into_iter().skip(top).take(fits).collect();
        if below > 0 {
            lines.push(Line::styled(format!("   ↓ {below} more"), DIM));
        }
        lines.resize(room, Line::raw(""));
        lines
    }

    fn row(
        &self,
        folder: &str,
        group: Group,
        picked: bool,
        width: usize,
        now: Instant,
    ) -> Line<'static> {
        // Without room for the words, the marks say it.
        let state_width = if width < NO_STATE {
            0
        } else {
            STATE.min(width / 3)
        };
        let name_width = width.saturating_sub(3 + 2 + MARKS + 2 + state_width + 1);
        let name = LineHelpers::pad(&Self::tail(folder, name_width), name_width);
        let (mark, style) = if picked {
            (" › ", CHOSEN)
        } else {
            ("   ", Style::new())
        };
        let mut spans = vec![Span::styled(format!("{mark}{name}  "), style)];
        for (at, phase) in Phase::ALL.into_iter().enumerate() {
            let (sign, style) = Self::sign(self.0.run.mark(folder, phase));
            let gap = if at == 0 { "" } else { " " };
            spans.push(Span::styled(format!("{gap}{sign}"), style));
        }
        if state_width == 0 {
            return Line::from(spans);
        }
        spans.push(Span::raw("  "));
        let (state, style) = self.state(folder, group, now);
        spans.push(Span::styled(LineHelpers::cut(&state, state_width), style));
        Line::from(spans)
    }

    fn sign(mark: Mark) -> (&'static str, Style) {
        match mark {
            Mark::Open => ("○", DIM),
            Mark::Now => ("◐", ACCENT),
            Mark::Done => ("●", GOOD),
            Mark::Failed => ("✕", BAD),
            Mark::NotNeeded => ("·", DIM),
        }
    }

    /// What a component does, in a few words.
    fn state(&self, folder: &str, group: Group, now: Instant) -> (String, Style) {
        let Some(row) = self.0.run.row(folder) else {
            return (String::new(), DIM);
        };
        match group {
            Group::NeedsYou => {
                let text = match row.issues.len() {
                    1 => "1 claim rejected".to_string(),
                    n => format!("{n} claims rejected"),
                };
                (text, WAITS)
            }
            Group::Working => {
                let Some((phase, since)) = self.0.run.now(folder) else {
                    return (String::new(), DIM);
                };
                let Count { done, of } = row.count(phase);
                let part = if of > 1 {
                    format!(" {}/{of}", (done + 1).min(of))
                } else {
                    String::new()
                };
                let time = Render::clock(now.saturating_duration_since(since).as_secs());
                (format!("{}{part}  {time}", phase.name()), ACCENT)
            }
            Group::Ready => match row.changed() {
                (0, 0) => ("no change".to_string(), DIM),
                (added, removed) => (format!("+{added} −{removed}"), GOOD),
            },
            Group::Waiting if row.again => ("again, soon".to_string(), ACCENT),
            Group::Waiting => {
                let next = self.0.run.next(folder).map_or("", Phase::name);
                let soon = if row.first { ", first" } else { "" };
                (format!("next: {next}{soon}"), DIM)
            }
            Group::Applied => ("written".to_string(), DIM),
            Group::Skipped => ("not done".to_string(), DIM),
        }
    }

    /// The end of a path: the folder itself says more than its parents.
    fn tail(text: &str, max: usize) -> String {
        if LineHelpers::cells(text) <= max {
            return text.to_string();
        }
        let mut used = 1;
        let mut kept: Vec<char> = text
            .chars()
            .rev()
            .take_while(|ch| {
                used += LineHelpers::columns(*ch);
                used <= max
            })
            .collect();
        kept.push('…');
        kept.iter().rev().collect()
    }

    // ----- the details -----

    /// The picked component: what goes on, its steps, what the review says, its change.
    fn details(&self, width: usize, room: usize, now: Instant) -> Vec<Line<'static>> {
        let found = self
            .0
            .picked()
            .and_then(|folder| Some((folder, self.0.run.row(folder)?)));
        let mut lines = Vec::new();
        if let Some((folder, row)) = found {
            let text = width.saturating_sub(2);
            lines.push(Line::styled(format!(" {}", Self::tail(folder, text)), BOLD));
            lines.extend(Self::wrapped(&self.sentence(folder, row, now), width, DIM));
            lines.push(Line::raw(""));
            lines.extend(Phase::ALL.map(|phase| self.step_line(folder, row, phase, width)));
            if let Some(note) = &row.note {
                lines.extend([Line::raw(""), Line::styled(" Your note", BOLD)]);
                lines.extend(Self::wrapped(note, width, Style::new()));
            }
            if !row.issues.is_empty() {
                lines.extend([Line::raw(""), Line::styled(" The review says", BOLD)]);
                for issue in &row.issues {
                    let style = if issue.starts_with("HIGH") {
                        BAD
                    } else {
                        WAITS
                    };
                    let (word, rest) = issue.split_once([' ', ':']).unwrap_or((issue, ""));
                    lines.push(Line::styled(
                        LineHelpers::cut(&format!(" {word}"), width),
                        style,
                    ));
                    let rest = rest.trim_start_matches([':', ' ']);
                    lines.extend(Self::wrapped(rest, width, Style::new()));
                }
            }
            if let Some(error) = &row.error {
                lines.extend([Line::raw(""), Line::styled(" What went wrong last", BOLD)]);
                lines.extend(Self::wrapped(error, width, BAD));
            }
            if !row.diff.is_empty() {
                let (added, removed) = row.changed();
                let title = format!(" The change  +{added} −{removed}");
                lines.extend([Line::raw(""), Line::styled(title, BOLD)]);
                lines.extend(
                    row.diff
                        .lines()
                        .filter(|l| !l.starts_with("--- ") && !l.starts_with("+++ "))
                        .map(|line| {
                            let style = match line.as_bytes().first() {
                                Some(b'+') => GOOD,
                                Some(b'-') => BAD,
                                _ => DIM,
                            };
                            let line = line.replace('\t', "    ");
                            Line::styled(format!(" {}", LineHelpers::cut(&line, text)), style)
                        }),
                );
            }
        }
        let top = self.0.first_row(lines.len());
        let below = lines.len().saturating_sub(top + room);
        let mut lines: Vec<_> = lines.into_iter().skip(top).take(room).collect();
        if below > 0
            && let Some(last) = lines.last_mut()
        {
            let more = format!(" ↓ {} more lines, PgDn", below + 1);
            *last = Line::styled(LineHelpers::cut(&more, width), DIM);
        }
        lines.resize(room, Line::raw(""));
        lines
    }

    fn wrapped(text: &str, width: usize, style: Style) -> impl Iterator<Item = Line<'static>> {
        LineHelpers::wrap(text, width.saturating_sub(2))
            .into_iter()
            .map(move |line| Line::styled(format!(" {line}"), style))
    }

    fn sentence(&self, folder: &str, row: &Row, now: Instant) -> String {
        match self.0.run.group(folder) {
            Group::NeedsYou => {
                "The review rejected claims that the model did not correct. Enter: try again, give a note, or skip it.".into()
            }
            Group::Working => self.0.run.now(folder).map_or_default(|(phase, since)| {
                let time = Render::clock(now.saturating_duration_since(since).as_secs());
                format!("The model works on the step \"{}\" since {time}.", phase.name())
            }),
            Group::Ready if row.issues.is_empty() => "The review passed.".into(),
            Group::Ready => "The model corrected the text, and the review passed.".into(),
            Group::Applied => {
                "Written to the main checkout. Its evidence comes with the preview at the end.".into()
            }
            Group::Waiting if row.again => "Waits for another review.".into(),
            Group::Waiting if self.0.run.paused() => "Waits: the run is paused.".into(),
            Group::Waiting => {
                "Waits for a free worker. A review also waits for the components inside it.".into()
            }
            Group::Skipped => "No result in this run. The next run tries it again.".into(),
        }
    }

    fn step_line(&self, folder: &str, row: &Row, phase: Phase, width: usize) -> Line<'static> {
        let mark = self.0.run.mark(folder, phase);
        let (sign, style) = Self::sign(mark);
        let Count { done, of } = row.count(phase);
        let mut spans = vec![
            Span::raw(" "),
            Span::styled(sign, style),
            Span::raw(format!(" {}  ", LineHelpers::pad(phase.name(), 6))),
        ];
        let text = match (mark, of) {
            (Mark::NotNeeded, _) => "not needed",
            (_, 0) => "only when the review rejects",
            _ => "",
        };
        if text.is_empty() {
            let (full, rest) = Self::cells(done, of, STEP_BAR.min(width.saturating_sub(24)));
            spans.push(Span::styled(full, style));
            spans.push(Span::styled(rest, DIM));
            spans.push(Span::raw(format!("  {done} of {of}")));
        } else {
            let room = width.saturating_sub(12);
            spans.push(Span::styled(LineHelpers::cut(text, room), DIM));
        }
        Line::from(spans)
    }
}

impl InitRunView<'_> {
    /// `◐ Init 177 of ~397 requests · about 16 min left  2 need you     /init shows it`
    pub fn brief(run: RunBrief, width: usize) -> Line<'static> {
        let RunBrief {
            ended,
            estimate,
            left_ms,
            need_you,
            paused,
            waits,
        } = run;
        let left = left_ms.map(RateLimit::span);
        let (mark, style) = if paused || waits {
            ("‖", WAITS)
        } else {
            ("◐", ACCENT)
        };
        let long = {
            let left = match (&left, paused) {
                (_, true) => " · paused".to_string(),
                (Some(left), _) => format!(" · about {left} left"),
                (None, _) => String::new(),
            };
            let need = match need_you {
                0 => String::new(),
                1 => "  1 needs you".to_string(),
                n => format!("  {n} need you"),
            };
            (format!(" Init {ended} of ~{estimate} requests{left}"), need)
        };
        let short = {
            let left = match (left, paused) {
                (_, true) => " · paused".to_string(),
                (Some(left), _) => format!(" · {left}"),
                (None, _) => String::new(),
            };
            let need = if need_you > 0 {
                format!("  {need_you} !")
            } else {
                String::new()
            };
            (format!(" Init {ended}/{estimate}{left}"), need)
        };
        let (long, short) = if waits {
            let text = " Init is done and waits for you".to_string();
            ((text, long.1), (" Init waits".to_string(), short.1))
        } else {
            (long, short)
        };
        let show = "/init shows it";
        let cells = |(text, need): &(String, String)| {
            2 + LineHelpers::cells(text) + LineHelpers::cells(need)
        };
        let end = GAP.len() + show.len() + 1;
        let (text, need) = if cells(&long) + end <= width {
            long
        } else {
            short
        };
        let used = 2 + LineHelpers::cells(&text) + LineHelpers::cells(&need);
        let mut spans = vec![
            Span::styled(format!(" {mark}"), style),
            Span::raw(text),
            Span::styled(need, WAITS),
        ];
        if used + end <= width {
            spans.push(Span::raw(" ".repeat(width - used - show.len() - 1)));
            spans.push(Span::styled(show, DIM));
        }
        Line::from(spans)
    }
}

#[cfg(test)]
#[path = "init_run_view_tests.rs"]
mod tests;
