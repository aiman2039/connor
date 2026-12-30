//! When the screen is drawn: at once after a change, at the pace of the moving mark while
//! something works, and else once a second for what follows the clock.

use std::time::{Duration, Instant};

/// The mark of a run turns every 120 ms.
const MOVING: Duration = Duration::from_millis(100);
const STILL: Duration = Duration::from_secs(1);

#[derive(Debug, Default)]
pub struct Pace {
    /// `None`: something changed since the last draw.
    drawn: Option<Instant>,
}

impl Pace {
    pub fn changed(&mut self) {
        self.drawn = None;
    }

    /// True when the screen must be drawn at `now`; the caller then draws it.
    pub fn due(&mut self, now: Instant, moving: bool) -> bool {
        let wait = if moving { MOVING } else { STILL };
        let due = self
            .drawn
            .is_none_or(|at| now.saturating_duration_since(at) >= wait);
        if due {
            self.drawn = Some(now);
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_still_screen_is_drawn_once_a_second_and_a_change_at_once() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut pace = Pace::default();
        assert!(pace.due(at(0), false));
        assert!(!pace.due(at(50), false) && !pace.due(at(950), false));
        assert!(pace.due(at(1000), false));
        pace.changed();
        assert!(pace.due(at(1001), false));
        assert!(!pace.due(at(1050), true));
        assert!(pace.due(at(1101), true));
    }
}
