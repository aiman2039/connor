//! `connor init`: offers to make the installed agent CLIs usable as CLI instances.
//!
//! - Claude Code and Codex speak ACP only through an adapter: when the CLI is installed and
//!   its adapter is not, offer `npm install -g <adapter>`.
//!
//! Each step asks `[y/N]` in a terminal; without one, the commands are printed.

use std::io::{IsTerminal, Write};
use std::process::Command;

use connor_backend::llm::{InstanceHost, SystemHost};

/// One offer: the question, and the argv that does it (no shell).
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SetupStep {
    pub question: String,
    pub argv: Vec<String>,
}

pub(crate) struct AgentSetup;

impl AgentSetup {
    /// What to offer on this machine.
    pub(crate) fn plan(host: &dyn InstanceHost) -> Vec<SetupStep> {
        let mut steps = Vec::new();
        let adapters = [
            ("claude", "claude-agent-acp", "Claude Code"),
            ("codex", "codex-acp", "Codex"),
        ];
        for (cli, adapter, name) in adapters {
            if host.find(cli).is_none() || host.find(adapter).is_some() {
                continue;
            }
            let package = format!("@agentclientprotocol/{adapter}");
            let npm = host
                .find("npm")
                .map_or_else(|| "npm".to_string(), |p| p.display().to_string());
            steps.push(SetupStep {
                question: format!(
                    "{name} needs its ACP adapter to run in Connor. Install `{package}` with `npm install -g`?"
                ),
                argv: vec![npm, "install".into(), "-g".into(), package],
            });
        }
        steps
    }

    /// Offers each step; never fails `connor init` (a failed step is reported).
    pub(crate) fn offer() {
        let steps = Self::plan(&SystemHost);
        if steps.is_empty() {
            return;
        }
        let mut err = std::io::stderr();
        let interactive = std::io::stdin().is_terminal() && err.is_terminal();
        if !interactive {
            let _ = writeln!(
                err,
                "To use your agent CLIs in Connor (`connor providers`):"
            );
            for step in &steps {
                let _ = writeln!(err, "  {}\n    {}", step.question, Self::shown(step));
            }
            return;
        }
        for step in steps {
            let _ = write!(err, "{} [y/N] ", step.question);
            let mut answer = String::new();
            if std::io::stdin().read_line(&mut answer).is_err()
                || !matches!(answer.trim().to_lowercase().as_str(), "y" | "yes")
            {
                let _ = writeln!(err, "  skipped; later: {}", Self::shown(&step));
                continue;
            }
            match Self::run(&step) {
                Ok(()) => {
                    let _ = writeln!(err, "  done");
                }
                Err(reason) => {
                    let _ = writeln!(
                        err,
                        "  failed: {reason}; run it yourself: {}",
                        Self::shown(&step)
                    );
                }
            }
        }
    }

    fn run(step: &SetupStep) -> Result<(), String> {
        let (program, args) = step.argv.split_first().ok_or("empty command")?;
        let status = Command::new(program)
            .args(args)
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err(format!("exited with {status}"));
        }
        Ok(())
    }

    /// The command as the user would type it.
    fn shown(step: &SetupStep) -> String {
        step.argv.join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    struct Fake(BTreeSet<&'static str>);

    impl InstanceHost for Fake {
        fn find(&self, program: &str) -> Option<PathBuf> {
            self.0
                .contains(program)
                .then(|| Path::new("/bin").join(program))
        }
        fn home(&self) -> Option<PathBuf> {
            Some(PathBuf::from("/home/u"))
        }
        fn exists(&self, _: &Path) -> bool {
            false
        }
        fn create_dir(&self, _: &Path) -> Result<(), String> {
            Ok(())
        }
        fn read(&self, _: &Path) -> Option<String> {
            None
        }
        fn var(&self, _: &str) -> Option<String> {
            None
        }
        fn adapter_version(&self, _: &Path) -> Result<String, String> {
            Ok(String::new())
        }
    }

    fn host(programs: &[&'static str]) -> Fake {
        Fake(programs.iter().copied().collect())
    }

    #[test]
    fn offers_only_the_missing_adapters_of_installed_clis() {
        let steps = AgentSetup::plan(&host(&["claude", "codex", "codex-acp", "npm", "opencode"]));
        assert_eq!(steps.len(), 1, "{steps:?}");
        assert_eq!(
            AgentSetup::shown(&steps[0]),
            "/bin/npm install -g @agentclientprotocol/claude-agent-acp"
        );
        assert!(AgentSetup::plan(&host(&["claude-agent-acp", "opencode"])).is_empty());
    }
}
