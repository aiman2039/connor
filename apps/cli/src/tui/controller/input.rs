//! The input's extras: the message queue, ↑ ↓ history, Ctrl+R search, and Ctrl+G
//! (`$EDITOR`).

use super::Controller;
use crate::tui::history::{HistorySearch, Recall};
use connor_backend::agent::{MAX_WAKES, NewQueued, QueuedFrom, ThreadQueue, ThreadStore};

use crate::tui::queue::{QueueLines, RunOutcome};

impl Controller {
    /// Adds what the user sent (a message or a command) to the history of the open thread.
    pub(super) fn remember(&mut self, text: &str) {
        let thread = self.open.as_ref().map(|o| o.header.id.clone());
        self.history.push(thread.as_deref(), text);
        self.recall = None;
    }

    /// The open thread's id, for its queue in the thread store (#781).
    pub(super) fn queue_thread(&self) -> Result<String, String> {
        self.open
            .as_ref()
            .map(|o| o.header.id.clone())
            .ok_or_else(|| "no thread is open".to_string())
    }

    /// Reads the open thread's queue again (another process may have changed it).
    pub(super) fn reload_queue(&mut self) {
        let store = ThreadStore::new(&self.root);
        self.app.queue = match self.queue_thread() {
            Ok(id) => ThreadQueue::open(&store).items(&id).unwrap_or_default(),
            Err(_) => Vec::new(),
        };
    }

    /// Enter during a run: the message waits in the thread's queue. A run of an API thread
    /// takes it after its step, a turn of an agent CLI at once; an old agent CLI cannot, so
    /// there it waits for the run to end.
    pub(super) fn queue_message(&mut self, text: &str) -> Result<u64, String> {
        let queued = self.push_queued(NewQueued::new(text, QueuedFrom::User))?;
        let count = self.app.queue.len();
        self.app.flash = Some(if self.app.only_background() {
            "Sent; the background work goes on".to_string()
        } else if !self.app.run_reads_messages() {
            format!("Queued ({count}). It starts when this run ends; /queue shows or drops it")
        } else if self.app.request.is_some() {
            format!("Queued ({count}). Connor reads it after you answer the request")
        } else {
            "Connor reads it after this step; /queue shows or drops it".to_string()
        });
        Ok(queued)
    }

    /// Takes the message `item` off the queue again.
    pub(super) fn unqueue(&mut self, item: u64) {
        let store = ThreadStore::new(&self.root);
        if let Ok(id) = self.queue_thread()
            && let Err(err) = ThreadQueue::open(&store).remove(&id, item)
        {
            self.app.transcript.notice(err.to_string());
        }
        self.app.flash = None;
        self.reload_queue();
    }

    /// `/queue add <text>`: the message starts the next run, after this one.
    fn queue_for_later(&mut self, text: &str) -> Result<(), String> {
        if !self.app.status.running && self.app.request.is_none() {
            return Err("no run is going on: send the message".to_string());
        }
        self.push_queued(NewQueued::new(text, QueuedFrom::Later))?;
        self.app.flash = Some(format!(
            "Queued ({}). It starts when this run ends",
            self.app.queue.len()
        ));
        Ok(())
    }

    fn push_queued(&mut self, new: NewQueued) -> Result<u64, String> {
        let id = self.queue_thread()?;
        let item = ThreadQueue::open(&ThreadStore::new(&self.root))
            .push(&id, new)
            .map_err(|err| err.to_string())?;
        self.reload_queue();
        Ok(item.id)
    }

    /// After a run: a run that ended starts the first queued message, unless it waits for a
    /// permission decision, the user stopped it or it failed.
    pub(super) fn after_run(&mut self, outcome: RunOutcome) {
        self.reload_queue();
        if self.app.queue.is_empty() {
            return;
        }
        if !outcome.drains() {
            if outcome != RunOutcome::Paused {
                let own = self.app.run_reads_messages()
                    && self.app.queue.iter().all(|q| q.from == QueuedFrom::User);
                let next = if own {
                    "they go along with your next message, or /queue send"
                } else {
                    "/queue send starts the first"
                };
                let after = if outcome == RunOutcome::Failed {
                    " after the error"
                } else {
                    ""
                };
                self.app.transcript.notice(format!(
                    "{} queued message(s) kept{after}: {next}; /queue drop <n> drops one",
                    self.app.queue.len()
                ));
            }
            return;
        }
        if self.wakes_spent() {
            return;
        }
        if let Err(reason) = self.send_first_queued() {
            self.app.transcript.notice(reason);
        }
    }

    /// The user acted on the open thread: its wake notes may start runs again.
    pub(in crate::tui::controller) fn user_acted(&mut self) {
        // A thread that is not saved yet has no queue and no wakes.
        if let Ok(id) = self.queue_thread() {
            let _ = ThreadQueue::open(&ThreadStore::new(&self.root)).user_acted(&id);
        }
    }

    /// True when a wake note of the open thread waits for the user after too many wakes in
    /// a row; the chat says so.
    pub(in crate::tui::controller) fn wakes_spent(&mut self) -> bool {
        let store = ThreadStore::new(&self.root);
        let spent = self
            .queue_thread()
            .is_ok_and(|id| ThreadQueue::open(&store).wakes_spent(&id).unwrap_or(false));
        if spent {
            self.app.transcript.notice(format!(
                "Its threads started it {MAX_WAKES} times in a row, so it now waits for you: send a message or /queue send"
            ));
        }
        spent
    }

    /// Sends the first queued message.
    pub(in crate::tui::controller) fn send_first_queued(&mut self) -> Result<(), String> {
        self.not_starting()?;
        let id = self.queue_thread()?;
        let store = ThreadStore::new(&self.root);
        // The queue file keeps the message until the run saved the thread with it.
        let thread = self
            .open
            .as_mut()
            .filter(|open| open.header.id == id)
            .and_then(|open| open.run.thread_mut())
            .ok_or("a run is in progress")?;
        let item = ThreadQueue::open(&store)
            .start_first(thread)
            .map_err(|err| err.to_string())?
            .ok_or("nothing is queued")?;
        let restore = |this: &mut Self, item: &connor_backend::agent::QueuedMessage| {
            if let Some(thread) = this.open.as_mut().and_then(|open| open.run.thread_mut())
                && let Err(err) = ThreadQueue::open(&store).not_started(thread, item.id)
            {
                this.app.transcript.notice(err.to_string());
            }
            this.reload_queue();
        };
        if let Some(call) = &item.call
            && let Some(open) = self.open.as_mut()
        {
            // A lead's replayed call sees that this message ran.
            open.header.prompted_by_call = Some(call.clone());
            if let Err(err) = store.set_header(&open.header) {
                restore(self, &item);
                return Err(err.to_string());
            }
        }
        if let Err(err) = self.send_text(item.text.clone()) {
            restore(self, &item);
            return Err(err);
        }
        self.reload_queue();
        Ok(())
    }

    /// `/queue`: list the queue; `/queue add <text>`: a message for after the run;
    /// `/queue send`: start the first message now;
    /// `/queue drop <n>`: drop message n; `/queue clear`: drop all.
    pub(super) fn queue_command(&mut self, arg: Option<&str>) -> Result<(), String> {
        self.reload_queue();
        let usage = "usage: /queue [add <text> | send | drop <n> | clear]";
        let arg = arg.unwrap_or("").trim();
        if let Some(text) = arg
            .strip_prefix("add")
            .filter(|t| t.starts_with(char::is_whitespace))
        {
            return self.queue_for_later(text.trim());
        }
        let mut words = arg.split_whitespace();
        match (words.next(), words.next()) {
            (None, _) => {
                self.app.transcript.notice(QueueLines::list(
                    &self.app.queue,
                    self.app.run_reads_messages(),
                ));
                Ok(())
            }
            (Some("send"), None) => {
                self.not_running("send the queue")?;
                if self.app.request.is_some() {
                    return Err("answer the permission request first".to_string());
                }
                self.user_acted();
                self.send_first_queued()
            }
            (Some("drop"), Some(n)) => {
                let at = n
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| n.checked_sub(1))
                    .and_then(|at| self.app.queue.get(at))
                    .map(|item| item.id)
                    .ok_or_else(|| format!("no queued message {n}; /queue lists them"))?;
                let id = self.queue_thread()?;
                let store = ThreadStore::new(&self.root);
                ThreadQueue::open(&store)
                    .remove(&id, at)
                    .map_err(|err| err.to_string())?;
                self.reload_queue();
                self.app.flash = Some(format!("dropped queued message {n}"));
                Ok(())
            }
            (Some("clear"), None) => {
                let id = self.queue_thread()?;
                let store = ThreadStore::new(&self.root);
                let dropped = ThreadQueue::open(&store)
                    .clear(&id)
                    .map_err(|err| err.to_string())?;
                self.reload_queue();
                self.app.flash = Some(match dropped {
                    0 => "nothing is queued".to_string(),
                    n => format!("dropped {n} queued message(s)"),
                });
                Ok(())
            }
            (Some(other), _) => Err(format!("`/queue {other}`: {usage}")),
        }
    }

    /// ↑: the line above; on the first line (or while browsing), an older entry.
    pub(super) fn input_up(&mut self) {
        let browsing = self.browsing();
        if !browsing && !self.app.input.on_first_line() {
            self.app.input.up();
            return;
        }
        let pos = match &self.recall {
            Some(r) if browsing => r.pos + 1,
            _ => 0,
        };
        let Some(text) = self.history_text(pos) else {
            return;
        };
        let draft = match self.recall.take() {
            Some(r) if browsing => r.draft,
            _ => self.app.input.text().to_string(),
        };
        self.show_recalled(Recall {
            pos,
            draft,
            shown: text,
        });
    }

    /// ↓: the line below; while browsing, a newer entry, then the draft again.
    pub(super) fn input_down(&mut self) {
        if !self.browsing() {
            if !self.app.input.on_last_line() {
                self.app.input.down();
            }
            return;
        }
        let Some(recall) = self.recall.take() else {
            return;
        };
        if recall.pos == 0 {
            self.app.input.restore(recall.draft);
            return;
        }
        let pos = recall.pos - 1;
        if let Some(text) = self.history_text(pos) {
            self.show_recalled(Recall {
                pos,
                draft: recall.draft,
                shown: text,
            });
        }
    }

    /// Ctrl+R: opens the search, or moves to the next older match.
    pub(super) fn search(&mut self) {
        let next = match &self.app.search {
            None => HistorySearch {
                original: self.app.input.text().to_string(),
                ..HistorySearch::default()
            },
            Some(search) => HistorySearch {
                skip: search.skip + 1,
                ..search.clone()
            },
        };
        self.update_search(next);
    }

    pub(super) fn search_type(&mut self, c: Option<char>) {
        let Some(search) = &self.app.search else {
            return;
        };
        let mut query = search.query.clone();
        match c {
            Some(c) => query.push(c),
            None => {
                query.pop();
            }
        }
        let next = HistorySearch {
            query,
            skip: 0,
            ..search.clone()
        };
        self.update_search(next);
    }

    /// Enter: keep the match (already in the input).
    pub(super) fn search_accept(&mut self) {
        self.app.search = None;
        self.recall = None;
    }

    /// Esc: the input as it was before the search.
    pub(super) fn search_cancel(&mut self) {
        if let Some(search) = self.app.search.take() {
            self.app.input.restore(search.original);
        }
    }

    /// Ctrl+G: ask the main loop to open the input in the editor.
    pub(super) fn external_editor(&mut self) {
        // `/editor` from a menu over a draft edits that draft.
        if let Some((_, draft)) = self.take_held() {
            self.app.input.restore(draft);
        }
        self.editor_request = Some(self.app.input.text().to_string());
    }

    /// The input to edit, once (the main loop suspends the screen and runs the editor).
    pub fn take_editor_request(&mut self) -> Option<String> {
        self.editor_request.take()
    }

    /// The editor's result: new text, `None` for a non-zero exit, or an error.
    pub fn editor_finished(&mut self, result: Result<Option<String>, String>) {
        if self.embedded_open() {
            return self.embedded_edited(result);
        }
        match result {
            Ok(Some(text)) => {
                self.app.input.restore(text);
                self.app.popup = crate::tui::state::Popup::default();
                self.recall = None;
            }
            Ok(None) => {
                self.app.flash =
                    Some("the editor exited with an error; the input is unchanged".to_string());
            }
            Err(reason) => self.app.flash = Some(reason),
        }
    }

    /// Ctrl+C with text in the message: clears it. ↑ brings a message back; a command line
    /// that covered a draft gives the draft back.
    pub(super) fn clear_input(&mut self) {
        let menu = self.app.menu_open();
        let text = self.app.input.take();
        if self.held.is_some() {
            self.drop_line();
        } else if !menu && !text.trim().is_empty() {
            self.remember(&text);
            self.app.flash = Some("Cleared. ↑ brings it back".to_string());
        }
        self.recall = None;
        self.reopen_popup();
    }

    /// Ctrl+S: stash the draft; on an empty input, put the last stash back.
    pub(super) fn stash_draft(&mut self) {
        if self.app.input.text().is_empty() {
            self.app.flash = Some(match self.stash.pop() {
                Some(text) => {
                    self.app.input.restore(text);
                    format!("restored the stashed draft ({} left)", self.stash.len())
                }
                None => "no stashed draft (Ctrl+S on a draft stashes it)".to_string(),
            });
        } else {
            let draft = self.app.input.take();
            self.stash.push(draft);
            self.app.flash =
                Some("draft stashed; Ctrl+S on an empty input brings it back".to_string());
        }
        self.app.stashed = self.stash.len();
        self.recall = None;
    }

    /// Ctrl+Z: the main loop suspends to the shell (Unix only).
    pub(super) fn request_suspend(&mut self) {
        if cfg!(unix) {
            self.suspend = true;
        } else {
            self.app.flash = Some("Ctrl+Z suspends only on Unix".to_string());
        }
    }

    /// Ctrl+L, once: the main loop clears and draws the whole screen.
    pub fn take_redraw(&mut self) -> bool {
        std::mem::take(&mut self.redraw)
    }

    /// Ctrl+Z, once: the main loop leaves the screen and stops the process.
    pub fn take_suspend(&mut self) -> bool {
        std::mem::take(&mut self.suspend)
    }

    /// Browsing goes on while the input still shows the recalled entry.
    fn browsing(&self) -> bool {
        self.recall
            .as_ref()
            .is_some_and(|r| r.shown == self.app.input.text())
    }

    fn history_text(&self, pos: usize) -> Option<String> {
        let thread = self.open.as_ref().map(|o| o.header.id.as_str());
        self.history
            .for_thread(thread)
            .get(pos)
            .map(|t| (*t).to_string())
    }

    fn show_recalled(&mut self, recall: Recall) {
        self.app.input.restore(recall.shown.clone());
        self.app.popup.closed = true;
        self.recall = Some(recall);
    }

    /// Finds the match for `search` and shows it in the input (the original when none).
    fn update_search(&mut self, mut search: HistorySearch) {
        let matches = self.history.search(&search.query);
        if !matches.is_empty() {
            search.skip = search.skip.min(matches.len() - 1);
        }
        search.found = matches.get(search.skip).map(|t| (*t).to_string());
        let shown = search
            .found
            .clone()
            .unwrap_or_else(|| search.original.clone());
        self.app.input.restore(shown);
        self.app.search = Some(search);
    }
}
