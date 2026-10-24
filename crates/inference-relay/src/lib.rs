#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::print_stdout,
        clippy::print_stderr,
        reason = "test fixtures, assertions, and debug output may panic/print"
    )
)]
//! One approved HTTP send. No database, no account pick, no retry.
//!
//! # Dependency law
//!
//! - `research-core`: pure IDs and admission. No `tokio`, `sqlx`, `axum`, or `reqwest`.
//! - `credentials`: provider tokens only. Depends on `research-core`. Not on `research-store` or `inference-relay`.
//! - `research-store`: `sqlx` and object bytes. Depends on `research-core`. Not on `credentials` or `inference-relay`.
//! - `inference-relay`: one approved HTTP send. No database, no account pick, no retry. Not on `research-store`, `credentials`, or `sqlx`.
//! - `research-db`: pool and migrations. No queries, no dependency on the backend or domain storage crates.
//! - `ai-research-backend`: routes and one orchestrator. The only crate that depends on all five.

mod retry_after;
mod send;

pub use retry_after::parse_retry_after;
pub use send::{
    ByteSink, PendingRelay, RelayError, RelayMeta, RelayRequest, send_once, start_relay,
};

#[cfg(test)]
#[path = "tests/retry_after_test.rs"]
mod retry_after_test;

#[cfg(test)]
#[path = "tests/pi_stream_test.rs"]
mod pi_stream_test;
