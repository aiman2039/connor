//! The pinned `scip-typescript` in `~/.connor/tools` (#633): where it lives, whether
//! Connor may fetch it, and the one question `connor check` / `connor init` ask in a
//! terminal.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use connor_backend::config::LayeredSettings;
use connor_backend::scip::{FetchOutcome, FetchPolicy, IndexSkip, NpmInstaller, ScipTools};

pub struct ToolsGate;

impl ToolsGate {
    /// Sets the tools of this process: `--fetch-tools` fetches without asking; else the
    /// user-level `tools.fetch` setting (`ask`, `on`, `off`). No `HOME`: no tools folder.
    pub fn configure(fetch_flag: bool, skip_flags: &[String]) {
        Self::configure_skip(skip_flags);
        let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
            return;
        };
        let policy = if fetch_flag {
            FetchPolicy::Always
        } else {
            FetchPolicy::from_setting(LayeredSettings::var("CONNOR_FETCH_TOOLS").as_deref())
        };
        ScipTools::configure(ScipTools::new(&home, policy));
    }

    /// The skipped indexers: `--skip-index` (validated by clap) plus the user-level
    /// `index.skip` setting. An unknown name in the setting only gives a warning.
    fn configure_skip(flags: &[String]) {
        let setting = LayeredSettings::var("CONNOR_SKIP_INDEX").unwrap_or_default();
        let (mut skip, unknown) = IndexSkip::parse_list(&format!("{},{setting}", flags.join(",")));
        for name in unknown {
            let _ = writeln!(
                std::io::stderr(),
                "warning: `index.skip` names `{name}`; use `typescript`, `rust`, `python` or `go`"
            );
        }
        skip.sort();
        skip.dedup();
        IndexSkip::configure(skip);
    }

    /// In a terminal, offers once to fetch `scip-typescript` when a TypeScript project of
    /// `root` has none. Elsewhere asks nothing: the check reports the code as not indexed,
    /// with the command that fetches it.
    pub fn offer(root: &Path) -> Result<(), String> {
        let Some(tools) = ScipTools::global() else {
            return Ok(());
        };
        let mut err = std::io::stderr();
        if tools.policy() != FetchPolicy::Ask
            || !std::io::stdin().is_terminal()
            || !err.is_terminal()
        {
            return Ok(());
        }
        let projects = ScipTools::projects_needing_fetch(root);
        let mut ask = |question: &str| {
            let _ = write!(err, "{question}");
            let mut answer = String::new();
            std::io::stdin().read_line(&mut answer).is_ok()
                && matches!(answer.trim().to_lowercase().as_str(), "y" | "yes")
        };
        let outcome = tools.offer(&projects, &mut ask, &NpmInstaller);
        let mut err = std::io::stderr();
        match outcome {
            None => {}
            Some(FetchOutcome::Fetched(bin)) => {
                let _ = writeln!(err, "fetched scip-typescript: {}", bin.display());
            }
            Some(FetchOutcome::Declined) => {
                let _ = writeln!(
                    err,
                    "not fetched; Connor will not ask again. Later: `connor check --fetch-tools`, or `{}`",
                    ScipTools::install_command()
                );
            }
            Some(FetchOutcome::Failed(reason)) => {
                let _ = writeln!(err, "warning: cannot fetch scip-typescript: {reason}");
            }
        }
        Ok(())
    }
}
