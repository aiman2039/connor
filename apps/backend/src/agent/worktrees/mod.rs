//! Thread worktree scripts (`copy`, `scripts.setup`, `scripts.archive`, `scripts.run`) and
//! port blocks. The scripts come from the main checkout's root `.connor.jsonc` and its
//! `.connor/settings.local.jsonc`.

pub(in crate::agent) mod actions;
mod local;
pub(in crate::agent) mod ports;
pub(in crate::agent) mod scripts;
