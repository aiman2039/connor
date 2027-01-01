//! The window of an `/init --auto --refresh` run: its components, what each one does, and
//! the keys that change the run.

#[cfg(test)]
pub mod tests;

use std::cell::Cell;

use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseEventKind};

use crate::init_run::{Group, RunProgress};

/// What the user does with the run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunAct {
    /// Pauses, or goes on.
    Pause,
    MoreWorkers,
    FewerWorkers,
    /// The menu with everything the user can do.
    Menu,
    Stop,
}

/// What a key did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Did {
    /// The key is not for this window.
    Nothing,
    Moved,
    Act(RunAct),
}

/// The run in one line, for the chat while the window is hidden.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunBrief {
    pub ended: usize,
    pub estimate: usize,
    pub left_ms: Option<u64>,
    pub need_you: usize,
    pub paused: bool,
}

impl RunBrief {
    pub fn of(run: &RunProgress) -> Self {
        Self {
            ended: run.ended(),
            estimate: run.estimate,
            left_ms: run
                .left(std::time::Instant::now())
                .and_then(|left| u64::try_from(left.as_millis()).ok()),
            need_you: run.groups().get(&Group::NeedsYou).map_or(0, Vec::len),
            paused: run.paused(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunView {
    /// Who does the work: `claude → opus → high`.
    pub runs_on: String,
    pub run: RunProgress,
    /// The picked component; `None`: the first one.
    pick: Option<String>,
    /// The details take the whole window.
    pub details: bool,
    /// The first row of the details shown.
    scroll: usize,
    /// How far the details can scroll, and the rows of the list or the details; the last
    /// draw sets them.
    most: Cell<usize>,
    room: Cell<usize>,
}

impl RunView {
    pub fn new(runs_on: String, run: RunProgress) -> Self {
        Self {
            runs_on,
            run,
            pick: None,
            details: false,
            scroll: 0,
            most: Cell::new(0),
            room: Cell::new(0),
        }
    }

    /// The newest progress. The choice stays on its component when that changes its group.
    pub fn update(&mut self, run: RunProgress) {
        if self.pick.is_none() {
            self.pick = self.picked().map(str::to_string);
        }
        self.run = run;
    }

    /// What the last draw had room for.
    pub fn sized(&self, room: usize) {
        self.room.set(room);
    }

    /// The first row of `rows` rows of details to draw.
    pub fn first_row(&self, rows: usize) -> usize {
        let most = rows.saturating_sub(self.room.get());
        self.most.set(most);
        self.scroll.min(most)
    }

    pub fn picked(&self) -> Option<&str> {
        match &self.pick {
            Some(pick) => Some(pick),
            None => self.run.groups().into_values().flatten().next(),
        }
    }

    pub fn hints(&self) -> Vec<&'static str> {
        let (enter, esc) = if self.details {
            ("↑↓ scroll", "Esc back")
        } else {
            ("↑↓ choose", "Esc hide")
        };
        let space = if self.run.paused() {
            "Space go on"
        } else {
            "Space pause"
        };
        let mut hints = vec![enter, esc, space, "/ run menu", "+ − workers"];
        if !self.details {
            hints.insert(1, "Enter details");
        }
        hints
    }

    pub fn handle(&mut self, event: &Event) -> Did {
        match event {
            Event::Key(key)
                if key.kind != KeyEventKind::Release
                    && !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.key(key.code)
            }
            Event::Mouse(mouse) => {
                match mouse.kind {
                    MouseEventKind::ScrollUp => self.step(-1),
                    MouseEventKind::ScrollDown => self.step(1),
                    _ => return Did::Nothing,
                }
                Did::Moved
            }
            _ => Did::Nothing,
        }
    }

    fn key(&mut self, code: KeyCode) -> Did {
        let page = self.room.get().saturating_sub(1).max(1).cast_signed();
        match code {
            KeyCode::Up => self.step(-1),
            KeyCode::Down => self.step(1),
            KeyCode::PageUp => self.scroll_by(-page),
            KeyCode::PageDown => self.scroll_by(page),
            KeyCode::Enter => self.details = true,
            KeyCode::Esc if self.details => {
                self.details = false;
                self.scroll = 0;
            }
            KeyCode::Char(' ') => return Did::Act(RunAct::Pause),
            // The same key without Shift.
            KeyCode::Char('+' | '=') => return Did::Act(RunAct::MoreWorkers),
            KeyCode::Char('-' | '_') => return Did::Act(RunAct::FewerWorkers),
            KeyCode::Char('/') => return Did::Act(RunAct::Menu),
            _ => return Did::Nothing,
        }
        Did::Moved
    }

    /// Another component, or another row while the details have the window.
    fn step(&mut self, delta: isize) {
        if self.details {
            self.scroll_by(delta);
            return;
        }
        let groups = self.run.groups();
        let order: Vec<&str> = groups.into_values().flatten().collect();
        let Some(last) = order.len().checked_sub(1) else {
            return;
        };
        let at = order
            .iter()
            .position(|folder| Some(*folder) == self.picked());
        let next = at.unwrap_or(0).saturating_add_signed(delta).min(last);
        let next = order[next].to_string();
        self.pick = Some(next);
        self.scroll = 0;
    }

    fn scroll_by(&mut self, delta: isize) {
        let most = self.most.get();
        self.scroll = self.scroll.min(most).saturating_add_signed(delta).min(most);
    }
}
