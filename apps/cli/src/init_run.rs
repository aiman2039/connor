//! How far an `/init --auto --refresh` run is, component by component, and what the user
//! can change while it runs.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use connor_backend::llm::{ApiAccount, ModelClient, PriceTable, Usage};
use serde_json::Value;

use crate::analysis::{MAX_WORKERS, Plan, Workers};
use crate::auto::{Ask, Draft};
use crate::contracts::Contracts;
use crate::init_steer::{SKIPPED, Steer};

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
    Applied,
    Skipped,
}

impl Group {
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs you",
            Self::Working => "Working",
            Self::Ready => "Ready to apply",
            Self::Waiting => "Waiting",
            Self::Applied => "Applied",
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
        /// The contract on disk, and the one of the run.
        change: (Option<String>, String),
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
    /// All work is done, and contracts wait for the user (or not any more).
    Waits(bool),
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
    pub(crate) diff: Arc<str>,
    /// The contract on disk, and the one of the run.
    change: Option<Arc<(Option<String>, String)>>,
    applied: bool,
    /// The user does not want it in this run.
    pub(crate) out: bool,
    pub(crate) note: Option<String>,
    /// The user wants it before the others.
    pub(crate) first: bool,
    /// It waits for another review.
    pub(crate) again: bool,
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

    /// The run has a contract that can be reviewed again.
    pub(crate) fn has_contract(&self) -> bool {
        self.change.is_some()
    }

    fn see(&mut self, event: &Event<'_>) {
        if self.out {
            return;
        }
        match event {
            Event::Waits(_) => {}
            Event::Review {
                of,
                diff,
                change,
                fixed,
                ..
            } => {
                self.finish_before(Phase::Review);
                (self.again, self.applied) = (false, false);
                self.change = Some(Arc::new(change.clone()));
                *self.count_mut(Phase::Review) = Count { done: 0, of: *of };
                if *fixed {
                    *self.count_mut(Phase::Fix) = Count { done: 1, of: 1 };
                } else {
                    *self.count_mut(Phase::Fix) = Count::default();
                    self.issues.clear();
                }
                self.diff = diff.as_str().into();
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
    /// Tokens and cost of the models before the current one.
    past: (u64, Option<u64>),
    /// At this cost, in millionths of a dollar, the run pauses.
    pub(crate) max_cost: Option<u64>,
    /// All work is done, and contracts wait for the user.
    waits: bool,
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
            past: (0, None),
            max_cost: None,
            waits: false,
        }
    }

    /// The component folders that a request is about. `ranges`: the component of each
    /// source range by its label, the only thing that a request to read names.
    pub(crate) fn folders(ask: &Ask, ranges: &HashMap<String, String>) -> Vec<String> {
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
        if let Event::Waits(waits) = event {
            // The time of the user is not the time of the run.
            if self.waits != *waits && self.paused() != *waits {
                self.pause(Instant::now());
            }
            self.waits = *waits;
            return;
        }
        let (Event::Review { folder, .. }
        | Event::Reviewed { folder, .. }
        | Event::Held { folder, .. }
        | Event::Skipped { folder, .. }) = event
        else {
            return;
        };
        if let Event::Review { of, fixed, .. } = event {
            // A parent whose child changed gets a review that the plan did not have.
            if *of == 0 && !self.rows.contains_key(*folder) {
                return;
            }
            let row = self.rows.entry((*folder).to_string()).or_default();
            let planned = row.count(Phase::Review).of;
            // A review after the first one is more work than the plan had.
            self.estimate = if row.end.is_some() {
                self.estimate + of
            } else if *fixed {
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

    /// All work is done, and contracts wait for the user.
    pub(crate) fn waits(&self) -> bool {
        self.waits
    }

    /// The run pauses, or paused, because of its cost.
    pub(crate) fn over_cost(&self) -> bool {
        self.max_cost
            .is_some_and(|most| self.cost().is_some_and(|cost| cost >= most))
    }

    /// The provider tells its tokens, so a cost limit works.
    pub(crate) fn has_cost(&self) -> bool {
        PriceTable::current()
            .estimate(&self.provider, &self.model, Usage::default())
            .micro_usd
            .is_some()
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
        if self.row(folder).is_some_and(|row| row.out) {
            return Group::Skipped;
        }
        if self.now(folder).is_some() {
            return Group::Working;
        }
        let row = self.row(folder);
        if row.is_some_and(|row| row.again) {
            return Group::Waiting;
        }
        match row.and_then(|row| row.end) {
            Some(End::Ready) if row.is_some_and(|row| row.applied) => Group::Applied,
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
        self.past.0 + self.usage.all_input(provider) + self.usage.output_tokens
    }

    /// The estimated cost in millionths of a dollar; `None` without tokens or a price.
    pub(crate) fn cost(&self) -> Option<u64> {
        if self.tokens() == 0 {
            return None;
        }
        PriceTable::current()
            .estimate(&self.provider, &self.model, self.usage)
            .micro_usd
            .map(|now| now + self.past.1.unwrap_or(0))
            .or(self.past.1)
    }

    /// What the next requests cost counts for the new model.
    fn use_model(&mut self, provider: String, model: String) {
        self.past = (self.tokens(), self.cost());
        self.usage = Usage::default();
        (self.provider, self.model) = (provider, model);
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

/// The user's hold on a run. Without it a paused or waiting run goes on, so that it can
/// end.
pub(crate) struct RunControl {
    pub(crate) root: PathBuf,
    pub(crate) progress: Shared,
    pub(crate) workers: Arc<Workers>,
    pub(crate) steer: Arc<Steer>,
    /// Requests the run may still send.
    pub(crate) remaining: Arc<AtomicUsize>,
}

impl RunControl {
    /// The progress now. Pauses a run that reached its cost limit.
    pub(crate) fn poll(&self) -> RunProgress {
        let mut progress = self.progress.lock();
        if progress.over_cost() && !progress.paused() {
            self.pause(&mut progress);
        }
        progress.clone()
    }

    fn pause(&self, progress: &mut RunProgress) {
        progress.pause(Instant::now());
        self.workers.pause(progress.paused());
    }

    /// Sends no new request, or goes on. Open requests end in both cases.
    pub(crate) fn toggle_pause(&self) {
        let mut progress = self.progress.lock();
        if progress.waits {
            return;
        }
        if progress.paused() && progress.over_cost() {
            // The user saw the limit and goes on.
            progress.max_cost = None;
        }
        self.pause(&mut progress);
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

    /// The most requests of the whole run, the sent ones too; `None`: no limit.
    pub(crate) fn limit_calls(&self, most: Option<usize>) {
        let mut progress = self.progress.lock();
        let old = progress.max_calls.unwrap_or(usize::MAX);
        self.remaining
            .update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                most.unwrap_or(usize::MAX)
                    .saturating_sub(old.saturating_sub(left))
            });
        progress.max_calls = most;
    }

    /// Pauses the run at this cost in millionths of a dollar; `None`: no limit.
    pub(crate) fn limit_cost(&self, most: Option<u64>) {
        self.progress.lock().max_cost = most;
    }

    /// The model of the next requests.
    pub(crate) fn use_model(&self, client: Arc<ModelClient>, provider: String, model: String) {
        self.steer.use_model(client, model.clone());
        self.progress.lock().use_model(provider, model);
    }

    fn change_row(&self, folder: &str, change: impl FnOnce(&mut Row)) {
        if let Some(row) = self.progress.lock().rows.get_mut(folder) {
            change(row);
        }
    }

    pub(crate) fn skip(&self, folder: &str) {
        self.change_row(folder, |row| {
            row.out = true;
            row.error = Some(SKIPPED.into());
        });
        self.steer.skip(folder);
        self.workers.wake();
    }

    pub(crate) fn first(&self, folder: &str) {
        self.change_row(folder, |row| row.first = true);
        self.steer.first(folder);
        self.workers.wake();
    }

    /// Words for the model. A contract that the run reviewed already is reviewed again.
    pub(crate) fn note(&self, folder: &str, note: &str) {
        self.change_row(folder, |row| row.note = Some(note.to_string()));
        self.steer.add_note(folder, note);
        let reviewed = self
            .progress
            .lock()
            .row(folder)
            .is_some_and(|row| row.end.is_some() && row.has_contract());
        if reviewed {
            self.again(folder);
        }
    }

    pub(crate) fn again(&self, folder: &str) {
        self.change_row(folder, |row| row.again = true);
        self.steer.again(folder);
    }

    /// Writes one contract that is ready. Its evidence comes with the preview at the end.
    pub(crate) fn apply(&self, folder: &str) -> Result<(), String> {
        let mut progress = self.progress.lock();
        if progress.group(folder) != Group::Ready {
            return Err(format!("{folder} is not ready"));
        }
        let Some(row) = progress.rows.get_mut(folder) else {
            return Ok(());
        };
        if let Some(change) = &row.change
            && change.0.as_deref() != Some(&change.1)
        {
            let mut draft = Draft::new(&self.root, true);
            draft.record(&Draft::spec_path(folder), change.0.clone(), &change.1);
            draft.apply_preview()?;
            self.steer.applied(folder, &change.1);
        }
        row.applied = true;
        Ok(())
    }

    /// The user decides nothing more: a run that waits for them ends.
    pub(crate) fn finish(&self) {
        self.steer.finish();
    }
}

impl Drop for RunControl {
    fn drop(&mut self) {
        self.steer.finish();
        self.workers.pause(false);
    }
}

#[cfg(test)]
#[path = "init_run_tests.rs"]
pub(crate) mod tests;
