//! One git worktree and branch per agent thread: making, diffing and removing it
//! (`worktree`), applying it to the main checkout (`apply`), its scripts (`copy`,
//! `scripts.setup`, `scripts.archive`, `scripts.run`) and port blocks. The scripts come from
//! the main checkout's root `.connor.jsonc` and its `.connor/settings.local.jsonc`.

pub(in crate::agent) mod actions;
pub(in crate::agent) mod apply;
pub(in crate::agent) mod checkouts;
mod local;
pub(in crate::agent) mod ports;
pub(in crate::agent) mod scripts;
pub(in crate::agent) mod worktree;
