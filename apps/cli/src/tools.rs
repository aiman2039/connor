//! The pinned indexers in `~/.connor/tools` (#633, #792): whether Connor may fetch them,
//! and the questions `connor check` / `connor init` ask once in a terminal.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use connor_backend::config::LayeredSettings;
use connor_backend::scip::{
    BunInstaller, FetchOutcome, FetchPolicy, IndexSkip, RUST_ANALYZER, RustAnalyzer, SCIP_GO,
    SCIP_PYTHON_BUN, ScipTools,
};
use connor_backend::tools::HttpDownloader;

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

    /// In a terminal, offers once per tool to fetch `rust-analyzer` and `scip-typescript`
    /// when the code of `root` needs one that is missing. Elsewhere asks nothing: the
    /// check reports the code as not indexed, with the command that fetches it.
    pub fn offer(root: &Path) -> Result<(), String> {
        let Some(tools) = ScipTools::global() else {
            return Ok(());
        };
        if tools.policy() != FetchPolicy::Ask
            || !std::io::stdin().is_terminal()
            || !std::io::stderr().is_terminal()
        {
            return Ok(());
        }
        let mut ask = |question: &str| {
            let _ = write!(std::io::stderr(), "{question}");
            let mut answer = String::new();
            std::io::stdin().read_line(&mut answer).is_ok()
                && matches!(answer.trim().to_lowercase().as_str(), "y" | "yes")
        };
        let needed = RustAnalyzer::needs_fetch(root).then_some(
            "rust-analyzer is not installed (or not for this repo's toolchain), so Connor cannot index the Rust code.",
        );
        let outcome = tools.offer_pinned(&RUST_ANALYZER, needed, &mut ask, &HttpDownloader);
        Self::report(
            "rust-analyzer",
            outcome,
            "rustup component add rust-analyzer",
        );
        let projects = ScipTools::projects_needing_fetch(root);
        let outcome = tools.offer(&projects, &mut ask, &BunInstaller);
        Self::report("scip-typescript", outcome, &ScipTools::install_command());
        let python = ScipTools::python_projects_needing_fetch(root);
        let needed = (!python.is_empty()).then(|| {
            let names: Vec<String> = python.iter().map(|p| format!("`{p}`")).collect();
            format!(
                "scip-python is not installed for {}, so Connor cannot index that Python code (it runs with the pinned Bun: no Node or Python needed).",
                names.join(", ")
            )
        });
        let outcome = tools.offer_pinned(
            &SCIP_PYTHON_BUN,
            needed.as_deref(),
            &mut ask,
            &HttpDownloader,
        );
        Self::report(
            "scip-python",
            outcome,
            "npm install -g @sourcegraph/scip-python",
        );
        let go = ScipTools::go_modules_needing_fetch(root);
        let needed = (!go.is_empty()).then(|| {
            let names: Vec<String> = go.iter().map(|m| format!("`{m}`")).collect();
            format!(
                "scip-go is not installed for {}, so Connor cannot index that Go code.",
                names.join(", ")
            )
        });
        let outcome = tools.offer_pinned(&SCIP_GO, needed.as_deref(), &mut ask, &HttpDownloader);
        Self::report(
            "scip-go",
            outcome,
            "go install github.com/sourcegraph/scip-go/cmd/scip-go@latest",
        );
        Ok(())
    }

    fn report(name: &str, outcome: Option<FetchOutcome>, by_hand: &str) {
        let mut err = std::io::stderr();
        match outcome {
            None => {}
            Some(FetchOutcome::Fetched(bin)) => {
                let _ = writeln!(err, "fetched {name}: {}", bin.display());
            }
            Some(FetchOutcome::Declined) => {
                let _ = writeln!(
                    err,
                    "not fetched; Connor will not ask again. Later: `connor check --fetch-tools`, or `{by_hand}`"
                );
            }
            Some(FetchOutcome::Failed(reason)) => {
                let _ = writeln!(err, "warning: cannot fetch {name}: {reason}");
            }
        }
    }
}
