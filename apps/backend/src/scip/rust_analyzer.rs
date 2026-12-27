//! The `rust-analyzer` Connor runs (#794): the one on `PATH` when it works for the repo
//! (a rustup proxy without the component does not), else the pinned standalone release
//! in `~/.connor/tools/rust-analyzer/<version>/`, so users of the prebuilt `connor` need
//! no rustup component. Fetching it needs the same yes as `scip-typescript`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::cache::IndexError;
use super::tools::{Bundled, IndexLanguage, IndexSkip, ScipTools};
use crate::process::{MAX_STREAM_BYTES, ProcessHelpers, ProcessRequest};
use crate::scope::RepoTrust;
use crate::tools::{ArchiveKind, PinnedTool, ToolAsset};

/// `--version` can wait for rustup to resolve the repo's toolchain.
const VERSION_TIMEOUT: Duration = Duration::from_mins(1);

/// The pinned upstream release (`scripts/tool-pins.sh` updates it).
pub const RUST_ANALYZER: PinnedTool = PinnedTool {
    name: "rust-analyzer",
    version: "2026-10-26",
    assets: &[
        ToolAsset {
            target: "macos-aarch64",
            url: "https://github.com/rust-lang/rust-analyzer/releases/download/2026-10-26/rust-analyzer-aarch64-apple-darwin.gz",
            sha256: "8fb90cb58f5910d8d8b24ac1a93cca49f053365cbf0eb3c682144ad0a0027dcf",
            kind: ArchiveKind::Gz,
            bin: "rust-analyzer",
        },
        ToolAsset {
            target: "macos-x86_64",
            url: "https://github.com/rust-lang/rust-analyzer/releases/download/2026-10-26/rust-analyzer-x86_64-apple-darwin.gz",
            sha256: "b3e4904877bcf7013a4a342c449cff1bf0ea0b91d5a1a30ac8df3d32142519c0",
            kind: ArchiveKind::Gz,
            bin: "rust-analyzer",
        },
        ToolAsset {
            target: "linux-x86_64",
            url: "https://github.com/rust-lang/rust-analyzer/releases/download/2026-10-26/rust-analyzer-x86_64-unknown-linux-gnu.gz",
            sha256: "4c83773525f93b636ed79761389568b4d2a89c05fa7ecc440245032d49ad80ce",
            kind: ArchiveKind::Gz,
            bin: "rust-analyzer",
        },
        ToolAsset {
            target: "linux-aarch64",
            url: "https://github.com/rust-lang/rust-analyzer/releases/download/2026-10-26/rust-analyzer-aarch64-unknown-linux-gnu.gz",
            sha256: "1b225c4c9ae329ca96e8a75a5bbcb5562a7f1d25c57c8b55d3e02299a3dbe836",
            kind: ArchiveKind::Gz,
            bin: "rust-analyzer",
        },
        ToolAsset {
            target: "windows-x86_64",
            url: "https://github.com/rust-lang/rust-analyzer/releases/download/2026-10-26/rust-analyzer-x86_64-pc-windows-msvc.zip",
            sha256: "13549dd0c380647685c82c87b8d80904f81bc4de92a82c099b6083c5b9aa1ca1",
            kind: ArchiveKind::Zip,
            bin: "rust-analyzer.exe",
        },
    ],
};

/// A `rust-analyzer` that runs, and its `--version` line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RustAnalyzerProgram {
    pub path: PathBuf,
    pub version: String,
}

pub struct RustAnalyzer;

impl RustAnalyzer {
    /// Lookup only, nothing runs (`connor doctor`): `PATH`, then the fetched copy.
    pub fn lookup() -> Option<PathBuf> {
        Bundled::program(&RUST_ANALYZER)
            .or_else(|| which::which("rust-analyzer").ok())
            .or_else(|| ScipTools::global()?.store().installed(&RUST_ANALYZER))
    }

    /// The program that indexes the trusted repo `workspace_root`: the `PATH` copy when
    /// its `--version` succeeds there (the repo's toolchain), else the fetched copy,
    /// fetched now when the policy says so. Never fetches for an untrusted repo.
    pub(super) fn program(workspace_root: &Path) -> Result<RustAnalyzerProgram, IndexError> {
        if !RepoTrust::is_trusted(workspace_root) {
            return Err(IndexError::failed(RepoTrust::refusal(workspace_root)));
        }
        // The bundled copy first: what this connor was released with.
        let first = Bundled::program(&RUST_ANALYZER).or_else(|| which::which("rust-analyzer").ok());
        Self::choose(workspace_root, first, || {
            ScipTools::global().and_then(|tools| tools.pinned(&RUST_ANALYZER))
        })
    }

    /// The `PATH` copy when it runs in `workspace_root`, else `pinned()`.
    fn choose(
        workspace_root: &Path,
        on_path: Option<PathBuf>,
        pinned: impl FnOnce() -> Option<PathBuf>,
    ) -> Result<RustAnalyzerProgram, IndexError> {
        let mut detail = None;
        if let Some(path) = on_path {
            match Self::version(&path, workspace_root) {
                Ok(version) => return Ok(RustAnalyzerProgram { path, version }),
                Err(err) => detail = Some(err),
            }
        }
        let fetched = pinned().ok_or_else(|| IndexError::no_rust_analyzer(detail.as_deref()))?;
        let version = Self::version(&fetched, workspace_root)
            .map_err(|err| IndexError::failed(format!("{}: {err}", fetched.display())))?;
        Ok(RustAnalyzerProgram {
            path: fetched,
            version,
        })
    }

    /// True when `connor check` in the trusted repo `workspace_root` would find no
    /// `rust-analyzer` that runs and the pinned copy is not fetched yet: the terminal
    /// offer asks then. Runs `--version` in the repo.
    pub fn needs_fetch(workspace_root: &Path) -> bool {
        if !workspace_root.join("Cargo.toml").is_file()
            || !RepoTrust::is_trusted(workspace_root)
            || IndexSkip::skips_language(IndexLanguage::Rust)
            || RUST_ANALYZER.asset().is_none()
        {
            return false;
        }
        let installed = Bundled::program(&RUST_ANALYZER).is_some()
            || ScipTools::global()
                .and_then(|tools| tools.store().installed(&RUST_ANALYZER))
                .is_some();
        let on_path = which::which("rust-analyzer")
            .is_ok_and(|path| Self::version(&path, workspace_root).is_ok());
        !installed && !on_path
    }

    /// `<program> --version` in `cwd` (a rustup proxy runs the toolchain `cwd` names).
    fn version(program: &Path, cwd: &Path) -> Result<String, String> {
        let argv = [
            program.to_string_lossy().to_string(),
            "--version".to_string(),
        ];
        let output = ProcessHelpers::run_blocking(ProcessRequest {
            argv: &argv,
            cwd,
            stdin: None,
            env: &[],
            timeout: VERSION_TIMEOUT,
            max_stream_bytes: MAX_STREAM_BYTES,
        })
        .map_err(|err| err.to_string())?;
        if output.status.success() {
            return Ok(String::from_utf8_lossy(&output.stdout).trim().to_string());
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(stderr.lines().last().unwrap_or("failed").trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_release_target_has_a_pinned_archive() {
        for target in [
            "macos-aarch64",
            "macos-x86_64",
            "linux-x86_64",
            "linux-aarch64",
            "windows-x86_64",
        ] {
            let asset = RUST_ANALYZER.asset_for(target).unwrap();
            assert!(asset.url.contains(RUST_ANALYZER.version), "{target}");
            assert_eq!(asset.sha256.len(), 64, "{target}");
            let expected = if target.starts_with("windows") {
                (ArchiveKind::Zip, "rust-analyzer.exe")
            } else {
                (ArchiveKind::Gz, "rust-analyzer")
            };
            assert_eq!((asset.kind, asset.bin), expected, "{target}");
        }
    }

    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn a_rustup_proxy_without_the_component_falls_back_to_the_fetched_copy() {
        let dir = crate::scope::TestRepo::new("ra-choose");
        let proxy = script(
            &dir,
            "proxy",
            "echo \"error: 'rust-analyzer' is not installed for the toolchain 'stable'\" >&2; exit 1",
        );
        let fetched = script(&dir, "fetched", "echo 'rust-analyzer 0.3.1-standalone'");
        let working = script(&dir, "working", "echo 'rust-analyzer 1.0.0'");
        // A working PATH copy wins; the fetched one is not even looked up.
        let chosen = RustAnalyzer::choose(&dir, Some(working.clone()), || panic!("looked up"));
        assert_eq!(
            chosen.unwrap(),
            RustAnalyzerProgram {
                path: working,
                version: "rust-analyzer 1.0.0".to_string()
            }
        );
        let chosen = RustAnalyzer::choose(&dir, Some(proxy.clone()), || Some(fetched.clone()));
        assert_eq!(chosen.unwrap().path, fetched);
        // Neither: the proxy's complaint, the install command and the fetch offer.
        let err = RustAnalyzer::choose(&dir, Some(proxy), || None).unwrap_err();
        assert!(
            err.reason.contains("is not installed for the toolchain"),
            "{}",
            err.reason
        );
        let fix = err.missing.unwrap();
        assert_eq!(fix.install, ["rustup component add rust-analyzer"]);
        assert!(fix.fetchable);
        assert!(RustAnalyzer::choose(&dir, None, || None).is_err());
    }
}
