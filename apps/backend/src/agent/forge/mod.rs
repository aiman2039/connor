//! GitHub for a thread (#526): start a thread from an issue or pull request, draft and
//! open a pull request for its branch, and show the pull request's checks and review
//! comments. All through the `gh` CLI with REST calls (`gh api`); Connor never merges.
//!
//! What a thread is linked to is saved in `forge/<thread>.json` of the repo's session
//! data folder ([`UserState`]).

mod branches;
mod gh;
mod pr;
mod start;

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::process::{MAX_STREAM_BYTES, ProcessError, ProcessHelpers, ProcessRequest};
use crate::scope::{GitHelpers, UserState};

pub(in crate::agent) use branches::BranchPrs;
pub use gh::Gh;
#[cfg(all(test, unix))]
pub(in crate::agent) use gh::tests as gh_tests;
pub use pr::{CreatePr, PrCheck, PrComment, PrDraft, PrHelpers, PrPanel};
pub use start::{ForgeItem, ForgeKind, ForgeRef, ForgeStart};

/// Folder (in the session data folder) with one link file per thread.
const FORGE_DIR: &str = "forge";
/// Longest `git fetch`, `git push` or `git commit`: they also run the repo's hooks.
const GIT_TIMEOUT: Duration = Duration::from_mins(10);

#[derive(Debug, Error)]
pub enum ForgeError {
    #[error(
        "the GitHub CLI `gh` is not installed or not on PATH; install it and run `gh auth login`"
    )]
    NoGh,
    #[error("{reason}")]
    Gh { reason: String },
    #[error("{reason}")]
    Invalid { reason: String },
    #[error("git: {reason}")]
    Git { reason: String },
    #[error("cannot save the GitHub link of thread `{id}`: {source}")]
    Save {
        id: String,
        #[source]
        source: std::io::Error,
    },
}

/// Git commands that can wait for something outside git: a server, a hook, or the program
/// that signs a commit.
struct GitWaits;

impl GitWaits {
    /// Runs `git <args>` in `dir`. It never asks on the terminal and has a time limit.
    fn run(dir: &Path, args: &[&str]) -> Result<(), ForgeError> {
        Self::run_within(dir, args, GIT_TIMEOUT)
    }

    fn run_within(dir: &Path, args: &[&str], timeout: Duration) -> Result<(), ForgeError> {
        let name = args.first().copied().unwrap_or_default();
        let advice = if name == "commit" {
            "check the repo's commit hooks, and that git can sign a commit without a question on the terminal"
        } else {
            "check the network, and that git can sign in without a question"
        };
        let mut argv = vec!["git".to_string()];
        argv.extend(GitHelpers::args(dir));
        argv.extend(args.iter().map(ToString::to_string));
        let output = ProcessHelpers::run_blocking(ProcessRequest {
            argv: &argv,
            cwd: dir,
            stdin: None,
            env: &GitHelpers::network_env(dir),
            timeout,
            max_stream_bytes: MAX_STREAM_BYTES,
        })
        .map_err(|err| ForgeError::Git {
            reason: match err {
                ProcessError::TimedOut => format!(
                    "`git {name}` did not finish within {} s; {advice}",
                    timeout.as_secs()
                ),
                err => format!("cannot run `git {name}`: {err}"),
            },
        })?;
        if !output.status.success() {
            return Err(ForgeError::Git {
                reason: format!(
                    "`git {name}` failed: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ),
            });
        }
        Ok(())
    }
}

/// A GitHub issue or pull request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeLink {
    /// `owner/repo`, or `{owner}/{repo}` for the repo of the checkout (gh fills it in).
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    /// Pull request only: the branch on GitHub that the thread pushes to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_ref: Option<String>,
}

/// What a thread is linked to on GitHub.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadForge {
    /// The issue the thread started from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<ForgeLink>,
    /// The thread's pull request: the one it started from or the one it opened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<ForgeLink>,
}

impl ThreadForge {
    /// The links of thread `id`; none when it has no file.
    pub fn load(root: &Path, id: &str) -> Self {
        std::fs::read_to_string(Self::path(root, id))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, root: &Path, id: &str) -> Result<(), ForgeError> {
        let path = Self::path(root, id);
        let save = |path: &PathBuf| -> std::io::Result<()> {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
            std::fs::write(path, text)
        };
        save(&path).map_err(|source| ForgeError::Save {
            id: id.to_string(),
            source,
        })
    }

    fn path(root: &Path, id: &str) -> PathBuf {
        UserState::dir(root)
            .join(FORGE_DIR)
            .join(format!("{id}.json"))
    }

    /// Deletes the links of thread `id`; none is fine.
    pub fn remove(root: &Path, id: &str) -> std::io::Result<()> {
        match std::fs::remove_file(Self::path(root, id)) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
            _ => Ok(()),
        }
    }
}

/// A branch-name slug: lowercase ASCII letters, digits and `-`, at most 40 characters.
pub(crate) fn slug(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
        if out.len() >= 40 {
            break;
        }
    }
    out.trim_end_matches('-').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_are_short_and_safe() {
        assert_eq!(
            slug("Fix: login fails on Safari!"),
            "fix-login-fails-on-safari"
        );
        assert_eq!(slug("  ## "), "");
        assert!(slug(&"word ".repeat(30)).len() <= 40);
    }

    #[test]
    fn links_round_trip() {
        let root = crate::scope::TestRepo::new("forge-links");
        assert_eq!(ThreadForge::load(&root, "t1"), ThreadForge::default());
        let forge = ThreadForge {
            issue: Some(ForgeLink {
                repo: "o/r".into(),
                number: 7,
                title: "T".into(),
                url: "u".into(),
                head_ref: None,
            }),
            pr: None,
        };
        forge.save(&root, "t1").unwrap();
        assert_eq!(ThreadForge::load(&root, "t1"), forge);
    }

    #[cfg(unix)]
    #[test]
    fn a_git_command_that_waits_ends_at_the_time_limit_with_a_clear_error() {
        use crate::agent::worktree::tests::{git, git_repo};
        let root = git_repo("forge-network");
        // The user's own ssh command stays, and this one never answers.
        git(&root, &["config", "core.sshCommand", "sleep 60 #"]);
        git(&root, &["config", "ssh.variant", "ssh"]);
        let args = ["fetch", "-q", "ssh://host.invalid/r.git", "main"];
        let start = std::time::Instant::now();
        let err = GitWaits::run_within(&root, &args, Duration::from_secs(1)).unwrap_err();
        assert!(start.elapsed() < Duration::from_secs(30));
        let text = err.to_string();
        assert!(
            text.contains("`git fetch` did not finish within 1 s"),
            "{text}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_commit_whose_signing_waits_ends_at_the_time_limit() {
        use crate::agent::worktree::tests::{git, git_repo};
        use std::os::unix::fs::PermissionsExt;
        let root = git_repo("forge-commit");
        let signer = root.join("signer.sh");
        std::fs::write(&signer, "#!/bin/sh\nsleep 60\n").unwrap();
        std::fs::set_permissions(&signer, std::fs::Permissions::from_mode(0o755)).unwrap();
        git(&root, &["config", "commit.gpgsign", "true"]);
        git(
            &root,
            &["config", "gpg.program", &signer.display().to_string()],
        );
        git(&root, &["add", "-A"]);
        let start = std::time::Instant::now();
        let args = ["commit", "-q", "-m", "x"];
        let err = GitWaits::run_within(&root, &args, Duration::from_secs(1)).unwrap_err();
        assert!(start.elapsed() < Duration::from_secs(30));
        let text = err.to_string();
        assert!(text.contains("`git commit` did not finish"), "{text}");
        assert!(text.contains("sign a commit"), "{text}");
    }
}
