//! The first-use prompt: nothing from a repo runs until the user trusts it.

use std::io::{IsTerminal, Write};
use std::path::Path;

use connor_backend::scope::RepoTrust;

pub struct TrustGate;

impl TrustGate {
    /// Asks once per repo, in a terminal. Without a terminal the repo stays untrusted and
    /// the command goes on without running repo code; it prints why.
    pub fn ensure(root: &Path) -> Result<(), String> {
        if RepoTrust::is_trusted(root) {
            return Ok(());
        }
        let mut err = std::io::stderr();
        if !std::io::stdin().is_terminal() || !err.is_terminal() {
            let _ = writeln!(err, "warning: {}", RepoTrust::refusal(root));
            return Ok(());
        }
        let _ = write!(
            err,
            "Connor can run code from this repo: hooks, checks and MCP servers in .connor.jsonc, the toolchain in rust-toolchain.toml (rust-analyzer, cargo), and its scip-typescript.\nTrust `{}`? [y/N] ",
            root.display()
        );
        let mut answer = String::new();
        std::io::stdin()
            .read_line(&mut answer)
            .map_err(|err| format!("cannot read the answer: {err}"))?;
        if matches!(answer.trim().to_lowercase().as_str(), "y" | "yes") {
            return RepoTrust::trust(root);
        }
        let _ = writeln!(err, "warning: {}", RepoTrust::refusal(root));
        Ok(())
    }
}
