//! Rust semver classification by `cargo-semver-checks` (#689, part 1): where the tool is,
//! the command that compares the workspace with a git baseline, and what its output says.
//!
//! This module runs nothing. The caller (`connor api semver`, `connor check --semver`)
//! runs the command only in a trusted repo and through the agent's OS sandbox, because
//! the tool builds rustdoc for the current code and for the baseline commit, which runs
//! the repo's build scripts and proc macros. The tool is looked up on `PATH` and in the
//! Cargo home's `bin`, never in the repo, and never downloaded: a missing tool means
//! "not checked" with [`SEMVER_INSTALL`].

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use serde::Serialize;

/// The tool's binary name (a Cargo subcommand: `cargo semver-checks`).
pub const SEMVER_TOOL: &str = "cargo-semver-checks";

/// How to install the tool; Connor never runs it.
pub const SEMVER_INSTALL: &str = "cargo install --locked cargo-semver-checks";

/// One lint that failed: a change that needs a new major version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SemverBreak {
    /// The crate being checked (`connor-backend`), when the output named it.
    #[serde(rename = "crate")]
    pub krate: Option<String>,
    /// The lint id, e.g. `function_missing`.
    pub lint: String,
    /// The lint's one-line description, e.g. `pub fn removed or renamed`.
    pub summary: String,
    /// The `Failed in:` lines: the items it found.
    pub items: Vec<String>,
}

/// What one run of the tool found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum SemverOutcome {
    /// No change needs a major version.
    Pass,
    /// Changes that need a major version.
    Breaking { breaks: Vec<SemverBreak> },
    /// The tool failed without a lint result (a build error, a bad baseline).
    Failed { reason: String },
}

pub struct SemverHelpers;

impl SemverHelpers {
    /// The tool: the first `cargo-semver-checks` in `path_var` (the `PATH` value), then in
    /// `cargo_home/bin`. `None` when neither has it.
    pub fn find_tool(path_var: Option<&OsStr>, cargo_home: Option<&Path>) -> Option<PathBuf> {
        let dirs = path_var
            .map(|p| std::env::split_paths(p).collect::<Vec<_>>())
            .unwrap_or_default();
        dirs.into_iter()
            .chain(cargo_home.map(|home| home.join("bin")))
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(SEMVER_TOOL))
            .find(|bin| Self::is_executable(bin))
    }

    /// The tool for this process: `PATH`, then `$CARGO_HOME/bin` or `~/.cargo/bin`.
    pub fn find_tool_from_env() -> Option<PathBuf> {
        let cargo_home = std::env::var_os("CARGO_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cargo")));
        Self::find_tool(std::env::var_os("PATH").as_deref(), cargo_home.as_deref())
    }

    /// The command: every library crate of the workspace against the commit `rev` (a full
    /// SHA, already resolved), as if the next release were minor, so each failure is a
    /// change that needs a major version.
    pub fn argv(tool: &Path, rev: &str) -> Vec<String> {
        [
            tool.display().to_string().as_str(),
            "semver-checks",
            "--workspace",
            "--baseline-rev",
            rev,
            "--release-type",
            "minor",
            "--color",
            "never",
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect()
    }

    /// Reads the tool's output (stdout and stderr) and whether it exited 0.
    pub fn parse(success: bool, text: &str) -> SemverOutcome {
        let mut breaks: Vec<SemverBreak> = Vec::new();
        let mut krate: Option<String> = None;
        let mut in_items = false;
        for line in text.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("Checking ") {
                krate = rest.split_whitespace().next().map(str::to_string);
                in_items = false;
            } else if let Some(rest) = trimmed
                .strip_prefix("--- failure ")
                .and_then(|r| r.strip_suffix(" ---"))
            {
                let (lint, summary) = rest.split_once(": ").unwrap_or((rest, ""));
                breaks.push(SemverBreak {
                    krate: krate.clone(),
                    lint: lint.to_string(),
                    summary: summary.to_string(),
                    items: Vec::new(),
                });
                in_items = false;
            } else if trimmed == "Failed in:" {
                in_items = true;
            } else if in_items {
                if trimmed.is_empty() {
                    in_items = false;
                } else if let Some(last) = breaks.last_mut() {
                    last.items.push(trimmed.to_string());
                }
            }
        }
        if !breaks.is_empty() {
            return SemverOutcome::Breaking { breaks };
        }
        if success {
            return SemverOutcome::Pass;
        }
        let errors: Vec<&str> = text
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with("error"))
            .collect();
        let reason = if errors.is_empty() {
            let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
            lines[lines.len().saturating_sub(10)..].join("\n")
        } else {
            errors.join("\n")
        };
        SemverOutcome::Failed {
            reason: if reason.is_empty() {
                "cargo-semver-checks failed without output".to_string()
            } else {
                reason
            },
        }
    }

    #[cfg(unix)]
    fn is_executable(path: &Path) -> bool {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }

    #[cfg(not(unix))]
    fn is_executable(path: &Path) -> bool {
        path.is_file() || path.with_extension("exe").is_file()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAILED: &str = "     Parsing connor-backend v0.1.0 (current)
    Checking connor-backend v0.1.0 -> v0.1.0 (no change)
     Checked [   0.010s] 120 checks: 119 pass, 1 fail, 0 warn, 0 skip

--- failure function_missing: pub fn removed or renamed ---

Description:
A publicly-visible function cannot be imported by its prior path.
        ref: https://doc.rust-lang.org/cargo/reference/semver.html#item-remove

Failed in:
  function connor_backend::api::gone, previously in file /r/src/api/mod.rs:3

     Summary semver requires new major version: 1 major and 0 minor checks failed
";

    #[test]
    fn a_failed_lint_is_a_break_with_its_crate_and_items() {
        let SemverOutcome::Breaking { breaks } = SemverHelpers::parse(false, FAILED) else {
            panic!("not breaking");
        };
        assert_eq!(
            breaks,
            [SemverBreak {
                krate: Some("connor-backend".to_string()),
                lint: "function_missing".to_string(),
                summary: "pub fn removed or renamed".to_string(),
                items: vec![
                    "function connor_backend::api::gone, previously in file /r/src/api/mod.rs:3"
                        .to_string()
                ],
            }]
        );
    }

    #[test]
    fn a_clean_run_passes_and_an_error_fails_with_its_reason() {
        assert_eq!(
            SemverHelpers::parse(true, "     Summary no semver update required\n"),
            SemverOutcome::Pass
        );
        assert_eq!(
            SemverHelpers::parse(false, "noise\nerror: revision `x` not found\n"),
            SemverOutcome::Failed {
                reason: "error: revision `x` not found".to_string()
            }
        );
    }

    #[test]
    fn the_tool_is_found_on_path_then_in_the_cargo_home_only() {
        let dir = crate::scope::TestRepo::new("semver-tool").canonical();
        let empty = dir.join("empty");
        let home = dir.join("cargo");
        std::fs::create_dir_all(&empty).unwrap();
        std::fs::create_dir_all(home.join("bin")).unwrap();
        let path = std::env::join_paths([&empty]).unwrap();
        assert_eq!(SemverHelpers::find_tool(Some(&path), None), None);
        assert_eq!(SemverHelpers::find_tool(Some(&path), Some(&home)), None);
        let bin = home.join("bin").join(SEMVER_TOOL);
        std::fs::write(&bin, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(
            SemverHelpers::find_tool(Some(&path), Some(&home)),
            Some(bin)
        );
        // A relative `PATH` entry (such as `.`, the repo) is never searched.
        let relative = std::env::join_paths(["."]).unwrap();
        assert_eq!(SemverHelpers::find_tool(Some(&relative), None), None);
    }

    #[test]
    fn the_command_compares_with_the_baseline_commit_as_a_minor_release() {
        let argv = SemverHelpers::argv(Path::new("/bin/cargo-semver-checks"), "abc");
        assert_eq!(argv[1], "semver-checks");
        assert!(argv.windows(2).any(|w| w == ["--baseline-rev", "abc"]));
        assert!(argv.windows(2).any(|w| w == ["--release-type", "minor"]));
    }
}
