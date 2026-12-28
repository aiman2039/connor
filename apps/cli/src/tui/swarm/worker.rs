//! The rows of a lead's workers and the total of the lead.
//!
//! The columns have fixed places, so a live value does not move the others. In a narrow
//! terminal they go one by one: speed, changed files, cost, then what the worker does now.
//! The state and the component stay.

use connor_backend::agent::{LeadBudget, RunOutcome, ThreadRunStatus, ThreadSummary};
use connor_backend::llm::CostEstimate;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::activity::Doing;
use crate::tui::view::lines::{ACCENT, DIM, LineHelpers};

/// `needs you`.
const STATE: usize = 9;
/// `120 tok/s`.
const SPEED: usize = 9;
/// `cost n/a`.
const COST: usize = 8;
/// `12 files`.
const FILES: usize = 8;
/// Between two columns.
const GAP: usize = 2;
/// A column at the right shows only when what the worker does now has this much room.
const NOW: usize = 16;
/// With this much room the to-do count has its word.
const WORDS: usize = 26;

/// In the order of the total line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkerState {
    Needs,
    Error,
    Stalled,
    Working,
    Stopped,
    Done,
    /// No run yet, or another process runs it.
    Idle,
}

impl WorkerState {
    const ALL: [Self; 7] = [
        Self::Needs,
        Self::Error,
        Self::Stalled,
        Self::Working,
        Self::Stopped,
        Self::Done,
        Self::Idle,
    ];

    pub fn of(thread: &ThreadSummary) -> Self {
        match (thread.status, thread.ended) {
            (ThreadRunStatus::Blocked, _) => Self::Needs,
            (ThreadRunStatus::Working, _) if thread.stalled_secs.is_some() => Self::Stalled,
            (ThreadRunStatus::Working, _) => Self::Working,
            (ThreadRunStatus::Error, _)
            | (_, Some(RunOutcome::Failed | RunOutcome::Interrupted)) => Self::Error,
            (_, Some(RunOutcome::Cancelled | RunOutcome::StepLimit | RunOutcome::HookBlocked)) => {
                Self::Stopped
            }
            (_, Some(RunOutcome::Done)) => Self::Done,
            (_, None) => Self::Idle,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Needs => "needs you",
            Self::Error => "error",
            Self::Stalled => "stalled",
            Self::Working => "working",
            Self::Stopped => "stopped",
            Self::Done => "done",
            Self::Idle => "idle",
        }
    }

    fn style(self) -> Style {
        match self {
            Self::Needs => Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
            Self::Error => Style::new().fg(Color::Red),
            Self::Stalled => Style::new().fg(Color::Yellow),
            Self::Working => Style::new(),
            Self::Stopped | Self::Done | Self::Idle => DIM,
        }
    }

    pub fn runs(self) -> bool {
        matches!(self, Self::Working | Self::Stalled)
    }
}

/// One worker of a lead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worker {
    pub state: WorkerState,
    pub component: String,
    /// Runs on an agent CLI, which reports no tokens.
    pub cli: bool,
    /// What it waits for, does, or did last.
    pub doing: Doing,
    speed: String,
    cost: String,
    /// Changed files in its worktree, when they were counted.
    pub files: Option<usize>,
    /// The longest component name among the workers of the lead.
    pub names: usize,
}

impl Worker {
    /// `reason`: why the thread list says it waits or stopped.
    pub fn of(thread: &ThreadSummary, reason: &str) -> Self {
        let state = WorkerState::of(thread);
        let text = match (state, thread.ended) {
            (WorkerState::Needs | WorkerState::Stalled, _) => reason.to_string(),
            (WorkerState::Error, Some(RunOutcome::Interrupted)) => {
                "Connor stopped during the run".to_string()
            }
            (WorkerState::Error, _) if reason.is_empty() => "Stopped by an error".to_string(),
            (WorkerState::Error, _) => reason.to_string(),
            (_, Some(RunOutcome::StepLimit)) => "At the step limit".to_string(),
            (_, Some(RunOutcome::HookBlocked)) => "A hook blocked the message".to_string(),
            (WorkerState::Done | WorkerState::Stopped, _) => {
                thread.last_reply.clone().unwrap_or_default()
            }
            _ => String::new(),
        };
        let cli = !thread.cost.tokens_reported;
        let component = thread.scope.clone().unwrap_or_else(|| ".".to_string());
        Self {
            state,
            names: component.chars().count(),
            component,
            cli,
            doing: Doing { text, todo: None },
            speed: if cli {
                "n/a tok/s".to_string()
            } else {
                LineHelpers::speed(thread.speed).unwrap_or_default()
            },
            cost: thread
                .cost
                .micro_usd
                .map_or_else(|| "cost n/a".to_string(), CostEstimate::dollars),
            files: None,
        }
    }

    /// The place among the workers of a lead: who needs the user first, then by age. A
    /// worker that starts, stops or saves keeps its place.
    pub fn place(thread: &ThreadSummary) -> (u8, u64, &str) {
        let first = match thread.status {
            ThreadRunStatus::Blocked => 0,
            ThreadRunStatus::Error => 1,
            _ => 2,
        };
        (first, thread.header.created_ms, &thread.header.id)
    }

    /// When it reads a message sent now.
    pub fn reads(&self) -> &'static str {
        match self.state {
            // An agent CLI takes nothing inside a turn.
            WorkerState::Needs | WorkerState::Working | WorkerState::Stalled if self.cli => {
                "it reads it when its turn ends"
            }
            WorkerState::Needs => "it reads it after your answer",
            WorkerState::Working | WorkerState::Stalled => "it reads it after its step",
            _ => "it starts a run",
        }
    }

    fn files_text(&self) -> String {
        match self.files {
            None => String::new(),
            Some(1) => "1 file".to_string(),
            Some(n) => format!("{n} files"),
        }
    }

    /// The whole row in words, for its menu.
    pub fn details(&self) -> Vec<String> {
        let todo = self
            .doing
            .todo
            .map(|(done, all)| format!("todo {done}/{all}"));
        let now = [Some(self.doing.text.clone()), todo];
        let used = [
            Some(self.speed.clone()),
            Some(self.cost.clone()),
            Some(self.files_text())
                .filter(|f| !f.is_empty())
                .map(|f| format!("{f} changed")),
        ];
        [&now[..], &used[..]]
            .iter()
            .map(|parts| {
                let parts: Vec<&str> = parts
                    .iter()
                    .flatten()
                    .map(String::as_str)
                    .filter(|p| !p.is_empty())
                    .collect();
                parts.join(", ")
            })
            .filter(|line| !line.is_empty())
            .collect()
    }

    /// The row in `width` columns.
    pub fn line(&self, selected: bool, indent: usize, width: usize) -> Line<'static> {
        let start = format!(
            " {} {}",
            if selected { "›" } else { " " },
            "  ".repeat(indent.min(4))
        );
        let room = width.saturating_sub(1 + start.chars().count() + STATE + GAP);
        let name = self.names.min((width / 4).max(12)).min(room);
        let left = room - name;
        let files = self.files_text();
        let sets: [&[(&str, usize)]; 3] = [
            &[(&self.speed, SPEED), (&self.cost, COST), (&files, FILES)],
            &[(&self.cost, COST), (&files, FILES)],
            &[(&self.cost, COST)],
        ];
        let wide = |set: &[(&str, usize)]| set.iter().map(|(_, w)| w + GAP).sum::<usize>();
        let right = sets
            .into_iter()
            .find(|set| left >= wide(set) + GAP + NOW)
            .unwrap_or_default();
        let now = left.saturating_sub(wide(right) + GAP);
        // Too narrow for both: the component keeps the room.
        let (name, now) = if now < 8 { (room, 0) } else { (name, now) };
        let label = if selected {
            ACCENT.add_modifier(Modifier::BOLD)
        } else {
            Style::new()
        };
        let quiet = matches!(
            self.state,
            WorkerState::Done | WorkerState::Stopped | WorkerState::Idle
        );
        let component = Self::end_of(&self.component, name);
        let mut spans = vec![
            Span::styled(start, label),
            Span::styled(format!("{:STATE$}", self.state.name()), self.state.style()),
            Span::styled(format!("  {component:name$}"), label),
        ];
        if now > 0 {
            let text = self.now(now);
            let style = if quiet { DIM } else { Style::new() };
            spans.push(Span::styled(format!("  {text:now$}"), style));
        }
        for (text, wide) in right {
            let text = LineHelpers::cut(text, *wide);
            spans.push(Span::styled(format!("  {text:>wide$}"), DIM));
        }
        Line::from(spans)
    }

    /// What it does now in `room` columns; the to-do count is not cut.
    fn now(&self, room: usize) -> String {
        let todo = match self.doing.todo {
            None => String::new(),
            Some((done, all)) if room >= WORDS => format!(", todo {done}/{all}"),
            Some((done, all)) => format!(" {done}/{all}"),
        };
        let left = room.saturating_sub(todo.chars().count());
        let mut text = self.doing.text.clone();
        // The name of a file says more than the start of its path.
        if text.chars().count() > left && (self.state.runs() || self.state == WorkerState::Needs) {
            let names = text.split(' ').map(|w| w.rsplit('/').next().unwrap_or(w));
            text = names.collect::<Vec<_>>().join(" ");
        }
        let text = LineHelpers::cut(&text, left);
        LineHelpers::cut(&format!("{text}{todo}"), room)
    }

    /// The end of a path: that part tells components apart.
    fn end_of(path: &str, room: usize) -> String {
        let count = path.chars().count();
        if count <= room {
            return path.to_string();
        }
        let tail: String = path.chars().skip(count + 1 - room.max(1)).collect();
        format!("…{tail}")
    }
}

/// The total of a lead's workers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeadTotal {
    /// Of its listed workers.
    pub states: Vec<WorkerState>,
    pub budget: LeadBudget,
}

impl LeadTotal {
    fn counts(&self) -> String {
        let counts: Vec<String> = WorkerState::ALL
            .into_iter()
            .filter_map(|state| {
                let n = self.states.iter().filter(|s| **s == state).count();
                (n > 0).then(|| match (state, n) {
                    (WorkerState::Needs, 2..) => format!("{n} need you"),
                    _ => format!("{n} {}", state.name()),
                })
            })
            .collect();
        counts.join(", ")
    }

    /// The used and allowed money and CLI runs, the longest text first.
    fn used(&self) -> [String; 3] {
        let LeadBudget {
            spent,
            cost_cap,
            cli_runs,
            cli_cap,
        } = &self.budget;
        let spent = CostEstimate::dollars(*spent);
        let cap = cost_cap.map(|cap| {
            let usd = cap as f64 / 1_000_000.0;
            if cap % 1_000_000 == 0 {
                format!("${usd:.0}")
            } else {
                format!("${usd:.2}")
            }
        });
        let (long, short) = cap.map_or_else(
            || (format!("{spent}, no cost cap"), spent.clone()),
            |cap| (format!("{spent} of {cap}"), format!("{spent}/{cap}")),
        );
        if *cli_runs == 0 {
            return [long, short.clone(), short];
        }
        [
            format!("{long}, {cli_runs} of {cli_cap} CLI runs"),
            format!("{short}, CLI {cli_runs}/{cli_cap}"),
            short,
        ]
    }

    /// The whole total in words, for the lead's menu.
    pub fn details(&self) -> Vec<String> {
        let [used, ..] = self.used();
        vec![self.counts(), used]
    }

    /// The total in `width` columns: the longest texts that fit.
    pub fn line(&self, indent: usize, width: usize) -> Line<'static> {
        let start = " ".repeat(3 + 2 * indent.min(4));
        let room = width.saturating_sub(start.len() + 1);
        let counts = self.counts();
        let named = match self.states.len() {
            1 => format!("1 worker: {counts}"),
            n => format!("{n} workers: {counts}"),
        };
        let [long, middle, short] = self.used();
        let fits =
            |left: &str, right: &str| left.chars().count() + GAP + right.chars().count() <= room;
        let (left, right) = [
            (&named, &long),
            (&counts, &long),
            (&named, &middle),
            (&counts, &middle),
        ]
        .into_iter()
        .find(|(left, right)| fits(left, right))
        .unwrap_or((&counts, &short));
        let used = right.chars().count();
        let left = LineHelpers::cut(left, room.saturating_sub(used + GAP));
        let gap = room.saturating_sub(left.chars().count() + used);
        let over = self
            .budget
            .cost_cap
            .is_some_and(|cap| self.budget.spent >= cap);
        let style = if over {
            Style::new().fg(Color::Red)
        } else {
            DIM
        };
        Line::from(vec![
            Span::styled(format!("{start}{left}{}", " ".repeat(gap)), DIM),
            Span::styled(right.clone(), style),
        ])
    }
}

/// What a row of the thread list shows besides the thread itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SwarmRow {
    Lead(LeadTotal),
    Worker(Worker),
}

impl SwarmRow {
    pub fn worker(&self) -> Option<&Worker> {
        match self {
            Self::Worker(worker) => Some(worker),
            Self::Lead(_) => None,
        }
    }

    pub fn details(&self) -> Vec<String> {
        match self {
            Self::Lead(total) => total.details(),
            Self::Worker(worker) => worker.details(),
        }
    }
}
