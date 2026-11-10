//! Connor's own secrets never reach a child process.
//!
//! `connor serve` reads its session token from `CONNOR_TOKEN`, and `connor thread` reads
//! `CONNOR_URL` (which carries `?token=`). A child inherits Connor's environment, so an
//! agent command, a hook or an MCP server could read the token and call the API with it.
//! Every builder that starts a child (`ProcessHelpers`, `GitHelpers`, worktree run
//! actions, MCP servers, ACP adapters) calls [`ChildEnv::scrub`].

use std::process::Command;

/// Variables removed from the environment of every child process.
pub const CONNOR_SECRETS: [&str; 2] = ["CONNOR_TOKEN", "CONNOR_URL"];

pub struct ChildEnv;

impl ChildEnv {
    /// Removes [`CONNOR_SECRETS`] from `command`'s environment. For a tokio command, pass
    /// `command.as_std_mut()`.
    pub fn scrub(command: &mut Command) -> &mut Command {
        for name in CONNOR_SECRETS {
            command.env_remove(name);
        }
        command
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scrubbed_command_has_no_connor_secrets() {
        let mut command = Command::new("env");
        command.env("CONNOR_TOKEN", "s3cret").env("CONNOR_URL", "x");
        ChildEnv::scrub(&mut command);
        let removed: Vec<_> = command
            .get_envs()
            .filter(|(_, value)| value.is_none())
            .map(|(name, _)| name.to_string_lossy().to_string())
            .collect();
        assert_eq!(removed, ["CONNOR_TOKEN", "CONNOR_URL"]);
        // A later `env` call for another name keeps the removal.
        command.env("OTHER", "1");
        assert!(
            command
                .get_envs()
                .any(|(name, value)| name == "CONNOR_TOKEN" && value.is_none())
        );
    }
}
