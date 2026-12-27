#![allow(clippy::unwrap_used, reason = "test assertions may panic")]
//! The CLI's integration tests, as one test binary: each file in `tests/it/cases/` is a
//! module here. A file placed directly in `tests/` would be its own binary and link the
//! crate again.

/// Runs of `connor` that must not touch the user's `~/.connor`.
mod home {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use connor_backend::scope::TestRepo;

    pub trait TestHome {
        /// The home folder of the test repo `repo`, with the Rust toolchain of the real one.
        fn test_home(&mut self, repo: &Path) -> &mut Self;
    }

    impl TestHome for Command {
        fn test_home(&mut self, repo: &Path) -> &mut Self {
            let real = std::env::var_os("HOME").map(PathBuf::from).unwrap();
            for (name, folder) in [("RUSTUP_HOME", ".rustup"), ("CARGO_HOME", ".cargo")] {
                if std::env::var_os(name).is_none() {
                    self.env(name, real.join(folder));
                }
            }
            let home = TestRepo::home_of(repo).unwrap();
            std::fs::create_dir_all(&home).unwrap();
            self.env("HOME", home)
        }
    }
}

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
