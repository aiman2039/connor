//! Secrets never reach a child process.
//!
//! `CONNOR_TOKEN` and `CONNOR_URL` are local client settings, and a child reads
//! `CONNOR_URL` (which carries `?token=`). A child inherits Connor's environment, so an
//! agent command, a hook or an MCP server could read the token and call the API with it.
//! The same holds for the provider API keys (`ANTHROPIC_API_KEY`, the `keyEnv` variables
//! of the providers file, ...): only Connor's own model calls use them.
//! Every builder that starts a child (`ProcessHelpers`, `GitHelpers`, worktree run
//! actions, MCP servers, ACP adapters) calls [`ChildEnv::scrub`].
//!
//! This component knows no providers: the model layer names its key variables with
//! [`ChildEnv::protect`] when Connor starts and each time it reads the providers file.

use std::collections::BTreeSet;
use std::process::Command;
use std::sync::{PoisonError, RwLock};

/// Variables removed from the environment of every child process.
pub const CONNOR_SECRETS: [&str; 2] = ["CONNOR_TOKEN", "CONNOR_URL"];

/// Key variables named with [`ChildEnv::protect`]. Only ever grows.
static PROTECTED: RwLock<BTreeSet<String>> = RwLock::new(BTreeSet::new());

pub struct ChildEnv;

impl ChildEnv {
    /// Release active group monitors before leaving the CLI process.
    pub fn shutdown_groups() {
        #[cfg(unix)]
        super::groups::unix::shutdown();
    }

    /// Removes [`CONNOR_SECRETS`] and every [`protected`](Self::protected) variable from
    /// `command`'s environment. For a tokio command, pass `command.as_std_mut()`.
    pub fn scrub(command: &mut Command) -> &mut Command {
        for name in CONNOR_SECRETS {
            command.env_remove(name);
        }
        for name in PROTECTED
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
        {
            command.env_remove(name);
        }
        command
    }

    /// Adds secret variable names (provider API keys) that [`Self::scrub`] removes from
    /// then on. A name that is empty or holds `=` or NUL is not a variable and is skipped.
    pub fn protect<I, S>(names: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let names: Vec<String> = names
            .into_iter()
            .map(Into::into)
            .filter(|name| !name.is_empty() && !name.contains(['=', '\0']))
            .collect();
        if names.is_empty() {
            return;
        }
        PROTECTED
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(names);
    }

    /// The names added with [`Self::protect`], sorted.
    pub fn protected() -> Vec<String> {
        PROTECTED
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn removed(command: &Command) -> Vec<String> {
        command
            .get_envs()
            .filter(|(_, value)| value.is_none())
            .map(|(name, _)| name.to_string_lossy().to_string())
            .collect()
    }

    #[test]
    fn a_scrubbed_command_has_no_connor_secrets() {
        let mut command = Command::new("env");
        command.env("CONNOR_TOKEN", "s3cret").env("CONNOR_URL", "x");
        ChildEnv::scrub(&mut command);
        let removed = removed(&command);
        assert!(
            removed.contains(&"CONNOR_TOKEN".to_string())
                && removed.contains(&"CONNOR_URL".to_string()),
            "{removed:?}"
        );
        // A later `env` call for another name keeps the removal.
        command.env("OTHER", "1");
        assert!(
            command
                .get_envs()
                .any(|(name, value)| name == "CONNOR_TOKEN" && value.is_none())
        );
    }

    #[test]
    fn protected_names_are_scrubbed_and_bad_names_skipped() {
        ChildEnv::protect(["CHILD_ENV_TEST_KEY", "", "A=B", "NUL\0"]);
        let protected = ChildEnv::protected();
        assert!(protected.contains(&"CHILD_ENV_TEST_KEY".to_string()));
        assert!(
            !protected
                .iter()
                .any(|n| n.is_empty() || n.contains(['=', '\0']))
        );
        let mut command = Command::new("env");
        command.env("CHILD_ENV_TEST_KEY", "k");
        ChildEnv::scrub(&mut command);
        assert!(removed(&command).contains(&"CHILD_ENV_TEST_KEY".to_string()));
    }
}
