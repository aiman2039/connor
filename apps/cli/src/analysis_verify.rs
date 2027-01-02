//! The review of the final contracts, and the correction of prose that it rejects.

use std::collections::{BTreeMap, BTreeSet};

use connor_backend::fix::FixHelpers;

use super::Analysis;
use crate::auto::Draft;
use crate::contracts::{Contracts, Evidence, hash};
use crate::init_run::Event;
use crate::init_steer::SKIPPED;

/// Child claims in one review request.
const MAX_CHILD_BYTES: usize = 60_000;
/// Corrections of one contract at most: then its open issues go to the owner.
const CORRECTIONS: usize = 2;

/// What the review of the final contracts found.
#[derive(Debug, Default)]
pub(crate) struct Verified {
    pub(crate) corrected: Vec<String>,
    /// `<path>: <issue>`, the most severe first.
    pub(crate) drift: Vec<String>,
    /// Components that did not pass: their old evidence stays, so the next run sees them.
    pub(crate) held: BTreeSet<String>,
    /// Held components whose review is complete: only the owner can settle the issues.
    pub(crate) open: BTreeSet<String>,
}

impl Verified {
    /// Forgets what an earlier review said about a contract.
    fn clear(&mut self, folder: &str) {
        let label = format!("{}: ", Draft::spec_path(folder));
        self.drift.retain(|line| !line.starts_with(&label));
        self.corrected.retain(|f| f != folder);
        self.held.remove(folder);
        self.open.remove(folder);
    }

    fn hold(&mut self, target: &Target<'_>, label: &str, issues: &[String]) {
        for issue in issues {
            self.held.insert(target.folder.to_string());
            self.drift
                .push(format!("{}: {label}: {issue}", target.path));
        }
    }
}

/// One contract to review.
#[derive(Clone)]
pub(super) struct Target<'a> {
    pub(super) folder: &'a str,
    pub(super) part: &'a Evidence,
    pub(super) path: String,
    pub(super) document: String,
    pub(super) children: String,
}

impl Target<'_> {
    fn context(&self) -> String {
        let end = self.children.floor_char_boundary(MAX_CHILD_BYTES);
        format!(
            "Final contract {}:\n{}\nEvidence:\n{}\n{}",
            self.path,
            Draft::claims(&self.document),
            self.part.body,
            self.children.get(..end).unwrap_or_default()
        )
    }

    /// What a passed review is valid for; generated evidence is not in it.
    pub(super) fn key(&self) -> String {
        hash(&format!(
            "v3:{}\n{}\n{}",
            self.folder,
            Draft::claims(&self.document),
            self.children
        ))
    }

    pub(super) fn evidence_key(&self) -> String {
        hash(&Contracts::own_evidence(&self.part.body))
    }
}

/// The source ranges of one review request.
struct Job<'a> {
    target: usize,
    chunks: Vec<&'a String>,
}

/// What the review said about one contract, over all its requests.
#[derive(Default)]
pub(super) struct Answer<'a> {
    pub(super) issues: Vec<String>,
    /// The ranges that had an issue.
    pub(super) chunks: Vec<&'a String>,
    /// Why some requests had no answer.
    unread: Vec<String>,
}

/// A rejected contract while it is corrected.
struct Try<'a> {
    now: Target<'a>,
    answer: Answer<'a>,
    /// The text with the least severe issues so far, and these issues.
    best: (Target<'a>, Vec<String>),
}

impl<'a> Try<'a> {
    fn new((target, answer): (Target<'a>, Answer<'a>)) -> Self {
        Self {
            best: (target.clone(), answer.issues.clone()),
            now: target,
            answer,
        }
    }

    /// The review of the text that is there now.
    fn reviewed(&mut self, answer: Answer<'a>) {
        self.answer = answer;
        self.keep_better();
    }

    fn keep_better(&mut self) {
        let rank = |issues: &[String]| {
            let high = issues.iter().filter(|i| i.starts_with("HIGH")).count();
            (high, issues.len())
        };
        if rank(&self.answer.issues) < rank(&self.best.1) {
            self.best = (self.now.clone(), self.answer.issues.clone());
        }
    }
}

impl Analysis<'_> {
    /// Reviews the contracts whose text, child claims or source changed since their last
    /// passed review: children first, so a parent sees corrected claims.
    pub(crate) fn verify_saved(
        &self,
        draft: &mut Draft,
        skipped: &BTreeSet<String>,
    ) -> Result<Verified, String> {
        let mut outcome = Verified::default();
        if self.legacy {
            return Ok(outcome);
        }
        let mut levels: BTreeMap<usize, Vec<&str>> = BTreeMap::new();
        for folder in skipped {
            self.tell(Event::Skipped { folder, why: None });
        }
        for folder in self
            .contracts
            .parts
            .keys()
            .filter(|f| !skipped.contains(*f) && self.contracts.reviews(f))
        {
            let depth = if folder == "." {
                0
            } else {
                folder.split('/').count()
            };
            levels.entry(depth).or_default().push(folder);
        }
        let mut parents = BTreeSet::new();
        let mut done = BTreeSet::new();
        for mut folders in levels.into_values().rev() {
            folders.retain(|f| {
                self.only.as_ref().is_none_or(|only| only.contains(*f)) || parents.contains(*f)
            });
            self.verify_level(&folders, draft, &mut outcome)?;
            done.extend(folders.iter().map(ToString::to_string));
            parents.extend(self.again(&done, draft, &mut outcome)?);
            for folder in folders {
                let path = Draft::spec_path(folder);
                let claims = |text: Option<String>| text.map(|t| Draft::claims(&t));
                if claims(draft.before(&path)) != claims(draft.read(&path)) {
                    parents.extend(self.contracts.parent(folder));
                }
            }
        }
        outcome.drift.sort_by_key(|line| {
            if line.contains(": not reviewed: ") {
                return 4;
            }
            ["HIGH", "MEDIUM", "LOW"]
                .iter()
                .position(|word| line.contains(word))
                .unwrap_or(1)
        });
        if self.strict && !outcome.drift.is_empty() {
            return Err(outcome.drift.join("\n"));
        }
        Ok(outcome)
    }

    /// Reviews the contracts of `done` again that the user wants so, then the parents that
    /// this changes. Returns the changed parents whose review comes later.
    fn again(
        &self,
        done: &BTreeSet<String>,
        draft: &mut Draft,
        outcome: &mut Verified,
    ) -> Result<Vec<&str>, String> {
        let mut later = Vec::new();
        for folder in self.steer.take_again(done) {
            let mut next = Some(folder.as_str());
            while let Some(folder) = next.take() {
                let path = Draft::spec_path(folder);
                let claims = |draft: &Draft| draft.read(&path).map(|t| Draft::claims(&t));
                let before = claims(draft);
                outcome.clear(folder);
                self.verify_level(&[folder], draft, outcome)?;
                if before == claims(draft) {
                    break;
                }
                let parent = self.contracts.parent(folder);
                next = parent.filter(|parent| done.contains(*parent));
                if next.is_none() {
                    later.extend(parent);
                }
            }
        }
        Ok(later)
    }

    /// The user does not want this component: its contract stays as it was.
    fn drop_skipped(folder: &str, draft: &mut Draft, outcome: &mut Verified) {
        let path = Draft::spec_path(folder);
        draft.forget(&path);
        outcome.clear(folder);
        outcome.held.insert(folder.to_string());
        outcome
            .drift
            .push(format!("{path}: not reviewed: {SKIPPED}"));
    }

    pub(super) fn target(&self, folder: &str, draft: &Draft) -> Result<Target<'_>, String> {
        let path = Draft::spec_path(folder);
        let missing = || format!("{path}: missing contract");
        let (folder, part) = self
            .contracts
            .parts
            .get_key_value(folder)
            .ok_or_else(missing)?;
        Ok(Target {
            document: draft.read(&path).ok_or_else(missing)?,
            children: draft.child_claims(folder, self.contracts.folders()),
            folder,
            part,
            path,
        })
    }

    fn verify_level(
        &self,
        folders: &[&str],
        draft: &mut Draft,
        outcome: &mut Verified,
    ) -> Result<(), String> {
        let mut targets = Vec::new();
        let mut jobs = Vec::new();
        for folder in folders {
            if self.steer.is_skipped(folder) {
                Self::drop_skipped(folder, draft, outcome);
                continue;
            }
            match self.target(folder, draft) {
                Ok(target) => {
                    let groups = self.unreviewed(&target)?;
                    self.review_starts(&target, groups.len(), draft, false);
                    jobs.extend(Self::jobs(targets.len(), groups));
                    targets.push(target);
                }
                Err(reason) => {
                    outcome.held.insert((*folder).to_string());
                    outcome.drift.push(reason);
                }
            }
        }
        let answers = self.review_jobs(&targets, &jobs)?;
        let mut rejected = Vec::new();
        let mut unread = Vec::new();
        for (target, answer) in targets.iter().zip(answers) {
            outcome.hold(target, "not reviewed", &answer.unread);
            if !answer.unread.is_empty() {
                unread.push(target.folder);
            }
            if !self.strict && !answer.issues.is_empty() {
                rejected.push((target.clone(), answer));
            } else {
                outcome.hold(target, "owner review needed", &answer.issues);
            }
        }
        self.correct_all(rejected, draft, outcome)?;
        // Nobody can accept what was not read.
        outcome.open.retain(|f| !unread.contains(&f.as_str()));
        for target in &targets {
            if self.steer.is_skipped(target.folder) {
                Self::drop_skipped(target.folder, draft, outcome);
                continue;
            }
            let label = format!("{}: ", target.path);
            let why: Vec<&str> = outcome
                .drift
                .iter()
                .filter_map(|line| line.strip_prefix(&label))
                .collect();
            if !why.is_empty() {
                let folder = target.folder;
                self.tell(Event::Held { folder, why });
            }
        }
        Ok(())
    }

    /// Tells that the review of a contract starts, with what the run changes in it.
    fn review_starts(&self, target: &Target<'_>, of: usize, draft: &Draft, fixed: bool) {
        if self.watch.is_none() {
            return;
        }
        let before = self.steer.before(target.folder, draft);
        self.tell(Event::Review {
            folder: target.folder,
            of,
            diff: FixHelpers::file_diff(&target.path, before.as_deref(), &target.document),
            change: (before, target.document.clone()),
            fixed,
        });
    }

    fn jobs(target: usize, groups: Vec<Vec<&String>>) -> impl Iterator<Item = Job<'_>> {
        groups.into_iter().map(move |chunks| Job { target, chunks })
    }

    /// Corrects the prose of rejected contracts, up to [`CORRECTIONS`] times. After each
    /// correction every range is reviewed: one that passed with the old text says nothing
    /// about the new one. What still has issues keeps its best text, and they stay open.
    fn correct_all<'a>(
        &self,
        rejected: Vec<(Target<'a>, Answer<'a>)>,
        draft: &mut Draft,
        outcome: &mut Verified,
    ) -> Result<(), String> {
        let mut tries: Vec<Try<'a>> = rejected.into_iter().map(Try::new).collect();
        for _ in 0..self.rounds.clamp(1, CORRECTIONS) {
            if tries.is_empty() {
                break;
            }
            let fixes = self.spread(
                &tries,
                |one| one.now.folder,
                |one| Ok(self.corrected(&one.now, &one.answer)),
            )?;
            let (mut next, mut targets, mut jobs) = (Vec::new(), Vec::new(), Vec::new());
            for (mut one, fix) in tries.into_iter().zip(fixes) {
                let fix = match fix {
                    Ok(fix) => fix,
                    Err(reason) => {
                        Self::settle(&one, draft, outcome)?;
                        outcome.hold(&one.now, "LOW not corrected", &[reason]);
                        continue;
                    }
                };
                if fix.document == one.now.document {
                    self.without_edits(one, &fix.wrong, draft, outcome)?;
                    continue;
                }
                one.now.document = fix.document;
                let groups = Self::all_groups(&one.now);
                self.review_starts(&one.now, groups.len(), draft, true);
                jobs.extend(Self::jobs(targets.len(), groups));
                targets.push(one.now.clone());
                next.push(one);
            }
            tries = Vec::new();
            for (mut one, answer) in next.into_iter().zip(self.review_jobs(&targets, &jobs)?) {
                if !answer.unread.is_empty() {
                    Self::settle(&one, draft, outcome)?;
                } else if answer.issues.is_empty() {
                    Self::keep(&one.now, draft, outcome)?;
                } else {
                    one.reviewed(answer);
                    tries.push(one);
                }
            }
        }
        for one in &tries {
            Self::settle(one, draft, outcome)?;
        }
        Ok(())
    }

    /// The model changed nothing: the issues that the source contradicts are solved, the
    /// others stay open.
    fn without_edits(
        &self,
        mut one: Try<'_>,
        wrong: &BTreeSet<usize>,
        draft: &mut Draft,
        outcome: &mut Verified,
    ) -> Result<(), String> {
        let mut number = 0;
        one.answer.issues.retain(|_| {
            number += 1;
            !wrong.contains(&number)
        });
        if one.answer.issues.is_empty() {
            let ranges = one.answer.chunks.iter().map(|c| Self::range_key(c));
            self.pass(&one.now, ranges)?;
            self.review_starts(&one.now, 0, draft, true);
            return Self::keep(&one.now, draft, outcome);
        }
        one.keep_better();
        Self::settle(&one, draft, outcome)?;
        let reason = "the issues need an owner decision".to_string();
        outcome.hold(&one.now, "LOW not corrected", &[reason]);
        Ok(())
    }

    /// The contract passed with this text.
    fn keep(target: &Target<'_>, draft: &mut Draft, outcome: &mut Verified) -> Result<(), String> {
        if draft.write(&target.path, &target.document)? {
            outcome.corrected.push(target.folder.to_string());
        }
        Ok(())
    }

    /// No more corrections: the best text stays, with its issues open.
    fn settle(one: &Try<'_>, draft: &mut Draft, outcome: &mut Verified) -> Result<(), String> {
        let (best, issues) = &one.best;
        draft.write(&best.path, &best.document)?;
        outcome.hold(best, "owner review needed", issues);
        outcome.open.insert(best.folder.to_string());
        Ok(())
    }

    /// Runs the requests at once and saves each pass; one answer per target.
    fn review_jobs<'a>(
        &self,
        targets: &[Target<'_>],
        jobs: &[Job<'a>],
    ) -> Result<Vec<Answer<'a>>, String> {
        let folder = |job: &Job<'_>| targets.get(job.target).map_or("", |t| t.folder);
        let results = self.spread(jobs, folder, |job| {
            let target = targets.get(job.target).ok_or("missing review target")?;
            let mut context = target.context();
            if let Some(note) = self.steer.note(target.folder) {
                context.push_str(&format!(
                    "\nThe owner decided this. Report nothing against it; report HIGH when the contract does not follow it: {note}\n"
                ));
            }
            let result = self.review_batch(&context, &job.chunks);
            if result.as_ref().is_ok_and(Vec::is_empty) {
                self.pass(target, job.chunks.iter().map(|c| Self::range_key(c)))?;
            }
            self.tell(Event::Reviewed {
                folder: target.folder,
                result: &result,
            });
            Ok(result)
        })?;
        let mut answers: Vec<Answer<'a>> = targets.iter().map(|_| Answer::default()).collect();
        for (job, result) in jobs.iter().zip(results) {
            let Some(answer) = answers.get_mut(job.target) else {
                continue;
            };
            match result {
                Ok(issues) if issues.is_empty() => {}
                Ok(issues) => {
                    answer.issues.extend(issues);
                    answer.chunks.extend(&job.chunks);
                }
                Err(reason) if answer.unread.contains(&reason) => {}
                Err(reason) => answer.unread.push(reason),
            }
        }
        Ok(answers)
    }
}
