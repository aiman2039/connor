//! How far an `/init --auto --refresh` run is, component by component, and what the user
//! can change while it runs.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use connor_backend::llm::{ApiAccount, PriceTable, Usage};
use serde_json::Value;

use crate::analysis::{MAX_WORKERS, Plan, Workers};
use crate::auto::{Ask, Draft};
use crate::contracts::Contracts;

/// Answers that a run needs before it says how long the rest takes.
const ENOUGH_ANSWERS: usize = 8;

/// The steps of one component, in their order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Phase {
    Read,
    Write,
    Review,
    Fix,
}

impl Phase {
    pub(crate) const ALL: [Self; 4] = [Self::Read, Self::Write, Self::Review, Self::Fix];

    /// Each kind of request asks for other fields.
    fn of(ask: &Ask) -> Self {
        let has = |key: &str| ask.schema["properties"].get(key).is_some();
        if has("issues") {
            Self::Review
        } else if has("edits") {
            Self::Fix
        } else if has("range") || has("ranges") {
            Self::Read
        } else {
            Self::Write
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Review => "review",
            Self::Fix => "fix",
        }
    }
}

/// The requests of one step: answered, and in total as far as the run knows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Count {
    pub(crate) done: usize,
    pub(crate) of: usize,
}

/// How a step of a component stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mark {
    Open,
    Now,
    Done,
    Failed,
    NotNeeded,
}

/// How the work on a component ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    Ready,
    Held,
    Skipped,
}

/// Components in the order the user needs to see them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Group {
    NeedsYou,
    Working,
    Ready,
    Waiting,
    Skipped,
}

impl Group {
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs you",
            Self::Working => "Working",
            Self::Ready => "Ready to apply",
            Self::Waiting => "Waiting",
            Self::Skipped => "Skipped",
        }
    }
}

/// What the analysis tells about a component, besides its requests.
pub(crate) enum Event<'a> {
    /// The review of a contract starts with `of` requests; `fixed`: again, with new text.
    Review {
        folder: &'a str,
        of: usize,
        diff: String,
        fixed: bool,
    },
    /// One request of the review ended.
    Reviewed {
        folder: &'a str,
        result: &'a Result<Vec<String>, String>,
    },
    /// The contract did not pass: why, one line each.
    Held { folder: &'a str, why: Vec<&'a str> },
    /// The component has no contract in this run; `None`: an earlier event said why.
    Skipped {
        folder: &'a str,
        why: Option<&'a str>,
    },
}

/// One component of the run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Row {
    counts: [Count; 4],
    end: Option<End>,
    /// The review that goes on found nothing yet.
    clean: bool,
    /// What the review says against the contract.
    pub(crate) issues: Vec<String>,
    /// The last thing that went wrong.
    pub(crate) error: Option<String>,
    /// The change of the contract, as a unified diff.
    pub(crate) diff: String,
}

impl Row {
    pub(crate) fn count(&self, phase: Phase) -> Count {
        self.counts[phase as usize]
    }

    fn count_mut(&mut self, phase: Phase) -> &mut Count {
        &mut self.counts[phase as usize]
    }

    /// A later step started: what came before it is over.
    fn finish_before(&mut self, phase: Phase) {
        for count in self.counts.iter_mut().take(phase as usize) {
            count.done = count.of;
        }
    }

    /// Lines the contract gets and loses.
    pub(crate) fn changed(&self) -> (usize, usize) {
        let count = |mark: char, head: &str| {
            let changed = |l: &&str| l.starts_with(mark) && !l.starts_with(head);
            self.diff.lines().filter(changed).count()
        };
        (count('+', "+++ "), count('-', "--- "))
    }

    fn see(&mut self, event: &Event<'_>) {
        match event {
            Event::Review {
                of, diff, fixed, ..
            } => {
                self.finish_before(Phase::Review);
                *self.count_mut(Phase::Review) = Count { done: 0, of: *of };
                if *fixed {
                    *self.count_mut(Phase::Fix) = Count { done: 1, of: 1 };
                } else {
                    self.issues.clear();
                }
                self.diff.clone_from(diff);
                self.error = None;
                self.clean = true;
                // Every range passed in an earlier run.
                self.end = (*of == 0).then_some(End::Ready);
            }
            Event::Reviewed { result, .. } => {
                let fixed = self.count(Phase::Fix).done > 0;
                match result {
                    Ok(issues) => {
                        self.clean &= issues.is_empty();
                        // After a correction the first review stays: it says what to decide.
                        if !fixed {
                            self.issues.extend(issues.iter().cloned());
                        }
                    }
                    Err(reason) => {
                        self.clean = false;
                        self.error = Some(reason.clone());
                    }
                }
                let count = self.count_mut(Phase::Review);
                count.done += 1;
                if count.done >= count.of && self.clean {
                    self.end = Some(End::Ready);
                }
            }
            Event::Held { why, .. } => {
                const DECIDE: &str = "owner review needed: ";
                let (issues, other): (Vec<&str>, Vec<&str>) =
                    why.iter().partition(|line| line.starts_with(DECIDE));
                self.end = Some(if issues.is_empty() {
                    End::Skipped
                } else {
                    End::Held
                });
                self.issues = issues
                    .iter()
                    .map(|line| line.trim_start_matches(DECIDE).to_string())
                    .collect();
                if !other.is_empty() {
                    self.error = Some(other.join("\n"));
                }
            }
            Event::Skipped { why, .. } => {
                self.end = Some(End::Skipped);
                if let Some(why) = why {
                    self.error = Some((*why).to_string());
                } else if self.error.is_none() {
                    self.error = Some("The model gave no usable contract.".into());
                }
            }
        }
    }
}

/// A request that waits for the model.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Open {
    id: usize,
    phase: Phase,
    folders: Vec<String>,
    since: Instant,
}

/// How far a run is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RunProgress {
    started: Instant,
    paused_at: Option<Instant>,
    /// The time of the pauses that ended.
    rested: Duration,
    rows: BTreeMap<String, Row>,
    pub(crate) workers: usize,
    pub(crate) max_calls: Option<usize>,
    /// Requests the run expects, without retries.
    pub(crate) estimate: usize,
    pub(crate) answered: usize,
    pub(crate) failed: usize,
    /// Oldest first.
    open: Vec<Open>,
    /// Requests sent; the next number for `open`.
    sent: usize,
    provider: String,
    model: String,
    usage: Usage,
}

impl RunProgress {
    pub(crate) fn new(
        plan: &Plan,
        workers: usize,
        max_calls: Option<usize>,
        (provider, model): (&str, &str),
    ) -> Self {
        let rows = plan.asks.iter().map(|(folder, asks)| {
            let of = |of| Count { done: 0, of };
            let row = Row {
                counts: [of(asks.read), of(asks.write), of(asks.review), of(0)],
                ..Row::default()
            };
            (folder.clone(), row)
        });
        Self {
            started: Instant::now(),
            paused_at: None,
            rested: Duration::ZERO,
            rows: rows.collect(),
            workers,
            max_calls,
            estimate: plan.requests,
            answered: 0,
            failed: 0,
            open: Vec::new(),
            sent: 0,
            provider: provider.to_string(),
            model: model.to_string(),
            usage: Usage::default(),
        }
    }

    /// The component folders that a request is about. `ranges`: the component of each
    /// source range by its label, the only thing that a request to read names.
    fn folders(ask: &Ask, ranges: &HashMap<String, String>) -> Vec<String> {
        let mut lines = ask.user.lines();
        match Phase::of(ask) {
            Phase::Read => lines
                .next()
                .and_then(|label| ranges.get(label).cloned())
                .into_iter()
                .collect(),
            Phase::Write => lines
                .filter_map(|l| l.strip_prefix("### Component `")?.strip_suffix('`'))
                .map(str::to_string)
                .collect(),
            Phase::Review | Phase::Fix => lines
                .find_map(|l| l.strip_prefix("Final contract ")?.strip_suffix(':'))
                .and_then(Draft::spec_folder)
                .into_iter()
                .collect(),
        }
    }

    /// The number of the request, and its name for an error.
    fn begin(&mut self, ask: &Ask, ranges: &HashMap<String, String>) -> (usize, String) {
        let (id, phase) = (self.sent, Phase::of(ask));
        self.sent += 1;
        let folders = Self::folders(ask, ranges);
        for folder in &folders {
            if let Some(row) = self.rows.get_mut(folder) {
                row.finish_before(phase);
                if phase == Phase::Fix {
                    *row.count_mut(Phase::Fix) = Count { done: 0, of: 1 };
                }
            }
        }
        let label = ask.user.lines().next().unwrap_or_default();
        let target = folders.first().map_or(label, String::as_str);
        let name = format!("{} · {target}", phase.name());
        self.open.push(Open {
            id,
            phase,
            folders,
            since: Instant::now(),
        });
        (id, name)
    }

    fn end(&mut self, id: usize, answer: Result<Usage, &str>) {
        let Some(at) = self.open.iter().position(|open| open.id == id) else {
            return;
        };
        let Open { phase, folders, .. } = self.open.remove(at);
        match answer {
            Ok(usage) => {
                self.answered += 1;
                self.usage.add(usage);
            }
            Err(_) => self.failed += 1,
        }
        for folder in folders {
            let Some(row) = self.rows.get_mut(&folder) else {
                continue;
            };
            match answer {
                // The review and the correction count when their text was read.
                Ok(_) if matches!(phase, Phase::Read | Phase::Write) => {
                    let count = row.count_mut(phase);
                    count.done = (count.done + 1).min(count.of);
                }
                Ok(_) => {}
                Err(reason) => row.error = Some(reason.to_string()),
            }
        }
    }

    pub(crate) fn see(&mut self, event: &Event<'_>) {
        let (Event::Review { folder, .. }
        | Event::Reviewed { folder, .. }
        | Event::Held { folder, .. }
        | Event::Skipped { folder, .. }) = event;
        if let Event::Review { of, fixed, .. } = event {
            // A parent whose child changed gets a review that the plan did not have.
            if *of == 0 && !self.rows.contains_key(*folder) {
                return;
            }
            let row = self.rows.entry((*folder).to_string()).or_default();
            let planned = row.count(Phase::Review).of;
            self.estimate = if *fixed {
                self.estimate + of + 1
            } else {
                (self.estimate + of).saturating_sub(planned)
            };
        }
        if let Some(row) = self.rows.get_mut(*folder) {
            row.see(event);
        }
    }

    /// Requests sent so far.
    pub(crate) fn sent(&self) -> usize {
        self.sent
    }

    /// Requests that ended, with an answer or without.
    pub(crate) fn ended(&self) -> usize {
        self.answered + self.failed
    }

    /// Requests that wait for the model.
    pub(crate) fn open(&self) -> usize {
        self.open.len()
    }

    pub(crate) fn paused(&self) -> bool {
        self.paused_at.is_some()
    }

    pub(crate) fn row(&self, folder: &str) -> Option<&Row> {
        self.rows.get(folder)
    }

    /// The oldest request of a component: what it is for and since when it waits.
    pub(crate) fn now(&self, folder: &str) -> Option<(Phase, Instant)> {
        let open = self
            .open
            .iter()
            .find(|open| open.folders.iter().any(|f| f == folder))?;
        Some((open.phase, open.since))
    }

    pub(crate) fn group(&self, folder: &str) -> Group {
        if self.now(folder).is_some() {
            return Group::Working;
        }
        match self.row(folder).and_then(|row| row.end) {
            Some(End::Held) => Group::NeedsYou,
            Some(End::Ready) => Group::Ready,
            Some(End::Skipped) => Group::Skipped,
            None => Group::Waiting,
        }
    }

    /// The components by group, each group sorted by folder.
    pub(crate) fn groups(&self) -> BTreeMap<Group, Vec<&str>> {
        let mut groups: BTreeMap<Group, Vec<&str>> = BTreeMap::new();
        for folder in self.rows.keys() {
            groups.entry(self.group(folder)).or_default().push(folder);
        }
        groups
    }

    pub(crate) fn mark(&self, folder: &str, phase: Phase) -> Mark {
        let Some(row) = self.row(folder) else {
            return Mark::Open;
        };
        if self.now(folder).is_some_and(|(now, _)| now == phase) {
            return Mark::Now;
        }
        let Count { done, of } = row.count(phase);
        let held = row.end == Some(End::Held);
        if held && phase == Phase::Review {
            return Mark::Failed;
        }
        if of == 0 {
            // A correction is known only after the review.
            return if phase == Phase::Fix && row.end.is_none() {
                Mark::Open
            } else {
                Mark::NotNeeded
            };
        }
        if done >= of {
            return Mark::Done;
        }
        let first_open = Phase::ALL
            .into_iter()
            .find(|p| row.count(*p).done < row.count(*p).of);
        if row.end.is_some() && first_open == Some(phase) {
            Mark::Failed
        } else {
            Mark::Open
        }
    }

    /// The step that a waiting component does next.
    pub(crate) fn next(&self, folder: &str) -> Option<Phase> {
        Phase::ALL
            .into_iter()
            .find(|phase| self.mark(folder, *phase) == Mark::Open)
    }

    /// The time the run worked, without its pauses.
    pub(crate) fn elapsed(&self, now: Instant) -> Duration {
        self.paused_at
            .unwrap_or(now)
            .saturating_duration_since(self.started)
            .saturating_sub(self.rested)
    }

    /// About how long the rest of the estimate takes; `None` while it is a guess.
    pub(crate) fn left(&self, now: Instant) -> Option<Duration> {
        let ended = self.ended();
        let rest = self.estimate.checked_sub(ended).filter(|rest| *rest > 0)?;
        if ended < ENOUGH_ANSWERS {
            return None;
        }
        let (rest, ended) = (u32::try_from(rest).ok()?, u32::try_from(ended).ok()?);
        Some(self.elapsed(now).checked_mul(rest)? / ended)
    }

    /// Answers in a minute; `None` while it is a guess.
    pub(crate) fn rate(&self, now: Instant) -> Option<u64> {
        if self.ended() < ENOUGH_ANSWERS {
            return None;
        }
        let secs = self.elapsed(now).as_secs().max(1);
        Some(u64::try_from(self.ended()).ok()? * 60 / secs)
    }

    /// The tokens sent and received; 0 when the provider does not tell them (an agent CLI).
    pub(crate) fn tokens(&self) -> u64 {
        let provider = ApiAccount::parse(&self.provider).map(|a| a.provider);
        self.usage.all_input(provider) + self.usage.output_tokens
    }

    /// The estimated cost in millionths of a dollar; `None` without tokens or a price.
    pub(crate) fn cost(&self) -> Option<u64> {
        if self.tokens() == 0 {
            return None;
        }
        PriceTable::current()
            .estimate(&self.provider, &self.model, self.usage)
            .micro_usd
    }

    fn pause(&mut self, now: Instant) {
        match self.paused_at.take() {
            Some(since) => self.rested += now.saturating_duration_since(since),
            None => self.paused_at = Some(now),
        }
    }
}

/// The progress as the run writes it and the window reads it.
#[derive(Clone)]
pub(crate) struct Shared(Arc<Mutex<RunProgress>>);

impl Shared {
    pub(crate) fn new(progress: RunProgress) -> Self {
        Self(Arc::new(Mutex::new(progress)))
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, RunProgress> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs one request and counts it.
    pub(crate) fn request(
        &self,
        ask: &Ask,
        ranges: &HashMap<String, String>,
        send: impl FnOnce() -> Result<(Value, Usage), String>,
    ) -> Result<Value, String> {
        let (id, name) = self.lock().begin(ask, ranges);
        let answer = send();
        let counted = answer.as_ref().map(|(_, usage)| *usage);
        self.lock().end(id, counted.map_err(String::as_str));
        answer
            .map(|(value, _)| value)
            .map_err(|reason| format!("{name}: {reason}"))
    }

    /// The component of each source range, by the label of the range.
    pub(crate) fn ranges(contracts: &Contracts) -> HashMap<String, String> {
        let labels = contracts.parts.iter().flat_map(|(folder, part)| {
            part.chunks
                .iter()
                .filter_map(|chunk| chunk.lines().next())
                .map(move |label| (label.to_string(), folder.clone()))
        });
        labels.collect()
    }
}

/// The user's hold on a run. Without it a paused run goes on, so that it can end.
pub(crate) struct RunControl {
    progress: Shared,
    workers: Arc<Workers>,
}

impl RunControl {
    pub(crate) fn new(progress: Shared, workers: Arc<Workers>) -> Self {
        Self { progress, workers }
    }

    pub(crate) fn progress(&self) -> RunProgress {
        self.progress.lock().clone()
    }

    /// Sends no new request, or goes on. Open requests end in both cases.
    pub(crate) fn toggle_pause(&self) {
        let mut progress = self.progress.lock();
        progress.pause(Instant::now());
        self.workers.pause(progress.paused());
    }

    /// One worker more or less, from 1 to [`MAX_WORKERS`].
    pub(crate) fn add_workers(&self, delta: isize) {
        let mut progress = self.progress.lock();
        progress.workers = progress
            .workers
            .saturating_add_signed(delta)
            .clamp(1, MAX_WORKERS);
        self.workers.set_limit(progress.workers);
    }
}

impl Drop for RunControl {
    fn drop(&mut self) {
        self.workers.pause(false);
    }
}

#[cfg(test)]
#[path = "init_run_tests.rs"]
pub(crate) mod tests;
