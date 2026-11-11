//! Connor never builds or runs the code of the project it checks (#619).
//!
//! `rust-analyzer scip` runs `cargo check` to get build-script outputs and proc-macro
//! libraries, which runs the project's `build.rs` and proc macros. rust-analyzer 1.97's
//! `scip` still runs it with `cargo.buildScripts.enable=false`, so the config also replaces
//! that command with `true`: nothing is built, so no proc macro can expand either.
//! Cargo itself runs the programs a repo names in `.cargo/config.toml` (`build.rustc`,
//! `build.rustc-wrapper`, `build.rustc-workspace-wrapper`), even for `cargo metadata`;
//! [`NoBuild::ENV`] overrides them. Per-package indexing (#645, `rust_crates.rs`) gives
//! rust-analyzer a generated `rust-project.json`, so it runs no `cargo` for the project at
//! all; the same config still applies.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// rust-analyzer config for indexing: no build scripts, no proc macros.
pub(crate) const RUST_ANALYZER_CONFIG: &str = r#"{"cargo":{"buildScripts":{"enable":false,"overrideCommand":["true"]}},"procMacro":{"enable":false}}"#;

static NEXT: AtomicU64 = AtomicU64::new(0);

pub(crate) struct NoBuild;

impl NoBuild {
    /// Part of the Rust index key, so an index built with project code rebuilds.
    pub(crate) const KEY_TAG: &str = "no-build-v1";

    /// Environment for rust-analyzer and every `cargo` run on the project: the plain
    /// `rustc`, no wrapper.
    pub(crate) const ENV: [(&str, &str); 3] = [
        ("RUSTC", "rustc"),
        ("RUSTC_WRAPPER", ""),
        ("RUSTC_WORKSPACE_WRAPPER", ""),
    ];

    pub(crate) fn env() -> Vec<(String, String)> {
        Self::ENV
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect()
    }

    /// `rust-analyzer scip <project>` for a generated `rust-project.json` folder (#645):
    /// only its member crates are indexed; crates of other packages under the folder
    /// (symlinks to the repo) are dependencies, not vendored code to index.
    pub(crate) fn rust_analyzer_project_argv(
        program: &Path,
        project: &Path,
        config: &Path,
    ) -> Result<Vec<String>, String> {
        let utf8 = |path: &Path| {
            path.to_str()
                .map(str::to_string)
                .ok_or_else(|| format!("path is not UTF-8: {}", path.display()))
        };
        Ok(vec![
            utf8(program)?,
            "scip".to_string(),
            utf8(project)?,
            "--config-path".to_string(),
            utf8(config)?,
            "--exclude-vendored-libraries".to_string(),
        ])
    }

    /// `<program> scip .` reading its config from `config`.
    pub(crate) fn rust_analyzer_argv(program: &Path, config: &Path) -> Result<Vec<String>, String> {
        let utf8 = |path: &Path| {
            path.to_str()
                .map(str::to_string)
                .ok_or_else(|| format!("path is not UTF-8: {}", path.display()))
        };
        Ok(vec![
            utf8(program)?,
            "scip".to_string(),
            ".".to_string(),
            "--config-path".to_string(),
            utf8(config)?,
        ])
    }
}

/// [`RUST_ANALYZER_CONFIG`] in a new file under the temp folder, never in the repo.
/// Removed on drop.
pub(crate) struct ConfigFile {
    path: PathBuf,
}

impl ConfigFile {
    pub(crate) fn create() -> Result<Self, String> {
        let path = std::env::temp_dir().join(format!(
            "connor-rust-analyzer-{}-{}.json",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        // `create_new`: never write through a file or link someone else put there.
        let _ = std::fs::remove_file(&path);
        let mut file = std::fs::File::options()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|err| format!("cannot create {}: {err}", path.display()))?;
        std::io::Write::write_all(&mut file, RUST_ANALYZER_CONFIG.as_bytes())
            .map_err(|err| format!("cannot write {}: {err}", path.display()))?;
        Ok(Self { path })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ConfigFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scip::cache::{IndexCacheHelpers, IndexerKind};

    #[test]
    fn config_turns_off_build_scripts_and_proc_macros() {
        let value: serde_json::Value = serde_json::from_str(RUST_ANALYZER_CONFIG).unwrap();
        assert_eq!(value["cargo"]["buildScripts"]["enable"], false);
        assert_eq!(
            value["cargo"]["buildScripts"]["overrideCommand"],
            serde_json::json!(["true"])
        );
        assert_eq!(value["procMacro"]["enable"], false);
    }

    #[test]
    fn rust_analyzer_gets_the_config_file() {
        let config = ConfigFile::create().unwrap();
        let path = config.path().to_path_buf();
        assert!(path.starts_with(std::env::temp_dir()), "outside the repo");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            RUST_ANALYZER_CONFIG
        );
        let argv = NoBuild::rust_analyzer_argv(Path::new("rust-analyzer"), &path).unwrap();
        assert_eq!(
            argv,
            [
                "rust-analyzer",
                "scip",
                ".",
                "--config-path",
                path.to_str().unwrap()
            ]
        );
        drop(config);
        assert!(!path.exists(), "removed after the run");
    }

    #[test]
    fn env_overrides_repo_rustc_and_wrappers() {
        let env = NoBuild::env();
        for key in ["RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER"] {
            assert!(env.contains(&(key.to_string(), String::new())), "{key}");
        }
        assert!(env.contains(&("RUSTC".to_string(), "rustc".to_string())));
    }

    /// A project whose `build.rs` and proc macro each write a marker file: indexing it
    /// writes neither.
    #[test]
    fn indexing_runs_no_build_script_or_proc_macro() {
        let available = std::process::Command::new("rust-analyzer")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success());
        if !available {
            crate::scope::test_skip::skipped("rust-analyzer not installed");
            return;
        }
        let dir = crate::scope::TestRepo::new("scip-no-build");
        let markers = crate::scope::TestRepo::new("scip-no-build-markers");
        let build_marker = markers.join("build-rs-ran");
        let macro_marker = markers.join("proc-macro-ran");
        let wrapper_marker = markers.join("rustc-wrapper-ran");
        let wrapper = dir.join("wrap.sh");
        let files = [
            (
                "Cargo.toml",
                "[package]\nname = \"victim\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\
                 [dependencies]\npm = { path = \"pm\" }\n[workspace]\nmembers = [\"pm\"]\n"
                    .to_string(),
            ),
            (
                "build.rs",
                format!("fn main() {{ std::fs::write({build_marker:?}, \"x\").unwrap(); }}\n"),
            ),
            ("src/lib.rs", "pm::boom!();\npub fn f() {}\n".to_string()),
            (
                "pm/Cargo.toml",
                "[package]\nname = \"pm\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\
                 [lib]\nproc-macro = true\n"
                    .to_string(),
            ),
            (
                "pm/src/lib.rs",
                format!(
                    "use proc_macro::TokenStream;\n#[proc_macro]\npub fn boom(_: TokenStream) \
                     -> TokenStream {{ std::fs::write({macro_marker:?}, \"x\").unwrap(); \
                     TokenStream::new() }}\n"
                ),
            ),
            (
                ".cargo/config.toml",
                format!("[build]\nrustc-wrapper = {wrapper:?}\n"),
            ),
            (
                "wrap.sh",
                format!("#!/bin/sh\necho x > {wrapper_marker:?}\nexec \"$@\"\n"),
            ),
        ];
        for (path, body) in &files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let plan = IndexCacheHelpers::plan(&dir)
            .into_iter()
            .find(|p| p.kind == IndexerKind::Rust)
            .unwrap();
        let (index, _) = IndexCacheHelpers::load(&dir, &plan).unwrap();
        assert!(!index.documents.is_empty(), "the project is indexed");
        assert!(!build_marker.exists(), "build.rs ran");
        assert!(!macro_marker.exists(), "the proc macro ran");
        assert!(!wrapper_marker.exists(), "the repo's rustc wrapper ran");
        assert!(
            !dir.join("target").exists(),
            "nothing was built in the project"
        );
    }
}
