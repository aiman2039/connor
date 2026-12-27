//! The One-by-One review queue of an agent thread (#353).
//!
//! A queue holds the items a user answers one at a time; a submit saves the answers as
//! spec lines. An item is `Open`, `Drafted` (an answer is staged) or `Locked` (the answer
//! was submitted); an answer is never empty, so a locked item always has one. The queue
//! file of a thread is `.connor-state/queues/<thread id>.json`; see [`QueueStore`].

mod flow;
mod store;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub use flow::{
    AskQueueItemsInput, AskQueueSubitemsInput, BlockedTarget, QueueFlow, QueuePlace, SubmitOutcome,
    SubmitQueueInput,
};
pub use store::{QueueCount, QueueStore, QueueStoreError};

impl From<QueueStoreError> for crate::error::BackendError {
    fn from(err: QueueStoreError) -> Self {
        Self::Provider {
            reason: err.to_string(),
        }
    }
}

/// A staged or submitted answer: trimmed and never empty.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Answer(String);

impl Answer {
    /// The answer for `text`; `None` when it is blank.
    #[must_use]
    pub fn new(text: &str) -> Option<Self> {
        let text = text.trim();
        (!text.is_empty()).then(|| Self(text.to_string()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Answer {
    type Error = String;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        Self::new(&text).ok_or_else(|| "an answer cannot be empty".to_string())
    }
}

impl From<Answer> for String {
    fn from(answer: Answer) -> Self {
        answer.0
    }
}

/// Where a review item is.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ItemState {
    Open,
    /// An answer is staged. `revised`: it was changed or noted after the first answer.
    Drafted {
        answer: Answer,
        revised: bool,
    },
    /// The answer was submitted; edits are refused until the item is reopened.
    Locked {
        answer: Answer,
    },
}

impl ItemState {
    /// The staged or submitted answer.
    #[must_use]
    pub fn answer(&self) -> Option<&str> {
        match self {
            Self::Open => None,
            Self::Drafted { answer, .. } | Self::Locked { answer } => Some(answer.as_str()),
        }
    }

    #[must_use]
    pub fn is_locked(&self) -> bool {
        matches!(self, Self::Locked { .. })
    }

    /// `unanswered`, `answered`, `edited` or `locked`, for one-line renderings.
    #[must_use]
    pub fn label(&self) -> &'static str {
        match self {
            Self::Open => "unanswered",
            Self::Drafted { revised: false, .. } => "answered",
            Self::Drafted { revised: true, .. } => "edited",
            Self::Locked { .. } => "locked",
        }
    }
}

/// One decision for the user.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewItem {
    pub id: String,
    pub title: String,
    pub prompt: String,
    pub options: Vec<String>,
    pub state: ItemState,
    #[serde(default)]
    pub comments: Vec<String>,
    #[serde(default)]
    pub expanded_detail: Option<String>,
    #[serde(default)]
    pub target_files: Vec<String>,
}

impl ReviewItem {
    /// True when no answer is staged and the user left no note.
    #[must_use]
    pub fn is_untouched(&self) -> bool {
        self.state == ItemState::Open && self.comments.is_empty()
    }
}

/// What can be refused on a queue.
#[derive(Debug, thiserror::Error)]
pub enum QueueError {
    #[error("no review item `{id}` in this queue")]
    NoItem { id: String },
    #[error("`{title}` is locked (submitted); reopen it to change it")]
    ItemLocked { title: String },
}

/// A change to one item; absent fields stay as they are.
pub struct StageInput {
    pub item_id: String,
    /// The new answer; blank clears it.
    pub answer: Option<String>,
    pub comment: Option<String>,
}

/// Items the model proposed, and its one-line reply.
#[derive(Clone, Debug, Default)]
pub struct ProposedItems {
    pub reply: String,
    pub items: Vec<ReviewItem>,
}

/// The review queue of one agent thread. `active` is always inside `items`, or 0.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewQueue {
    items: Vec<ReviewItem>,
    #[serde(default)]
    active: usize,
    /// The model's last one-line reply about the items.
    #[serde(default)]
    last_reply: Option<String>,
}

impl ReviewQueue {
    /// A queue with `items`; `active` is kept inside them.
    #[must_use]
    pub fn restored(items: Vec<ReviewItem>, active: usize) -> Self {
        let mut queue = Self {
            items,
            active,
            last_reply: None,
        };
        queue.keep_active_inside();
        queue
    }

    #[must_use]
    pub fn items(&self) -> &[ReviewItem] {
        &self.items
    }

    /// The selected item's index; 0 for an empty queue.
    #[must_use]
    pub fn active(&self) -> usize {
        self.active.min(self.items.len().saturating_sub(1))
    }

    #[must_use]
    pub fn last_reply(&self) -> Option<&str> {
        self.last_reply.as_deref()
    }

    /// Selects item `index`; `false` (no change) when there is no such item.
    pub fn select(&mut self, index: usize) -> bool {
        let inside = index < self.items.len();
        if inside {
            self.active = index;
        }
        inside
    }

    /// Adds proposed items and selects the first new one. Returns how many it added.
    pub fn add_items(&mut self, proposed: ProposedItems) -> usize {
        let ProposedItems { reply, items } = proposed;
        let first_new = self.items.len();
        let added = items.len();
        self.items.extend(items);
        self.active = first_new;
        self.last_reply = Some(reply).filter(|r| !r.trim().is_empty());
        self.keep_active_inside();
        added
    }

    /// Stages an answer and/or a note. A locked item refuses both.
    pub fn stage(&mut self, input: StageInput) -> Result<(), QueueError> {
        let StageInput {
            item_id,
            answer,
            comment,
        } = input;
        let item = self.item_mut(&item_id)?;
        if item.state.is_locked() {
            return Err(QueueError::ItemLocked {
                title: item.title.clone(),
            });
        }
        if let Some(text) = answer {
            item.state = match (Answer::new(&text), item.state.answer().is_some()) {
                (Some(answer), had_answer) => ItemState::Drafted {
                    answer,
                    revised: had_answer,
                },
                (None, _) => ItemState::Open,
            };
        }
        if let Some(text) = comment.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            item.comments.push(text.to_string());
            if let ItemState::Drafted { revised, .. } = &mut item.state {
                *revised = true;
            }
        }
        Ok(())
    }

    /// A locked item becomes a drafted one, so its answer can change. Others stay.
    pub fn reopen(&mut self, item_id: &str) -> Result<(), QueueError> {
        let item = self.item_mut(item_id)?;
        if let ItemState::Locked { answer } = item.state.clone() {
            item.state = ItemState::Drafted {
                answer,
                revised: true,
            };
        }
        Ok(())
    }

    /// Replaces `item_id` with `subitems`; `false` when there are none or the item is
    /// gone. A locked item refuses.
    pub fn replace_with_subitems(
        &mut self,
        item_id: &str,
        subitems: Vec<ReviewItem>,
    ) -> Result<bool, QueueError> {
        let Some(pos) = self.position(item_id) else {
            return Ok(false);
        };
        self.refuse_locked(pos)?;
        if subitems.is_empty() {
            return Ok(false);
        }
        self.items.splice(pos..=pos, subitems);
        self.active = pos;
        Ok(true)
    }

    /// Splits an item without the model: Part A stays in place, Part B follows it.
    /// `false` when the item is gone; a locked item refuses.
    pub fn split_in_place(
        &mut self,
        item_id: &str,
        question: Option<&str>,
    ) -> Result<bool, QueueError> {
        let Some(pos) = self.position(item_id) else {
            return Ok(false);
        };
        self.refuse_locked(pos)?;
        let focus = question
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .unwrap_or("Clarify edge cases and concrete interface before locking.");
        let current = self.items[pos].clone();
        self.items[pos].expanded_detail = Some(format!(
            "Expanded (stateless side-call, not submitted to main thread): {focus}"
        ));
        self.items[pos].title = format!("{} (Part A: Core)", current.title);
        self.items.insert(
            pos + 1,
            ReviewItem {
                id: Uuid::new_v4().to_string(),
                title: format!("{} (Part B: Follow-up)", current.title),
                prompt: format!("Bisected from '{}': {focus}", current.title),
                options: vec![
                    "Approve default".to_string(),
                    "Keep minimal for MVP".to_string(),
                    "Defer to next iteration".to_string(),
                ],
                state: ItemState::Open,
                comments: Vec::new(),
                expanded_detail: None,
                target_files: current.target_files,
            },
        );
        self.active = pos;
        Ok(true)
    }

    /// `(title, answer, comments)` of every item with a staged or submitted answer.
    pub fn answered(&self) -> impl Iterator<Item = (&ReviewItem, &str)> {
        self.items
            .iter()
            .filter_map(|item| item.state.answer().map(|answer| (item, answer)))
    }

    /// Locks every item with a staged answer. Open items stay open.
    pub fn lock_answered(&mut self) {
        for item in &mut self.items {
            if let ItemState::Drafted { answer, .. } = &item.state {
                let answer = answer.clone();
                item.state = ItemState::Locked { answer };
            }
        }
    }

    fn item_mut(&mut self, id: &str) -> Result<&mut ReviewItem, QueueError> {
        self.items
            .iter_mut()
            .find(|item| item.id == id)
            .ok_or_else(|| QueueError::NoItem { id: id.to_string() })
    }

    fn position(&self, id: &str) -> Option<usize> {
        self.items.iter().position(|item| item.id == id)
    }

    fn refuse_locked(&self, pos: usize) -> Result<(), QueueError> {
        let item = &self.items[pos];
        if item.state.is_locked() {
            return Err(QueueError::ItemLocked {
                title: item.title.clone(),
            });
        }
        Ok(())
    }

    fn keep_active_inside(&mut self) {
        self.active = self.active();
    }
}

/// The folder as lists show it: `.` is the repo root.
#[must_use]
pub fn display_scope(folder: &str) -> &str {
    if folder == "." { "repo root" } else { folder }
}

#[cfg(test)]
mod tests;
