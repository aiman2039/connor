//! Review group (#263 P2): `/review` and `/bisect`.
//!
//! `/review [base]` runs on the runtime (diff + `connor check` + one model ask), so the
//! input stays free; [`Controller::poll_review`] shows the findings. Enter shows a
//! finding's code; the last row (or `/review send`) adds the findings as a `[context]` note.
//!
//! `/bisect [request]` opens the thread's One-by-One review queue
//! (`queues/<thread id>.json` in the session data folder); the model fills it when it
//! is empty or a request is given. Enter on an item asks for its answer: its options, an
//! answer in the user's words (`/bisect answer <n> <text>`), or a split; the last row
//! submits the batch. `/bisect reopen <n>` makes a submitted item editable.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};

use connor_backend::commands::ParsedCommand;
use connor_backend::llm::ModelClient;
use connor_backend::queue::{
    self, AskQueueItemsInput, AskQueueSubitemsInput, ItemState, QueueFlow, QueuePlace, QueueStore,
    ReviewItem, ReviewQueue, StageInput, SubmitOutcome, SubmitQueueInput,
};
use connor_backend::review::{
    AskReviewInput, ReviewFinding, ReviewHelpers, ReviewReport, Severity, TargetInput,
};
use connor_backend::spec::StatementProposal;

use super::Controller;
use crate::tui::panel::{AskFor, AskInput, Panel, PanelAct, PanelOption};
use crate::tui::state::{Overlay, PickItem, PickKind};

/// Background work and results of this group.
#[derive(Default)]
pub(in crate::tui::controller) struct ReviewJobs {
    /// `/review` running.
    review: Option<Receiver<Result<ReviewReport, String>>>,
    /// The thread of the running review, and its checkout.
    review_of: Option<(String, PathBuf)>,
    /// The last review of each thread and where its files are (the thread's checkout).
    last: BTreeMap<String, (ReviewReport, PathBuf)>,
    /// A model ask for the queue (new items or a split) running, and its thread.
    queue_job: Option<Receiver<Result<ReviewQueue, String>>>,
    queue_job_thread: String,
    /// The queue last shown.
    queue: Option<ShownQueue>,
}

/// The review queue of one thread, and how far its submit is. Both go when another thread's
/// queue shows; the submit starts over when an item changes.
struct ShownQueue {
    thread: String,
    queue: ReviewQueue,
    submit: Submit,
}

/// Where the submit of a queue is.
#[derive(Clone, Default)]
enum Submit {
    #[default]
    Idle,
    /// It waits on `target`, outside the scope; `/bisect submit allow` allows it once.
    /// `allowed` were allowed before it.
    Blocked {
        target: String,
        allowed: BTreeSet<String>,
    },
    /// It waits for a yes to the statements it would write.
    Confirm {
        proposal: StatementProposal,
        allowed: BTreeSet<String>,
    },
}

/// How `/bisect submit` goes on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SubmitChoice {
    /// A first submit: it may stop at a target or at statements.
    Plain,
    /// Allows the target the last submit stopped at, once.
    Allow,
    /// Writes the statements the last submit showed.
    Accept,
    /// Submits without writing them.
    Reject,
}

/// What a background queue job needs.
struct QueueJob {
    root: PathBuf,
    id: String,
    scope: String,
    goal: String,
}

impl QueueJob {
    fn prompt_place(&self) -> QueuePlace<'_> {
        QueuePlace {
            root: &self.root,
            scope: &self.scope,
            goal: &self.goal,
        }
    }
}

/// What the model needs for an ask about the open thread.
struct ModelPlace {
    client: Arc<ModelClient>,
    model: String,
}

impl ReviewJobs {
    pub fn busy(&self) -> bool {
        self.review.is_some() || self.queue_job.is_some()
    }
}

impl Controller {
    pub(super) fn review_command(&mut self, cmd: &ParsedCommand) -> Result<(), String> {
        let (action, rest) = Self::split_action(cmd.arg(0));
        match (cmd.name(), action) {
            ("review", Some("send")) if rest.is_empty() => self.send_review(),
            ("review", _) => self.start_review(cmd.arg(0)),
            ("bisect", Some("answer")) => self.answer_item(rest),
            ("bisect", Some("split")) => self.split_item_at(rest),
            ("bisect", Some("reopen")) => self.reopen_item(rest),
            ("bisect", Some("submit")) if rest.is_empty() => self.submit_queue(SubmitChoice::Plain),
            ("bisect", Some("submit")) if rest == "allow" => self.submit_queue(SubmitChoice::Allow),
            ("bisect", Some("submit")) if rest == "accept" => {
                self.submit_queue(SubmitChoice::Accept)
            }
            ("bisect", Some("submit")) if rest == "reject" => {
                self.submit_queue(SubmitChoice::Reject)
            }
            ("bisect", _) => self.open_queue(cmd.arg(0)),
            _ => Err(Self::not_wired(cmd)),
        }
    }

    /// Shows a finished `/review` or queue ask. Called on every tick.
    pub(in crate::tui::controller) fn poll_review(&mut self) {
        if let Some(result) = Self::take(&mut self.review.review) {
            self.review_done(result);
        }
        if let Some(result) = Self::take(&mut self.review.queue_job) {
            self.queue_done(result);
        }
    }

    /// Enter on an item of the queue: its answers.
    pub(in crate::tui::controller) fn item_menu(&mut self, id: &str) -> Result<(), String> {
        let queue = &self.shown_queue().ok_or(NO_QUEUE)?.queue;
        let at = queue.items().iter().position(|i| i.id == id);
        let number = at.ok_or("that item is no longer in the queue")? + 1;
        let item = self.queue_item(id)?;
        let run = |label: &str, line: String| PanelOption::new(label, PanelAct::Run(line));
        let options = if item.state.is_locked() {
            vec![
                run("Change the answer", format!("bisect reopen {number}")),
                PanelOption::new("Leave it", PanelAct::Close),
            ]
        } else {
            let mut options: Vec<PanelOption> = item
                .options
                .iter()
                .map(|o| run(o, format!("bisect answer {number} {o}")))
                .collect();
            options.push(PanelOption::new(
                "Write another answer",
                PanelAct::Ask(AskInput {
                    to: AskFor::Line(format!("bisect answer {number}")),
                    title: item.title.clone(),
                    empty: "Write the answer".to_string(),
                    details: item.prompt.clone(),
                }),
            ));
            options.push(run(
                "Split it into smaller questions",
                format!("bisect split {number}"),
            ));
            options
        };
        let body = Some(item.prompt.clone()).filter(|p| !p.is_empty());
        let panel = Panel::menu(item.title.clone(), body.into_iter().collect(), options);
        self.app.choice = Some(panel);
        Ok(())
    }

    /// Enter on a review finding: the code around it, from the thread's checkout.
    pub(in crate::tui::controller) fn show_review_snippet(
        &mut self,
        at: &str,
    ) -> Result<(), String> {
        let (file, line) = at
            .rsplit_once(':')
            .and_then(|(f, l)| Some((f, l.parse::<usize>().ok()?)))
            .ok_or_else(|| format!("cannot read the location `{at}`"))?;
        let root = self
            .last_review()
            .map_or_else(|| self.root.clone(), |(_, root)| root.clone());
        let view = Self::snippet_view(&root, file, line)?;
        self.app.overlay = Some(view.over(self.app.overlay.take()));
        Ok(())
    }

    // ----- /review -----

    fn start_review(&mut self, base: Option<&str>) -> Result<(), String> {
        if self.review.review.is_some() {
            return Err("a review is already running".to_string());
        }
        let place = self.model_place()?;
        // Without a thread: the main checkout.
        let open = self.open.as_ref();
        let id = self.review_id();
        let thread_root = open.map_or_else(|| self.root.clone(), |o| o.thread_root.clone());
        let target = ReviewHelpers::target(TargetInput {
            thread_root: &thread_root,
            worktree: open.and_then(|o| o.header.worktree.as_ref()),
            base,
        })
        .map_err(|err| err.to_string())?;
        let label = target.label.clone();
        let scip = self.scip.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.bridge.handle().spawn(async move {
            let gathered =
                tokio::task::spawn_blocking(move || ReviewHelpers::gather(&target, &scip)).await;
            let result = match gathered {
                Ok(Ok(material)) => ReviewHelpers::ask(AskReviewInput {
                    client: &place.client,
                    model: &place.model,
                    material: &material,
                })
                .await
                .map(|findings| ReviewHelpers::report(material, findings))
                .map_err(|err| err.to_string()),
                Ok(Err(err)) => Err(err.to_string()),
                Err(err) => Err(format!("the review stopped: {err}")),
            };
            let _ = tx.send(result);
        });
        self.review.review = Some(rx);
        self.review.last.remove(&id);
        self.app.overlay = Some(Overlay::new(
            REVIEW_TITLE,
            vec![
                format!("Reviewing {label}…"),
                "Checks the project rules for the parts you touched, then asks the model. You can close this; the result shows when it is done.".to_string(),
            ],
        ));
        self.review.review_of = Some((id, thread_root));
        Ok(())
    }

    fn review_done(&mut self, result: Result<ReviewReport, String>) {
        let waiting = self.overlay_is(REVIEW_TITLE);
        let Some((thread, root)) = self.review.review_of.take() else {
            return;
        };
        let here = self.review_id() == thread;
        match result {
            Ok(report) => {
                if !here && thread.is_empty() {
                    self.app.transcript.notice(format!(
                        "review of the main checkout: {} finding(s); `/review send` adds them as context",
                        report.findings.len()
                    ));
                } else if !here {
                    self.app.transcript.notice(format!(
                        "review of thread {thread}: {} finding(s); open it and `/review send` adds them as context",
                        report.findings.len()
                    ));
                } else if waiting {
                    self.app.overlay = Some(Self::review_view(&report));
                } else {
                    self.app.transcript.notice(format!(
                        "review: {} finding(s); `/review send` adds them as context",
                        report.findings.len()
                    ));
                }
                self.review.last.insert(thread, (report, root));
            }
            Err(reason) => {
                if waiting && here {
                    self.app.overlay = None;
                }
                self.app
                    .transcript
                    .notice(format!("review failed: {reason}"));
            }
        }
    }

    /// Findings grouped by file (most severe first), then the check findings.
    fn review_view(report: &ReviewReport) -> Overlay {
        let mut lines = vec![format!(
            "Review of {}: {} finding(s), {} connor check finding(s)",
            report.label,
            report.findings.len(),
            report.check.len()
        )];
        for skipped in &report.skipped {
            lines.push(format!(
                "Not reviewed: {} ({} bytes; {})",
                skipped.path, skipped.bytes, skipped.reason
            ));
        }
        let mut items = Vec::new();
        if report.findings.is_empty() {
            lines.push(String::new());
            lines.push("The model found no problems.".to_string());
        }
        for (file, group) in Self::by_file(&report.findings) {
            lines.push(String::new());
            lines.push(file.to_string());
            for f in group {
                items.push(PickItem::new(
                    lines.len(),
                    format!("{}:{}", f.file, f.line.unwrap_or(1)),
                ));
                let at = f.line.map_or_else(String::new, |l| format!("L{l} "));
                lines.push(format!("[{}] {at}{}", Self::severity(f.severity), f.title));
                if !f.detail.is_empty() {
                    lines.push(format!("      {}", f.detail));
                }
                if let Some(suggestion) = &f.suggestion {
                    lines.push(format!("      fix: {suggestion}"));
                }
            }
        }
        if !report.check.is_empty() {
            lines.push(String::new());
            lines.push(format!("connor check · {}", report.components.join(", ")));
            for d in &report.check {
                items.push(PickItem::new(
                    lines.len(),
                    format!("{}:{}", d.file, d.line.unwrap_or(1)),
                ));
                let at = d
                    .line
                    .map_or_else(|| d.file.clone(), |l| format!("{}:{l}", d.file));
                lines.push(format!("{:?} {at}", d.code));
                lines.push(format!("      {}", d.message));
            }
        }
        if !items.is_empty() {
            lines.push(String::new());
            let act = PanelAct::Run("review send".to_string());
            items.push(PickItem::act(lines.len(), act));
            lines.push("Send these findings to Connor".to_string());
        }
        Overlay::new(REVIEW_TITLE, lines).with_picks(PickKind::ReviewFindings, items)
    }

    /// Findings grouped by file, in the order the files first appear.
    fn by_file(findings: &[ReviewFinding]) -> Vec<(&str, Vec<&ReviewFinding>)> {
        let mut groups: Vec<(&str, Vec<&ReviewFinding>)> = Vec::new();
        for f in findings {
            match groups.iter_mut().find(|(file, _)| *file == f.file) {
                Some((_, group)) => group.push(f),
                None => groups.push((f.file.as_str(), vec![f])),
            }
        }
        groups
    }

    fn severity(severity: Severity) -> &'static str {
        match severity {
            Severity::High => "HIGH",
            Severity::Medium => "MED",
            Severity::Low => "low",
        }
    }

    /// The open thread's last review, else the last one made without a thread.
    fn last_review(&self) -> Option<&(ReviewReport, PathBuf)> {
        let last = &self.review.last;
        last.get(&self.review_id()).or_else(|| last.get(""))
    }

    /// Whose review it is: the open thread's id, empty without a thread.
    fn review_id(&self) -> String {
        self.open.as_ref().map_or_default(|o| o.header.id.clone())
    }

    /// "Send to agent": the last review's note goes with the next message.
    fn send_review(&mut self) -> Result<(), String> {
        let note = self
            .last_review()
            .map(|(report, _)| report.context_note.clone())
            .ok_or("no review of this thread yet; run `/review` first")?;
        self.change_thread("send the review", |t| t.add_context(&note))?;
        self.app.overlay = None;
        self.app.transcript.notice(
            "review findings added as context to your next message (say \"fix these\")".to_string(),
        );
        Ok(())
    }

    // ----- /bisect -----

    /// Opens the thread's queue; asks the model for items when it is empty or `request`
    /// is given (default: the thread's goal).
    fn open_queue(&mut self, request: Option<&str>) -> Result<(), String> {
        let open = self.open.as_ref().ok_or("`/bisect` needs an open thread")?;
        let goal = open.header.goal.clone();
        let scope = self.scope();
        let queue = self
            .queue_store()
            .load(&open.header.id)
            .map_err(|err| err.to_string())?;
        let request = request.map(str::trim).filter(|r| !r.is_empty());
        let ask = match request {
            Some(text) => Some(text.to_string()),
            None if queue.items().is_empty() => Some(if goal.trim().is_empty() {
                format!(
                    "Review the next steps in '{}'",
                    queue::display_scope(&scope)
                )
            } else {
                goal
            }),
            None => None,
        };
        self.set_queue(queue, None)?;
        if let Some(text) = ask {
            return self.ask_items(text);
        }
        self.show_queue(None);
        Ok(())
    }

    fn ask_items(&mut self, request: String) -> Result<(), String> {
        let place = self.model_place()?;
        let job = self.queue_place()?;
        self.spawn_queue_job(
            format!("Asking the model for review items: {request}"),
            async move {
                let store = QueueStore::new(&job.root);
                let next_index = store
                    .load(&job.id)
                    .map_err(|e| e.to_string())?
                    .items()
                    .len()
                    + 1;
                let proposed = QueueFlow::ask_items(AskQueueItemsInput {
                    client: &place.client,
                    model: &place.model,
                    place: job.prompt_place(),
                    request: &request,
                    next_index,
                })
                .await;
                store.update::<_, String>(&job.id, |queue| {
                    queue.add_items(proposed);
                    Ok(queue.clone())
                })
            },
        )
    }

    /// `n text` (1-based item number) → a free answer.
    fn answer_item(&mut self, rest: &str) -> Result<(), String> {
        let (n, text) = rest
            .split_once(char::is_whitespace)
            .ok_or("use `/bisect answer <n> <text>`")?;
        let id = self.item_id(n)?;
        self.stage(&id, text.trim())
    }

    /// `n [question]` → split item `n`.
    fn split_item_at(&mut self, rest: &str) -> Result<(), String> {
        let (n, question) = rest
            .split_once(char::is_whitespace)
            .map_or((rest, None), |(n, q)| (n, Some(q.trim())));
        if n.is_empty() {
            return Err("use `/bisect split <n> [question]`".to_string());
        }
        let id = self.item_id(n)?;
        self.split_item(&id, question.map(str::to_string))
    }

    /// `n` → a submitted item becomes editable.
    fn reopen_item(&mut self, rest: &str) -> Result<(), String> {
        let id = self.item_id(rest)?;
        self.change_item(&id, |queue, item_id| queue.reopen(item_id))
    }

    fn stage(&mut self, id: &str, answer: &str) -> Result<(), String> {
        let answer = answer.to_string();
        self.change_item(id, move |queue, item_id| {
            queue.stage(StageInput {
                item_id: item_id.to_string(),
                answer: Some(answer),
                comment: None,
            })
        })
    }

    /// Runs one change on the saved queue and shows the result.
    fn change_item(
        &mut self,
        id: &str,
        change: impl FnOnce(&mut ReviewQueue, &str) -> Result<(), queue::QueueError>,
    ) -> Result<(), String> {
        let store = self.queue_store();
        let thread = self.thread_id()?;
        let saved = store.update::<_, String>(&thread, |queue| {
            change(queue, id).map_err(|err| err.to_string())?;
            Ok(queue.clone())
        })?;
        // The statements a submit showed belong to the answers before this change.
        self.set_queue(saved, Some(Submit::Idle))?;
        self.show_queue(Some(id));
        Ok(())
    }

    /// Splits an item with the model; in place (Part A / Part B) when the model fails.
    fn split_item(&mut self, id: &str, question: Option<String>) -> Result<(), String> {
        let item = self.queue_item(id)?.clone();
        let place = self.model_place()?;
        let job = self.queue_place()?;
        self.spawn_queue_job(format!("Splitting “{}”…", item.title), async move {
            let subitems = QueueFlow::ask_subitems(AskQueueSubitemsInput {
                client: &place.client,
                model: &place.model,
                place: job.prompt_place(),
                item: &item,
                question: question.as_deref(),
            })
            .await;
            QueueStore::new(&job.root).update::<_, String>(&job.id, |queue| {
                let replaced = queue
                    .replace_with_subitems(&item.id, subitems)
                    .map_err(|err| err.to_string())?;
                if !replaced {
                    queue
                        .split_in_place(&item.id, question.as_deref())
                        .map_err(|err| err.to_string())?;
                }
                Ok(queue.clone())
            })
        })
    }

    /// Submits the batch, or goes on with one a previous submit paused (see [`SubmitChoice`]).
    /// The answers' statements reach `.connor.md` only after `/bisect submit accept`.
    fn submit_queue(&mut self, choice: SubmitChoice) -> Result<(), String> {
        let open = self.open.as_ref().ok_or("`/bisect` needs an open thread")?;
        let id = open.header.id.clone();
        let scope = self.scope();
        let (allowed, statements) = match choice {
            SubmitChoice::Plain => (BTreeSet::new(), None),
            SubmitChoice::Allow => {
                let Submit::Blocked {
                    target,
                    mut allowed,
                } = self.submit_state()
                else {
                    return Err("no submit waits for this; `/bisect submit` first".to_string());
                };
                allowed.insert(target);
                (allowed, None)
            }
            SubmitChoice::Accept | SubmitChoice::Reject => {
                let Submit::Confirm { proposal, allowed } = self.submit_state() else {
                    return Err(
                        "no statements wait for a decision; `/bisect submit` first".to_string()
                    );
                };
                let accepted = if choice == SubmitChoice::Accept {
                    proposal.statements
                } else {
                    Vec::new()
                };
                (allowed, Some(accepted))
            }
        };
        let root = self.root.clone();
        let store = self.queue_store();
        let outcome = store.update::<_, String>(&id, |queue| {
            QueueFlow::submit(SubmitQueueInput {
                root: &root,
                scope: &scope,
                thread_id: &id,
                allowed: &allowed,
                statements: statements.as_deref(),
                queue,
            })
            .map_err(|err| err.to_string())
        })?;
        let queue = store.load(&id).map_err(|err| err.to_string())?;
        self.set_queue(queue, Some(Submit::Idle))?;
        let (note, submit) = match outcome {
            SubmitOutcome::Submitted { saved, note } => {
                if let Some(note) = note {
                    self.change_thread("add the review answers", |t| t.add_context(&note))?;
                }
                let spec = match choice {
                    SubmitChoice::Accept => "statements added to its `.connor.md`",
                    _ => "no statement written",
                };
                (
                    format!("batch submitted: {saved} answer(s) for `{scope}`; {spec}"),
                    Submit::Idle,
                )
            }
            SubmitOutcome::Confirm(proposal) => {
                let text = format!(
                    "submit waits: the answers add to `{}`:\n{}\n{}\n`/bisect submit accept` writes them, `/bisect submit reject` submits without them",
                    proposal.path,
                    proposal
                        .lines
                        .iter()
                        .map(|l| format!("  + {l}"))
                        .collect::<Vec<_>>()
                        .join("\n"),
                    proposal.reason
                );
                (text, Submit::Confirm { proposal, allowed })
            }
            SubmitOutcome::Blocked(blocked) => {
                let text = format!(
                    "submit paused: `{}` is outside scope `{scope}`; `/bisect submit allow` allows it once",
                    blocked.target_path
                );
                let target = blocked.target_path;
                (text, Submit::Blocked { target, allowed })
            }
        };
        if let Some(shown) = &mut self.review.queue {
            shown.submit = submit;
        }
        self.app.transcript.notice(note);
        self.show_queue(None);
        Ok(())
    }

    fn queue_done(&mut self, result: Result<ReviewQueue, String>) {
        match result {
            Ok(_) if self.thread_id().ok().as_ref() != Some(&self.review.queue_job_thread) => {
                self.app.transcript.notice(format!(
                    "review queue of thread {} updated; open it and `/bisect` shows it",
                    self.review.queue_job_thread
                ));
            }
            Ok(queue) => {
                let selected = queue.items().get(queue.active()).map(|i| i.id.clone());
                if let Err(reason) = self.set_queue(queue, Some(Submit::Idle)) {
                    self.app.transcript.notice(reason);
                } else if self.overlay_is(QUEUE_TITLE) {
                    self.show_queue(selected.as_deref());
                } else {
                    self.app
                        .transcript
                        .notice("review queue updated; `/bisect` shows it".to_string());
                }
            }
            Err(reason) => self
                .app
                .transcript
                .notice(format!("review queue: {reason}")),
        }
    }

    fn spawn_queue_job(
        &mut self,
        what: String,
        job: impl std::future::Future<Output = Result<ReviewQueue, String>> + Send + 'static,
    ) -> Result<(), String> {
        if self.review.queue_job.is_some() {
            return Err("the model is still working on the queue".to_string());
        }
        self.review.queue_job_thread = self.thread_id()?;
        let (tx, rx) = std::sync::mpsc::channel();
        self.bridge.handle().spawn(async move {
            let _ = tx.send(job.await);
        });
        self.review.queue_job = Some(rx);
        let mut lines = vec![what, String::new()];
        if let Some(shown) = self.shown_queue() {
            lines.extend(self.queue_lines(shown).0);
        }
        self.app.overlay = Some(Overlay::new(QUEUE_TITLE, lines));
        Ok(())
    }

    /// The queue overlay; `selected` = the item id to keep selected.
    fn show_queue(&mut self, selected: Option<&str>) {
        let Some(shown) = self.shown_queue() else {
            return;
        };
        let queue = &shown.queue;
        let (lines, items) = self.queue_lines(shown);
        let selected = selected
            .and_then(|id| items.iter().position(|i| i.id == id))
            .unwrap_or_else(|| queue.active().min(items.len().saturating_sub(1)));
        let mut view = Overlay::new(QUEUE_TITLE, lines).with_picks(PickKind::Queue, items);
        if let Some(picker) = &mut view.picker {
            picker.selected = selected;
        }
        self.app.overlay = Some(view);
    }

    fn queue_lines(&self, shown: &ShownQueue) -> (Vec<String>, Vec<PickItem>) {
        let ShownQueue { queue, submit, .. } = shown;
        let answered = queue.answered().count();
        let scope = self.scope();
        let mut lines = vec![
            format!(
                "{}: {} item(s), {answered} answered",
                queue::display_scope(&scope),
                queue.items().len()
            ),
            "Answer them one by one, then submit them together.".to_string(),
        ];
        let mut items = Vec::new();
        if queue.items().is_empty() {
            lines.push(String::new());
            lines.push(
                "The queue is empty. `/bisect <request>` asks the model for items.".to_string(),
            );
        }
        for (at, item) in queue.items().iter().enumerate() {
            lines.push(String::new());
            items.push(PickItem::new(lines.len(), item.id.clone()));
            lines.push(format!(
                "#{} [{}] {}",
                at + 1,
                Self::item_status(&item.state),
                item.title
            ));
            if !item.prompt.is_empty() {
                lines.push(format!("      {}", item.prompt));
            }
            let options: Vec<String> = item
                .options
                .iter()
                .take(9)
                .enumerate()
                .map(|(n, o)| format!("{}) {o}", n + 1))
                .collect();
            lines.push(format!("      {}", options.join("  ")));
            if let Some(answer) = item.state.answer() {
                lines.push(format!("      answer: {answer}"));
            }
            if let Some(detail) = &item.expanded_detail {
                lines.push(format!("      {detail}"));
            }
        }
        lines.push(String::new());
        if let Submit::Confirm { proposal, .. } = submit {
            lines.push(format!("Your answers would add to `{}`:", proposal.path));
            lines.extend(proposal.lines.iter().map(|l| format!("  + {l}")));
        }
        let mut row = |label: String, line: &str| {
            let act = PanelAct::Run(line.to_string());
            items.push(PickItem::act(lines.len(), act));
            lines.push(label);
        };
        match submit {
            Submit::Blocked { target, .. } => row(
                format!("Submit, and allow `{target}` outside the scope once"),
                "bisect submit allow",
            ),
            Submit::Confirm { proposal, .. } => {
                row(
                    format!(
                        "Submit, and add {} statement(s) to `{}`",
                        proposal.lines.len(),
                        proposal.path
                    ),
                    "bisect submit accept",
                );
                row(
                    "Submit without adding them".to_string(),
                    "bisect submit reject",
                );
            }
            Submit::Idle if answered > 0 => {
                row("Submit the answers".to_string(), "bisect submit");
            }
            Submit::Idle => {}
        }
        (lines, items)
    }

    fn item_status(state: &ItemState) -> &'static str {
        match state {
            ItemState::Open => " ",
            other => other.label(),
        }
    }

    // ----- helpers -----

    fn queue_store(&self) -> QueueStore {
        QueueStore::new(&self.root)
    }

    fn thread_id(&self) -> Result<String, String> {
        self.open
            .as_ref()
            .map(|open| open.header.id.clone())
            .ok_or_else(|| NO_QUEUE.to_string())
    }

    /// What the prompts of a queue job need; owned, so the job can run in the background.
    fn queue_place(&self) -> Result<QueueJob, String> {
        let open = self.open.as_ref().ok_or("`/bisect` needs an open thread")?;
        Ok(QueueJob {
            root: self.root.clone(),
            id: open.header.id.clone(),
            scope: self.scope(),
            goal: open.header.goal.clone(),
        })
    }

    /// The open thread's queue, once it was shown.
    fn shown_queue(&self) -> Option<&ShownQueue> {
        let thread = &self.open.as_ref()?.header.id;
        let shown = self.review.queue.as_ref();
        shown.filter(|shown| shown.thread == *thread)
    }

    fn submit_state(&self) -> Submit {
        self.shown_queue()
            .map_or(Submit::Idle, |shown| shown.submit.clone())
    }

    /// Keeps `queue` as the open thread's; `submit` = where its submit is now (`None`: as it
    /// was, when the thread's queue is still the same).
    fn set_queue(&mut self, queue: ReviewQueue, submit: Option<Submit>) -> Result<(), String> {
        let kept = self.shown_queue().filter(|shown| shown.queue == queue);
        let submit = submit
            .or_else(|| kept.map(|shown| shown.submit.clone()))
            .unwrap_or_default();
        self.review.queue = Some(ShownQueue {
            thread: self.thread_id()?,
            queue,
            submit,
        });
        Ok(())
    }

    fn queue_item(&self, id: &str) -> Result<&ReviewItem, String> {
        self.shown_queue()
            .ok_or(NO_QUEUE)?
            .queue
            .items()
            .iter()
            .find(|i| i.id == id)
            .ok_or_else(|| "that item is no longer in the queue".to_string())
    }

    /// The id of item `n` (1-based).
    fn item_id(&self, n: &str) -> Result<String, String> {
        let queue = &self.shown_queue().ok_or(NO_QUEUE)?.queue;
        n.trim_start_matches('#')
            .parse::<usize>()
            .ok()
            .and_then(|n| queue.items().get(n.wrapping_sub(1)))
            .map(|i| i.id.clone())
            .ok_or_else(|| format!("no item `{n}`; `/bisect` lists them"))
    }

    fn model_place(&self) -> Result<ModelPlace, String> {
        let (client, model) = self.thread_model()?;
        Ok(ModelPlace { client, model })
    }

    pub(super) fn overlay_is(&self, title: &str) -> bool {
        self.app.overlay.as_ref().is_some_and(|v| v.title == title)
    }

    fn take<T>(rx: &mut Option<Receiver<Result<T, String>>>) -> Option<Result<T, String>> {
        let result = match rx.as_ref()?.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err("the job stopped".to_string()),
        };
        *rx = None;
        Some(result)
    }
}

const REVIEW_TITLE: &str = "Review";
const QUEUE_TITLE: &str = "Review queue";
const NO_QUEUE: &str = "no review queue is open; run `/bisect` first";

#[cfg(test)]
#[path = "review_tests.rs"]
mod tests;
