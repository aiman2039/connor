//! `connor init`: offers to make the installed agent CLIs usable as CLI instances.
//!
//! - Claude Code and Codex speak ACP only through an adapter: when the CLI is installed and
//!   its adapter is not, offer `npm install -g <adapter>`.
//! - OpenCode runs on the user's own data folder (their logins) only while it holds no
//!   approvals saved as "Always allow" (they would skip Connor's ask): offer to clear them.
//!
//! Each step asks `[y/N]` in a terminal; without one, the commands are printed.

use std::io::{IsTerminal, Write};
use std::process::Command;

use std::path::PathBuf;

use connor_backend::llm::{InstanceHost, OpenCodeApprovals, SystemHost};

/// What a step does.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SetupAction {
    /// Run this argv (no shell).
    Run(Vec<String>),
    /// Delete the saved approvals of the OpenCode data folder (`XDG_DATA_HOME`).
    ClearOpenCodeApprovals(PathBuf),
}

/// One offer: the question, and what answering yes does.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SetupStep {
    pub question: String,
    pub action: SetupAction,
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
                action: SetupAction::Run(vec![npm, "install".into(), "-g".into(), package]),
            });
        }
        let data_home = host
            .var("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| host.home().map(|h| h.join(".local/share")));
        if let (Some(_), Some(data_home)) = (host.find("opencode"), data_home) {
            let saved = host.opencode_saved_approvals(&data_home);
            if let Ok(count @ 1..) = saved {
                steps.push(SetupStep {
                    question: format!(
                        "OpenCode has {count} approval(s) saved as \"Always allow\" in `{}`. They would skip Connor's approval, so Connor will not run OpenCode (with your logins) until they are cleared. Clear them?",
                        data_home.join("opencode").display()
                    ),
                    action: SetupAction::ClearOpenCodeApprovals(data_home),
                });
            }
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
        let argv = match &step.action {
            SetupAction::Run(argv) => argv,
            SetupAction::ClearOpenCodeApprovals(data_home) => {
                return OpenCodeApprovals::clear(data_home).map(|_| ());
            }
        };
        let (program, args) = argv.split_first().ok_or("empty command")?;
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
        match &step.action {
            SetupAction::Run(argv) => argv.join(" "),
            SetupAction::ClearOpenCodeApprovals(_) => {
                "connor init (answer yes to clearing)".to_string()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    struct Fake(BTreeSet<&'static str>, u64);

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
        fn opencode_saved_approvals(&self, data_home: &Path) -> Result<u64, String> {
            assert_eq!(data_home, Path::new("/home/u/.local/share"));
            Ok(self.1)
        }
        fn adapter_version(&self, _: &Path) -> Result<String, String> {
            Ok(String::new())
        }
    }

    fn host(programs: &[&'static str]) -> Fake {
        Fake(programs.iter().copied().collect(), 0)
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
        let mut saved = host(&["opencode"]);
        saved.1 = 6;
        let steps = AgentSetup::plan(&saved);
        assert_eq!(
            steps[0].action,
            SetupAction::ClearOpenCodeApprovals(PathBuf::from("/home/u/.local/share"))
        );
        assert!(steps[0].question.starts_with("OpenCode has 6 approval(s)"));
    }
}
