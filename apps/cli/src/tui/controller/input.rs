//! The input's extras: the message queue, ↑ ↓ history, Ctrl+R search, and Ctrl+G
//! (`$EDITOR`).

use super::Controller;
use crate::tui::history::{HistorySearch, Recall};
use crate::tui::queue::{QueueStep, RunOutcome};

impl Controller {
    /// Adds what the user sent (a message or a command) to the history of the open thread.
    pub(super) fn remember(&mut self, text: &str) {
        let thread = self.open.as_ref().map(|o| o.header.id.clone());
        self.history.push(thread.as_deref(), text);
        self.recall = None;
    }

    /// Enter during a run: the message waits for the run to end.
    pub(super) fn queue_message(&mut self, text: &str) {
        self.app.queue.push(text);
        let count = self.app.queue.count();
        let what = if count == 1 {
            "queued".to_string()
        } else {
            format!("added to the queued message ({count} messages, sent as one)")
        };
        self.app.flash = Some(format!(
            "{what}; it is sent when the run ends · /queue shows it · /queue clear drops it"
        ));
    }

    /// After a run: send the queued message, keep it (paused), or give it back.
    pub(super) fn after_run(&mut self, outcome: RunOutcome) {
        match self.app.queue.after_run(outcome) {
            QueueStep::Wait => {}
            QueueStep::Send(text) => {
                if let Err(reason) = self.send(text) {
                    self.app.transcript.notice(reason);
                }
            }
            QueueStep::Restore(text) => self.restore_queued(text),
        }
    }

    /// A queued message that will not be sent goes back to the front of the input.
    pub(super) fn restore_queued(&mut self, text: String) {
        let typed = self.app.input.take();
        let merged = if typed.is_empty() {
            text
        } else {
            format!("{text}\n{typed}")
        };
        self.app.input.restore(merged);
        self.app
            .transcript
            .notice("the queued message was not sent; it is back in the input".to_string());
    }

    /// `/queue`: show the queued message; `/queue clear`: drop it.
    pub(super) fn queue_command(&mut self, arg: Option<&str>) -> Result<(), String> {
        match arg.map(str::trim) {
            None | Some("") => {
                let line = match self.app.queue.text() {
                    Some(text) => format!(
                        "queued ({} message(s), sent when the run ends):\n{text}",
                        self.app.queue.count()
                    ),
                    None => "nothing is queued".to_string(),
                };
                self.app.transcript.notice(line);
                Ok(())
            }
            Some("clear") => {
                self.app.flash = Some(match self.app.queue.clear() {
                    Some(_) => "dropped the queued message".to_string(),
                    None => "nothing is queued".to_string(),
                });
                Ok(())
            }
            Some(other) => Err(format!("`/queue {other}`: usage: /queue [clear]")),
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
        self.editor_request = Some(self.app.input.text().to_string());
    }

    /// The input to edit, once (the main loop suspends the screen and runs the editor).
    pub fn take_editor_request(&mut self) -> Option<String> {
        self.editor_request.take()
    }

    /// The editor's result: new text, `None` for a non-zero exit, or an error.
    pub fn editor_finished(&mut self, result: Result<Option<String>, String>) {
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

    /// Esc on an empty input: the second one in a row opens the rewind picker.
    pub(super) fn escape_empty(&mut self, armed: bool) -> Result<(), String> {
        if armed {
            return self.show_rewind();
        }
        if self.open.is_some() {
            self.esc_armed = true;
            self.app.flash = Some("Esc again: rewind to an earlier reply".to_string());
        }
        Ok(())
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
