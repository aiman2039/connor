//! The CLI's integration tests, as one test binary: each file in `tests/it/cases/` is a
//! module here. A file placed directly in `tests/` would be its own binary and link the
//! crate again.

/// The wrapper keeps the test modules' names apart from the crate's own modules: the
/// code index names a test target's items after the package, so a top-level `mod acp`
/// here would be read as the crate's `acp`.
mod cases {
    mod acp;
    mod chat;
    mod cli;
    mod config;
    mod doctor;
    mod init_auto;
    #[cfg(unix)]
    mod rust_src;
    mod semver;
    #[cfg(unix)]
    mod tui_signals;
}
