//! A lead and its workers in the thread list: one line per worker, one total per lead.
//!
//! - `activity`: what a worker does now, from the events of its run. In memory only.
//! - `worker`: the rows, and how they share the width.

pub mod activity;
pub mod worker;

#[cfg(test)]
mod tests;
