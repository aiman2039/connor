//! The backend's integration tests, as one test binary: each file in `tests/it/cases/` is a
//! module here. A file placed directly in `tests/` would be its own binary and link the
//! crate again.

/// The wrapper keeps the test modules' names apart from the crate's own modules: the
/// code index names a test target's items after the package, so a top-level `mod acp`
/// here would be read as the crate's `acp`.
mod cases {
    mod acp;
    mod acp_client;
    #[allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        reason = "test assertions and fixtures may panic"
    )]
    mod fake_acp;
    mod replay;
}
