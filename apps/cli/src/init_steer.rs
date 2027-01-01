//! What the user wants from a run while it goes on: what to skip, what comes first, notes
//! for the model, and contracts that are already written.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use connor_backend::llm::ModelClient;

use crate::auto::{Ask, Draft};
use crate::init_run::RunProgress;

/// Why a component has no result.
pub(crate) const SKIPPED: &str = "You skipped it.";

#[derive(Default)]
struct Wishes {
    skipped: BTreeSet<String>,
    first: BTreeSet<String>,
    notes: BTreeMap<String, String>,
    /// To review again, or to drop when it is also skipped.
    again: BTreeSet<String>,
    /// The text written during the run, by component.
    applied: BTreeMap<String, String>,
    /// The user decides nothing more.
    finish: bool,
    model: Option<(Arc<ModelClient>, String)>,
}

/// The default has no user: nothing waits and nothing changes.
#[derive(Default)]
pub(crate) struct Steer {
    /// The component of each source range, by the label of the range.
    pub(crate) ranges: HashMap<String, String>,
    user: bool,
    wishes: Mutex<Wishes>,
    changed: Condvar,
}

impl Steer {
    /// For a run that a user watches.
    pub(crate) fn of_user(ranges: HashMap<String, String>) -> Self {
        Self {
            ranges,
            user: true,
            ..Self::default()
        }
    }

    fn wishes(&self) -> MutexGuard<'_, Wishes> {
        self.wishes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, change: impl FnOnce(&mut Wishes)) {
        change(&mut self.wishes());
        self.changed.notify_all();
    }

    // ----- what the user does -----

    pub(crate) fn skip(&self, folder: &str) {
        self.change(|w| {
            w.skipped.insert(folder.to_string());
            w.again.insert(folder.to_string());
        });
    }

    pub(crate) fn first(&self, folder: &str) {
        self.change(|w| {
            w.first.insert(folder.to_string());
        });
    }

    pub(crate) fn add_note(&self, folder: &str, note: &str) {
        self.change(|w| {
            w.notes.insert(folder.to_string(), note.to_string());
        });
    }

    pub(crate) fn again(&self, folder: &str) {
        self.change(|w| {
            w.again.insert(folder.to_string());
        });
    }

    pub(crate) fn applied(&self, folder: &str, text: &str) {
        self.change(|w| {
            w.applied.insert(folder.to_string(), text.to_string());
        });
    }

    pub(crate) fn finish(&self) {
        self.change(|w| w.finish = true);
    }

    pub(crate) fn use_model(&self, client: Arc<ModelClient>, model: String) {
        self.change(|w| w.model = Some((client, model)));
    }

    // ----- what the run asks -----

    /// The components that a request is about.
    pub(crate) fn folders(&self, ask: &Ask) -> Vec<String> {
        if self.user {
            RunProgress::folders(ask, &self.ranges)
        } else {
            Vec::new()
        }
    }

    pub(crate) fn is_skipped(&self, folder: &str) -> bool {
        self.wishes().skipped.contains(folder)
    }

    /// True when nobody wants the answer of a request about `folders`.
    pub(crate) fn refuses(&self, folders: &[String]) -> bool {
        let wishes = self.wishes();
        !folders.is_empty() && folders.iter().all(|f| wishes.skipped.contains(f))
    }

    pub(crate) fn is_first<'a>(&self, folders: impl IntoIterator<Item = &'a str>) -> bool {
        let wishes = self.wishes();
        folders.into_iter().any(|f| wishes.first.contains(f))
    }

    pub(crate) fn note(&self, folder: &str) -> Option<String> {
        self.wishes().notes.get(folder).cloned()
    }

    /// The model the user changed to, once.
    pub(crate) fn new_model(&self) -> Option<(Arc<ModelClient>, String)> {
        self.wishes().model.take()
    }

    /// The text of a contract before the run, or the one that the user applied since.
    pub(crate) fn before(&self, folder: &str, draft: &Draft) -> Option<String> {
        let applied = self.wishes().applied.get(folder).cloned();
        applied.or_else(|| draft.before(&Draft::spec_path(folder)))
    }

    /// The components of `done` that the user wants again or not at all.
    pub(crate) fn take_again(&self, done: &BTreeSet<String>) -> BTreeSet<String> {
        let mut wishes = self.wishes();
        let (now, later) = std::mem::take(&mut wishes.again)
            .into_iter()
            .partition(|folder| done.contains(folder));
        wishes.again = later;
        now
    }

    /// Waits for the user; `false` when they decide nothing more.
    pub(crate) fn wait(&self, done: &BTreeSet<String>) -> bool {
        let wishes = self
            .changed
            .wait_while(self.wishes(), |w| !w.finish && w.again.is_disjoint(done))
            .unwrap_or_else(PoisonError::into_inner);
        !wishes.finish
    }

    pub(crate) fn has_user(&self) -> bool {
        self.user
    }

    /// Takes what the user skipped out of the draft, and what is written already. Returns
    /// the skipped components.
    pub(crate) fn settle(&self, draft: &mut Draft) -> BTreeSet<String> {
        let wishes = self.wishes();
        for folder in &wishes.skipped {
            draft.forget(&Draft::spec_path(folder));
        }
        for (folder, text) in &wishes.applied {
            draft.rebase(&Draft::spec_path(folder), text);
        }
        wishes.skipped.clone()
    }
}
