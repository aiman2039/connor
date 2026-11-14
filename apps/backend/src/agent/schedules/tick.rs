//! Which schedules run now. `connor serve` calls [`ScheduleBook::tick`] every 30 s under
//! the store lock, then starts the schedules it returns.
//!
//! Rules (#784):
//! - A due time more than [`LATE_LIMIT_MS`] ago is missed (`connor serve` was not running,
//!   or the machine slept): it is skipped and counted in `missed`, never run late.
//! - Each due schedule gets at most one run per tick, and its next time is counted from
//!   now, so nothing comes due twice in a row: no burst after a long stop.
//! - A schedule whose last run still works or waits for the user is skipped.
//! - Once the threads that schedules started in the last 24 hours ([`COST_WINDOW_MS`])
//!   spent the user's `threads.costCap` (estimated), every due run is skipped.
//!   A thread whose model has no price counts 0, as for lead threads.

use super::store::ScheduleBook;
use super::{OutcomeKind, Schedule, ScheduleClock, ScheduleOutcome};
use crate::agent::{ThreadRunStatus, ThreadSummary};

/// A due time later than this is missed.
pub const LATE_LIMIT_MS: u64 = 2 * 60_000;
/// The cost cap holds the scheduled threads started in this window.
pub const COST_WINDOW_MS: u64 = 24 * 60 * 60_000;
/// Runs kept beyond the cost window, newest first.
const KEEP_RUNS: usize = 5;

/// Input for [`ScheduleBook::tick`].
pub struct TickInput<'a> {
    pub clock: &'a ScheduleClock,
    /// Every thread with its status (`working` set for runs in progress) and cost.
    pub rows: &'a [ThreadSummary],
    /// The user's cost cap in micro-USD; `None` = off.
    pub cost_cap: Option<u64>,
}

impl ScheduleBook {
    /// Decides each due schedule that is not paused, moves its next time past now, and
    /// returns the ones to start. Skips are saved as the schedule's last outcome.
    pub fn tick(&mut self, input: TickInput<'_>) -> Vec<Schedule> {
        let TickInput {
            clock,
            rows,
            cost_cap,
        } = input;
        let now = clock.now_ms;
        let window_start = now.saturating_sub(COST_WINDOW_MS);
        for schedule in &mut self.schedules {
            Self::prune_runs(schedule, window_start);
        }
        let spent = self.spent(rows, window_start);
        let mut due = Vec::new();
        for schedule in &mut self.schedules {
            if schedule.paused || schedule.next_ms > now {
                continue;
            }
            let skip = if now - schedule.next_ms > LATE_LIMIT_MS {
                schedule.missed = schedule.missed.saturating_add(1);
                Some(format!(
                    "missed: `connor serve` was not running when it came due ({} min late)",
                    (now - schedule.next_ms) / 60_000
                ))
            } else if let Some(open) = Self::open_run(schedule, rows) {
                Some(format!(
                    "the last run (thread {open}) still works or waits for you"
                ))
            } else {
                cost_cap.filter(|cap| spent >= *cap).map(|cap| {
                    format!(
                        "cost cap reached: scheduled threads spent about ${:.2} in the last 24 hours of the cap ${:.2} (`threads.costCap`)",
                        spent as f64 / 1_000_000.0,
                        cap as f64 / 1_000_000.0
                    )
                })
            };
            schedule.next_ms = schedule.timer.next_after(now, &clock.tz);
            match skip {
                Some(detail) => {
                    schedule.last = Some(ScheduleOutcome {
                        at_ms: now,
                        kind: OutcomeKind::Skipped,
                        detail,
                        thread: None,
                    });
                }
                None => due.push(schedule.clone()),
            }
        }
        due
    }

    /// Keeps the runs inside the cost window and the newest few.
    fn prune_runs(schedule: &mut Schedule, window_start: u64) {
        let keep_from = schedule.runs.len().saturating_sub(KEEP_RUNS);
        let mut index = 0;
        schedule.runs.retain(|run| {
            let keep = index >= keep_from || run.at_ms >= window_start;
            index += 1;
            keep
        });
    }

    /// The estimated spend of the threads schedules started since `window_start`.
    fn spent(&self, rows: &[ThreadSummary], window_start: u64) -> u64 {
        let recent: std::collections::BTreeSet<&str> = self
            .schedules
            .iter()
            .flat_map(|s| &s.runs)
            .filter(|run| run.at_ms >= window_start)
            .map(|run| run.thread.as_str())
            .collect();
        rows.iter()
            .filter(|row| recent.contains(row.header.id.as_str()))
            .filter_map(|row| row.cost.micro_usd)
            .sum()
    }

    /// A run of `schedule` that still works or waits for the user.
    fn open_run<'r>(schedule: &Schedule, rows: &'r [ThreadSummary]) -> Option<&'r str> {
        rows.iter()
            .filter(|row| {
                matches!(
                    row.status,
                    ThreadRunStatus::Working | ThreadRunStatus::Blocked
                )
            })
            .find(|row| schedule.runs.iter().any(|run| run.thread == row.header.id))
            .map(|row| row.header.id.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::super::store::tests::{clock, input, repo};
    use super::super::timer::tests::at;
    use super::*;
    use crate::agent::{ThreadHeader, ThreadOrigin};
    use crate::llm::{CostEstimate, Usage};

    const MIN: u64 = 60_000;

    fn row(id: &str, status: ThreadRunStatus, micro_usd: u64) -> ThreadSummary {
        ThreadSummary {
            header: ThreadHeader {
                id: id.to_string(),
                goal: "g".to_string(),
                title: None,
                provider: "anthropic".to_string(),
                model: "m".to_string(),
                effort: None,
                created_ms: 0,
                origin: ThreadOrigin::Root,
                worktree: None,
                archived: false,
                orchestrate: false,
                wake_on_child_done: false,
                prompted_by_call: None,
            },
            preview: None,
            last_reply: None,
            last_ms: 0,
            scope: None,
            status,
            usage: Usage::default(),
            cost: CostEstimate {
                tokens_reported: true,
                micro_usd: Some(micro_usd),
                price_source: None,
            },
            rate_limit: None,
            stalled_secs: None,
            interrupted_wait: false,
            scheduled: None,
        }
    }

    /// A book with one `every 30m` schedule made at 10:00, so due at 10:30.
    fn book() -> (crate::scope::TestRepo, super::super::ScheduleStore, String) {
        let repo = repo();
        let store = super::super::ScheduleStore::new(&repo);
        let id = store
            .add(&input("watch", "every 30m"), &clock(at(10, 0)))
            .unwrap()
            .id;
        (repo, store, id)
    }

    fn tick(
        store: &super::super::ScheduleStore,
        now: u64,
        rows: &[ThreadSummary],
        cap: Option<u64>,
    ) -> Vec<String> {
        store
            .update(|book| {
                Ok(book
                    .tick(TickInput {
                        clock: &clock(now),
                        rows,
                        cost_cap: cap,
                    })
                    .into_iter()
                    .map(|s| s.id)
                    .collect())
            })
            .unwrap()
    }

    #[test]
    fn a_due_schedule_runs_once_and_its_next_time_moves_on() {
        let (_repo, store, id) = book();
        assert!(
            tick(&store, at(10, 29), &[], None).is_empty(),
            "not due yet"
        );
        assert_eq!(tick(&store, at(10, 30), &[], None), vec![id.clone()]);
        assert!(
            tick(&store, at(10, 30), &[], None).is_empty(),
            "once per due time"
        );
        let saved = store.list().unwrap().remove(0);
        assert_eq!(saved.next_ms, at(11, 0));
        // One minute late (the 30 s tick) still runs.
        assert_eq!(tick(&store, at(11, 1), &[], None), vec![id]);
    }

    #[test]
    fn a_due_time_missed_while_serve_was_down_is_skipped_without_a_burst() {
        let (_repo, store, _id) = book();
        // Down from 10:00 to 15:10: ten due times passed.
        assert!(tick(&store, at(15, 10), &[], None).is_empty());
        let saved = store.list().unwrap().remove(0);
        assert_eq!(saved.missed, 1, "one skip, not one per due time");
        let last = saved.last.unwrap();
        assert_eq!(last.kind, OutcomeKind::Skipped);
        assert!(last.detail.starts_with("missed"));
        assert_eq!(saved.next_ms, at(15, 40), "counted from now");
        assert!(tick(&store, at(15, 11), &[], None).is_empty());
    }

    #[test]
    fn a_paused_schedule_and_an_open_last_run_do_not_start() {
        let (_repo, store, id) = book();
        store.set_paused(&id, true, &clock(at(10, 0))).unwrap();
        assert!(tick(&store, at(10, 30), &[], None).is_empty());
        store.set_paused(&id, false, &clock(at(10, 30))).unwrap();
        assert_eq!(tick(&store, at(11, 0), &[], None), vec![id.clone()]);
        store.record_start(&id, "t1", at(11, 0)).unwrap();
        let working = [row("t1", ThreadRunStatus::Working, 0)];
        assert!(tick(&store, at(11, 30), &working, None).is_empty());
        let last = store.list().unwrap().remove(0).last.unwrap();
        assert!(last.detail.contains("still works"), "{}", last.detail);
        let done = [row("t1", ThreadRunStatus::Done, 0)];
        assert_eq!(tick(&store, at(12, 0), &done, None), vec![id]);
    }

    #[test]
    fn the_cost_cap_holds_the_runs_of_the_last_day() {
        let (_repo, store, id) = book();
        let cap = Some(10_000_000);
        assert_eq!(tick(&store, at(10, 30), &[], cap), vec![id.clone()]);
        store.record_start(&id, "t1", at(10, 30)).unwrap();
        let spent = [row("t1", ThreadRunStatus::Done, 10_000_000)];
        assert!(tick(&store, at(11, 0), &spent, cap).is_empty());
        let last = store.list().unwrap().remove(0).last.unwrap();
        assert!(
            last.detail.starts_with("cost cap reached"),
            "{}",
            last.detail
        );
        assert_eq!(
            tick(&store, at(11, 30), &spent, None),
            vec![id.clone()],
            "off"
        );
        // A day later the spend has left the window.
        let next_day = at(10, 30) + COST_WINDOW_MS + 30 * MIN;
        store
            .update(|book| {
                book.schedules[0].next_ms = next_day;
                Ok(())
            })
            .unwrap();
        assert_eq!(tick(&store, next_day, &spent, cap), vec![id]);
    }
}
