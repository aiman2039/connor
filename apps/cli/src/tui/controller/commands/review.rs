//! Review group (#263 P2): `/review` and `/bisect`.
//!
//! `/review [base]` runs on the runtime (diff + `connor check` + one model ask), so the
//! input stays free; [`Controller::poll_review`] shows the findings. Enter shows a
//! finding's code, `s` (or `/review send`) adds the findings as a `[context]` note.
//!
//! `/bisect [request]` opens the One-by-One review queue of the thread's scope. The queue
//! is the web server's scoped thread for that scope (`.connor-state/web.json`, shared
//! through `QueueHelpers`); the model fills it when it is empty or a request is given.
//! In the overlay: 1-9 pick an option for the selected item, `b` splits it, `s` submits
//! the batch; `/bisect answer <n> <text>` stages a free answer.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};

use connor_backend::bisect::{BisectHelpers, ReviewItemStatus, ScopedThread, StageItemUpdateInput};
use connor_backend::commands::ParsedCommand;
use connor_backend::llm::ModelClient;
use connor_backend::review::{
    AskReviewInput, ReviewFinding, ReviewHelpers, ReviewReport, Severity, TargetInput,
};
use connor_backend::routes::{AskItemsInput, AskSubitemsInput, QueueHelpers};

use super::Controller;
use crate::tui::state::{Overlay, PickItem, PickKind, Picker};

/// Background work and results of this group.
#[derive(Default)]
pub(in crate::tui::controller) struct ReviewJobs {
    /// `/review` running.
    review: Option<Receiver<Result<ReviewReport, String>>>,
    /// The checkout of the running review.
    root: Option<PathBuf>,
    /// The last review and where its files are (the thread's checkout).
    last: Option<(ReviewReport, PathBuf)>,
    /// A model ask for the queue (new items or a split) running.
    queue_job: Option<Receiver<Result<ScopedThread, String>>>,
    /// The queue on screen.
    queue: Option<ScopedThread>,
}

/// What the model needs for an ask about the open thread.
struct ModelPlace {
    client: Arc<ModelClient>,
    model: String,
}

impl Controller {
    pub(super) fn review_command(&mut self, cmd: &ParsedCommand) -> Result<(), String> {
        let (action, rest) = Self::split_action(cmd.arg(0));
        match (cmd.name(), action) {
            ("review", Some("send")) if rest.is_empty() => self.send_review(),
            ("review", _) => self.start_review(cmd.arg(0)),
            ("bisect", Some("answer")) => self.answer_item(rest),
            ("bisect", Some("split")) => self.split_item_at(rest),
            ("bisect", Some("submit")) if rest.is_empty() => self.submit_queue(),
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

    /// A letter or digit in an overlay with pickable rows of this group.
    pub(in crate::tui::controller) fn overlay_key(&mut self, key: char) -> Result<(), String> {
        let Some((kind, item)) = self.app.overlay.as_ref().and_then(|v| v.picked()) else {
            return Ok(());
        };
        let id = item.id.clone();
        match (kind, key) {
            (PickKind::ReviewFindings, 's') => self.send_review(),
            (PickKind::Queue, '1'..='9') => {
                let option = key as usize - '1' as usize;
                self.pick_option(&id, option)
            }
            (PickKind::Queue, 'b') => self.split_item(&id, None),
            (PickKind::Queue, 's') => self.submit_queue(),
            _ => Ok(()),
        }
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
            .review
            .last
            .as_ref()
            .map_or_else(|| self.root.clone(), |(_, root)| root.clone());
        self.app.overlay = Some(Self::snippet_view(&root, file, line)?);
        Ok(())
    }

    // ----- /review -----

    fn start_review(&mut self, base: Option<&str>) -> Result<(), String> {
        if self.review.review.is_some() {
            return Err("a review is already running".to_string());
        }
        let open = self.open.as_ref().ok_or("`/review` needs an open thread")?;
        let place = self.model_place()?;
        let thread_root = open.thread_root.clone();
        let target = ReviewHelpers::target(TargetInput {
            thread_root: &thread_root,
            worktree: open.header.worktree.as_ref(),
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
        self.review.last = None;
        self.app.overlay = Some(Overlay::new(
            REVIEW_TITLE,
            vec![
                format!("Reviewing {label}…"),
                "Runs connor check (all stages) for the touched components, then asks the model. Esc closes this; the result shows when it is done.".to_string(),
            ],
        ));
        self.review.root = Some(thread_root);
        Ok(())
    }

    fn review_done(&mut self, result: Result<ReviewReport, String>) {
        let waiting = self.overlay_is(REVIEW_TITLE);
        match result {
            Ok(report) => {
                let root = self.review.root.take().unwrap_or_else(|| self.root.clone());
                if waiting {
                    self.app.overlay = Some(Self::review_view(&report));
                } else {
                    self.app.transcript.notice(format!(
                        "review: {} finding(s); `/review send` adds them as context",
                        report.findings.len()
                    ));
                }
                self.review.last = Some((report, root));
            }
            Err(reason) => {
                if waiting {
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
            "Review of {} · {} finding(s) · {} connor check finding(s)",
            report.label,
            report.findings.len(),
            report.check.len()
        )];
        lines.push(
            "Enter shows the code · s sends the findings to the agent as context".to_string(),
        );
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
                items.push(PickItem {
                    line: lines.len(),
                    id: format!("{}:{}", f.file, f.line.unwrap_or(1)),
                });
                let at = f.line.map_or_else(String::new, |l| format!("L{l} "));
                lines.push(format!(
                    "  [{}] {at}{}",
                    Self::severity(f.severity),
                    f.title
                ));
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
                items.push(PickItem {
                    line: lines.len(),
                    id: format!("{}:{}", d.file, d.line.unwrap_or(1)),
                });
                let at = d
                    .line
                    .map_or_else(|| d.file.clone(), |l| format!("{}:{l}", d.file));
                lines.push(format!("  {:?} {at}", d.code));
                lines.push(format!("      {}", d.message));
            }
        }
        let picker = (!items.is_empty()).then_some(Picker {
            kind: PickKind::ReviewFindings,
            items,
            selected: 0,
        });
        Overlay {
            picker,
            ..Overlay::new(REVIEW_TITLE, lines)
        }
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

    /// "Send to agent": the last review's note goes with the next message.
    fn send_review(&mut self) -> Result<(), String> {
        let note = self
            .review
            .last
            .as_ref()
            .map(|(report, _)| report.context_note.clone())
            .ok_or("no review yet; run `/review` first")?;
        self.change_thread("send the review", |t| t.add_context(&note))?;
        self.app.overlay = None;
        self.app.transcript.notice(
            "review findings added as context to your next message (say \"fix these\")".to_string(),
        );
        Ok(())
    }

    // ----- /bisect -----

    /// Opens the scope's queue; asks the model for items when it is empty or `request`
    /// is given (default: the thread's goal).
    fn open_queue(&mut self, request: Option<&str>) -> Result<(), String> {
        let open = self.open.as_ref().ok_or("`/bisect` needs an open thread")?;
        let goal = open.header.goal.clone();
        let queue = QueueHelpers::open_scope(&self.root, &self.scope(), &goal)
            .map_err(|err| err.to_string())?;
        let request = request.map(str::trim).filter(|r| !r.is_empty());
        let ask = match request {
            Some(text) => Some(text.to_string()),
            None if queue.review_queue.is_empty() => Some(if goal.trim().is_empty() {
                format!(
                    "Review the next steps in '{}'",
                    BisectHelpers::display_scope(&queue.scope_folder)
                )
            } else {
                goal
            }),
            None => None,
        };
        self.review.queue = Some(queue.clone());
        if let Some(text) = ask {
            return self.ask_items(queue, text);
        }
        self.show_queue(None);
        Ok(())
    }

    fn ask_items(&mut self, queue: ScopedThread, request: String) -> Result<(), String> {
        let place = self.model_place()?;
        let root = self.root.clone();
        self.spawn_queue_job(
            format!("Asking the model for review items: {request}"),
            async move {
                let mut queue = queue;
                let proposed = QueueHelpers::ask_items(AskItemsInput {
                    client: &place.client,
                    model: &place.model,
                    workspace_root: &root,
                    thread: &queue,
                    request: &request,
                })
                .await;
                QueueHelpers::add_items(&mut queue, proposed);
                QueueHelpers::save_thread(&root, &queue).map_err(|err| err.to_string())?;
                Ok(queue)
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

    fn pick_option(&mut self, id: &str, option: usize) -> Result<(), String> {
        let answer = self
            .queue_item(id)?
            .options
            .get(option)
            .cloned()
            .ok_or_else(|| format!("this item has no option {}", option + 1))?;
        self.stage(id, &answer)
    }

    fn stage(&mut self, id: &str, answer: &str) -> Result<(), String> {
        let queue = self.review.queue.as_mut().ok_or(NO_QUEUE)?;
        BisectHelpers::stage_item_update(
            queue,
            StageItemUpdateInput {
                item_id: id.to_string(),
                draft_answer: Some(answer.to_string()),
                comment: None,
                locked: None,
            },
        );
        QueueHelpers::save_thread(&self.root, queue).map_err(|err| err.to_string())?;
        self.show_queue(Some(id));
        Ok(())
    }

    /// Splits an item with the model; in place (Part A / Part B) when the model fails.
    fn split_item(&mut self, id: &str, question: Option<String>) -> Result<(), String> {
        let queue = self.review.queue.clone().ok_or(NO_QUEUE)?;
        let item = self.queue_item(id)?.clone();
        let place = self.model_place()?;
        let root = self.root.clone();
        self.spawn_queue_job(format!("Splitting “{}”…", item.title), async move {
            let mut queue = queue;
            let subitems = QueueHelpers::ask_subitems(AskSubitemsInput {
                client: &place.client,
                model: &place.model,
                workspace_root: &root,
                thread: &queue,
                item: &item,
                question: question.as_deref(),
            })
            .await;
            if !BisectHelpers::replace_item_with_subitems(&mut queue, &item.id, subitems) {
                BisectHelpers::bisect_item_in_place(&mut queue, &item.id, question.as_deref());
            }
            QueueHelpers::save_thread(&root, &queue).map_err(|err| err.to_string())?;
            Ok(queue)
        })
    }

    fn submit_queue(&mut self) -> Result<(), String> {
        let queue = self.review.queue.as_mut().ok_or(NO_QUEUE)?;
        let submitted = QueueHelpers::submit(&self.root, queue).map_err(|err| err.to_string())?;
        QueueHelpers::save_thread(&self.root, queue).map_err(|err| err.to_string())?;
        let scope = queue.scope_folder.clone();
        let note = if submitted {
            format!("batch submitted: answers saved to the `.connor.jsonc` of `{scope}`")
        } else {
            let target = queue
                .pending_write_approval
                .as_ref()
                .map_or("a file", |p| p.target_path.as_str());
            format!(
                "submit paused: `{target}` is outside scope `{scope}`; approve it in the web Queue tab"
            )
        };
        self.app.transcript.notice(note);
        self.show_queue(None);
        Ok(())
    }

    fn queue_done(&mut self, result: Result<ScopedThread, String>) {
        match result {
            Ok(queue) => {
                let selected = queue
                    .review_queue
                    .get(queue.active_item_index)
                    .map(|i| i.id.clone());
                self.review.queue = Some(queue);
                if self.overlay_is(QUEUE_TITLE) {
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
        job: impl std::future::Future<Output = Result<ScopedThread, String>> + Send + 'static,
    ) -> Result<(), String> {
        if self.review.queue_job.is_some() {
            return Err("the model is still working on the queue".to_string());
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.bridge.handle().spawn(async move {
            let _ = tx.send(job.await);
        });
        self.review.queue_job = Some(rx);
        let mut lines = vec![what, String::new()];
        if let Some(queue) = &self.review.queue {
            lines.extend(Self::queue_lines(queue).0);
        }
        self.app.overlay = Some(Overlay::new(QUEUE_TITLE, lines));
        Ok(())
    }

    /// The queue overlay; `selected` = the item id to keep selected.
    fn show_queue(&mut self, selected: Option<&str>) {
        let Some(queue) = &self.review.queue else {
            return;
        };
        let (lines, items) = Self::queue_lines(queue);
        let selected = selected
            .and_then(|id| items.iter().position(|i| i.id == id))
            .unwrap_or_else(|| queue.active_item_index.min(items.len().saturating_sub(1)));
        let picker = (!items.is_empty()).then_some(Picker {
            kind: PickKind::Queue,
            items,
            selected,
        });
        self.app.overlay = Some(Overlay {
            picker,
            ..Overlay::new(QUEUE_TITLE, lines)
        });
    }

    fn queue_lines(queue: &ScopedThread) -> (Vec<String>, Vec<PickItem>) {
        let answered = queue
            .review_queue
            .iter()
            .filter(|i| !i.draft_answer.is_empty())
            .count();
        let mut lines = vec![
            format!(
                "Scope `{}` · {} item(s), {answered} answered",
                BisectHelpers::display_scope(&queue.scope_folder),
                queue.review_queue.len()
            ),
            "1-9 pick an option · b split the item · s submit the batch · /bisect answer <n> <text>"
                .to_string(),
        ];
        if let Some(pending) = &queue.pending_write_approval {
            lines.push(format!(
                "Submit paused: `{}` is outside the scope; approve it in the web Queue tab",
                pending.target_path
            ));
        }
        let mut items = Vec::new();
        if queue.review_queue.is_empty() {
            lines.push(String::new());
            lines.push(
                "The queue is empty. `/bisect <request>` asks the model for items.".to_string(),
            );
        }
        for (at, item) in queue.review_queue.iter().enumerate() {
            lines.push(String::new());
            items.push(PickItem {
                line: lines.len(),
                id: item.id.clone(),
            });
            lines.push(format!(
                "#{} [{}] {}",
                at + 1,
                Self::item_status(item.status),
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
            if !item.draft_answer.is_empty() {
                lines.push(format!("      answer: {}", item.draft_answer));
            }
            if let Some(detail) = &item.expanded_detail {
                lines.push(format!("      {detail}"));
            }
        }
        (lines, items)
    }

    fn item_status(status: ReviewItemStatus) -> &'static str {
        match status {
            ReviewItemStatus::Unanswered => " ",
            ReviewItemStatus::Answered => "answered",
            ReviewItemStatus::Edited => "edited",
            ReviewItemStatus::Locked => "locked",
        }
    }

    // ----- helpers -----

    fn queue_item(&self, id: &str) -> Result<&connor_backend::bisect::ReviewItem, String> {
        self.review
            .queue
            .as_ref()
            .ok_or(NO_QUEUE)?
            .review_queue
            .iter()
            .find(|i| i.id == id)
            .ok_or_else(|| "that item is no longer in the queue".to_string())
    }

    /// The id of item `n` (1-based).
    fn item_id(&self, n: &str) -> Result<String, String> {
        let queue = self.review.queue.as_ref().ok_or(NO_QUEUE)?;
        n.trim_start_matches('#')
            .parse::<usize>()
            .ok()
            .and_then(|n| queue.review_queue.get(n.wrapping_sub(1)))
            .map(|i| i.id.clone())
            .ok_or_else(|| format!("no item `{n}`; `/bisect` lists them"))
    }

    fn model_place(&self) -> Result<ModelPlace, String> {
        let open = self.open.as_ref().ok_or("open a thread first")?;
        let client = open
            .client
            .clone()
            .map_err(|reason| format!("cannot call the model: {reason}"))?;
        Ok(ModelPlace {
            client,
            model: open.header.model.clone(),
        })
    }

    fn overlay_is(&self, title: &str) -> bool {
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
