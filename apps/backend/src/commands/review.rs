//! Review group (#263 P2): `/review` and `/bisect`.
//!
//! Both call a model, so neither runs during a run.

use super::{ArgKind, ArgSpec, CommandGroup, CommandSpec};

pub(super) const COMMANDS: &[CommandSpec] = &[
    CommandSpec::new(
        "review",
        CommandGroup::Review,
        "Review this thread's changes with the model and `connor check`",
    )
    .args(&[ArgSpec::optional("base", ArgKind::Text)])
    .details(
        "Diffs the thread's worktree against the commit it started from (or the thread's checkout against the git rev `base`; a thread in the main tree needs one, e.g. `/review HEAD`; so does a review without a thread, which reads the main checkout with the model of the next thread), runs `connor check` (all stages) for the components the diff touches, and asks the thread's model for findings: file, line, severity, title, detail, suggestion. Large files are skipped and listed. Enter on a finding shows its code; \"Send these findings to Connor\" adds the findings as a `[context]` note, so your next message can say \"fix these\".",
    )
    .needs_thread_but(&["*"]),
    CommandSpec::new(
        "bisect",
        CommandGroup::Review,
        "Open this thread's One-by-One review queue",
    )
    .args(&[ArgSpec::optional("request", ArgKind::Text)])
    .details(
        "Opens this thread's review queue (a window in the terminal). When the queue is empty, or with a request, the model adds review items for the request (default: the thread's goal). Answer items one by one, split (bisect) an unclear item into smaller ones, then submit the batch: answers are saved as `unverified` statements in the scope's `.connor.md` and added to the thread as a `[context]` note. Enter on an item asks for its answer or splits it, the last row submits, `/bisect answer <n> <text>` gives a free answer, `/bisect reopen <n>` makes a submitted item editable.",
    )
    .needs_thread(),
];
