//! The standard library sources of the repo's Rust toolchain (the `rust-src` component,
//! #895). Without them rust-analyzer still writes an index, but no call or type of `std`
//! resolves in it: effect rules would pass on code they forbid, and the API baseline
//! would report changes nobody made. So Connor builds no Rust index without them.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::MissingFix;
use super::cache::IndexError;
use super::no_build::NoBuild;
use crate::process::{MAX_STREAM_BYTES, ProcessHelpers, ProcessRequest};

/// `rustc` can wait for rustup to install the toolchain the repo names.
const RUSTC_TIMEOUT: Duration = Duration::from_mins(5);
/// Where a sysroot keeps the sources; `rust_crates.rs` gives rust-analyzer this folder.
const LIBRARY: &str = "lib/rustlib/src/rust/library";

/// What the toolchain of a repo has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RustSources {
    Found,
    /// The toolchain runs, but this folder has no `std`.
    Missing(PathBuf),
    /// `rustc` does not run, so there is no sysroot to look in; the reason.
    NoToolchain(String),
}

impl RustSources {
    /// The sources of the toolchain `rustc` runs in the trusted repo `workspace_root`.
    pub(super) fn of(workspace_root: &Path) -> Self {
        Self::with_rustc("rustc", workspace_root, &NoBuild::env())
    }

    /// [`Self::of`] that never makes rustup install a toolchain (`connor doctor`).
    pub(super) fn lookup(workspace_root: &Path) -> Self {
        let mut env = NoBuild::env();
        env.push(("RUSTUP_AUTO_INSTALL".to_string(), "0".to_string()));
        Self::with_rustc("rustc", workspace_root, &env)
    }

    fn with_rustc(rustc: &str, cwd: &Path, env: &[(String, String)]) -> Self {
        match Self::sysroot(rustc, cwd, env) {
            Ok(sysroot) => {
                let library = sysroot.join(LIBRARY);
                if library.join("std/src/lib.rs").is_file() {
                    Self::Found
                } else {
                    Self::Missing(library)
                }
            }
            Err(reason) => Self::NoToolchain(reason),
        }
    }

    fn sysroot(rustc: &str, cwd: &Path, env: &[(String, String)]) -> Result<PathBuf, String> {
        let argv = [rustc, "--print", "sysroot"].map(String::from);
        let output = ProcessHelpers::run_blocking(ProcessRequest {
            argv: &argv,
            cwd,
            stdin: None,
            env,
            timeout: RUSTC_TIMEOUT,
            max_stream_bytes: MAX_STREAM_BYTES,
        })
        .map_err(|err| err.to_string())?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let first = stderr.lines().find(|line| !line.trim().is_empty());
            return Err(first.unwrap_or("failed").trim().to_string());
        }
        let sysroot = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Ok(PathBuf::from(sysroot))
    }

    /// Part of the Rust index key: an index made with the sources is never used without
    /// them, nor the other way round.
    pub(super) fn key_tag(&self) -> &'static str {
        match self {
            Self::Found => "std-src-v1",
            Self::Missing(_) | Self::NoToolchain(_) => "no-std-src",
        }
    }

    /// `Err` with the fix when the Rust code cannot be indexed correctly.
    pub(super) fn require(&self) -> Result<(), IndexError> {
        match self {
            Self::Found => Ok(()),
            Self::Missing(library) => Err(IndexError::missing(
                format!(
                    "the Rust toolchain has no rust-src (no `std` sources in {}), so `std` does not resolve",
                    library.display()
                ),
                MissingFix {
                    install: vec!["rustup component add rust-src".to_string()],
                    hint: Some(
                        "run it in the repo; without rustup, install your distribution's rust-src package"
                            .to_string(),
                    ),
                    ..MissingFix::default()
                },
            )),
            Self::NoToolchain(reason) => Err(IndexError::missing(
                format!("no Rust toolchain runs here (rustc: {reason}), so `std` does not resolve"),
                MissingFix {
                    install: vec![
                        "rustup toolchain install".to_string(),
                        "install Rust from https://rustup.rs".to_string(),
                    ],
                    ..MissingFix::default()
                },
            )),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::scope::TestRepo;

    /// A `rustc` that runs `body`.
    fn rustc(dir: &Path, body: &str) -> String {
        let path = dir.join("rustc");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.display().to_string()
    }

    #[test]
    fn a_toolchain_without_std_sources_is_missing_and_has_its_own_key() {
        let dir = TestRepo::new("rust-sources");
        let sysroot = dir.join("sysroot");
        let program = rustc(&dir, &format!("echo '{}'", sysroot.display()));
        let state = || RustSources::with_rustc(&program, &dir, &[]);

        let without = state();
        assert_eq!(without, RustSources::Missing(sysroot.join(LIBRARY)));
        let err = without.require().unwrap_err();
        assert!(err.reason.contains("no rust-src"), "{err}");
        let fix = err.missing.unwrap();
        assert_eq!(fix.install, ["rustup component add rust-src"]);
        assert!(!fix.fetchable && !fix.skipped);

        let std = sysroot.join(LIBRARY).join("std/src");
        std::fs::create_dir_all(&std).unwrap();
        std::fs::write(std.join("lib.rs"), "").unwrap();
        let with = state();
        assert_eq!(with, RustSources::Found);
        assert!(with.require().is_ok());
        assert_ne!(with.key_tag(), without.key_tag());
    }

    #[test]
    fn a_toolchain_that_does_not_run_is_missing_with_its_reason() {
        let dir = TestRepo::new("rust-sources-none");
        let program = rustc(
            &dir,
            "echo \"error: toolchain 'x' is not installed\" >&2; exit 1",
        );
        let state = RustSources::with_rustc(&program, &dir, &[]);
        let err = state.require().unwrap_err();
        assert!(
            err.reason.contains("toolchain 'x' is not installed"),
            "{err}"
        );
        assert!(err.missing.is_some());
        let gone = dir.join("gone").display().to_string();
        assert!(matches!(
            RustSources::with_rustc(&gone, &dir, &[]),
            RustSources::NoToolchain(_)
        ));
    }
}
