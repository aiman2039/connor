#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::print_stdout,
        clippy::print_stderr,
        reason = "test assertions and fixtures may panic or print"
    )
)]
//! Connor scoped agent harness backend library.

pub mod acp;
pub mod agent;
pub mod api;
pub mod bisect;
pub mod check;
pub mod commands;
pub mod config;
pub mod error;
pub mod explore;
pub mod feedback;
pub mod fix;
pub mod graph;
pub mod init;
pub mod llm;
pub mod process;
pub mod queue;
pub mod review;
pub mod routes;
pub mod runtime;
pub mod scip;
pub mod scope;
pub mod spec;
pub mod text;
