//! The pinned indexers and ACP adapters in `~/.connor/tools` (#633, #792): whether Connor
//! may fetch them, the questions `connor check` / `connor init` ask once in a terminal, and
//! `connor tools list|install|bundle`.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use connor_backend::config::LayeredSettings;
use connor_backend::scip::{
    BunInstaller, Bundled, CLAUDE_AGENT_ACP_BUN, CODEX_ACP_BUN, FetchOutcome, FetchPolicy,
    IndexLanguage, IndexSkip, PinnedFetch, RUST_ANALYZER, RustAnalyzer, SCIP_GO, SCIP_PYTHON_BUN,
    ScipTools, ToolPlace,
};
use connor_backend::tools::{HttpDownloader, PinnedTool, ToolStore};

use crate::RootHelpers;

/// The ACP adapters Connor pins for the `claude-cli` and `codex-cli` instances.
const ADAPTERS: [&dyn PinnedFetch; 2] = [&CLAUDE_AGENT_ACP_BUN, &CODEX_ACP_BUN];
/// The adapters in a release archive. `claude-agent-acp` is fetched on demand only: its
/// Claude Agent SDK is not under an open-source license, so Connor does not redistribute it.
const BUNDLED_ADAPTERS: [&dyn PinnedFetch; 1] = [&CODEX_ACP_BUN];

/// `connor tools`: the pinned indexers in `~/.connor/tools` (#798).
#[derive(clap::Subcommand)]
pub enum ToolsCommands {
    /// Each pinned indexer and ACP adapter: its version, whether this machine has a
    /// build, and where it is fetched (or "not fetched"). Changes nothing.
    List,
    /// Fetch pinned indexers or ACP adapters now (CI, offline use). Without a name: the
    /// indexers the repo's code needs and this machine does not have, as `connor doctor`
    /// finds them. With names: those, even when another copy is installed.
    Install {
        /// `rust`, `typescript`, `python`, `go` (indexers), `claude-agent-acp`,
        /// `codex-acp` (the ACP adapters of the Claude and Codex CLI instances).
        #[arg(value_parser = [
            "rust", "typescript", "python", "go", "claude-agent-acp", "codex-acp",
        ])]
        languages: Vec<String>,
        /// Repo root. Default: git top-level of the current directory, else the current
        /// directory.
        #[arg(long)]
        root: Option<PathBuf>,
    },
    /// Write every pinned indexer and the bundled ACP adapter (`codex-acp`) for a release
    /// target into a folder (the `tools/` of a release archive). Downloads are
    /// sha256-checked; the JavaScript tools are installed with this machine's Bun and run
    /// with the target's.
    Bundle {
        /// A release target: `aarch64-apple-darwin`, `x86_64-apple-darwin`,
        /// `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`
        /// (or `macos-aarch64`, …).
        #[arg(long)]
        target: String,
        /// The folder to write (`<out>/<tool>/<version>/…`).
        #[arg(long)]
        out: PathBuf,
    },
}

impl ToolsCommands {
    /// `--root`, whose settings the command reads.
    pub(crate) fn root(&self) -> Option<&Path> {
        match self {
            Self::Install { root, .. } => root.as_deref(),
            Self::List | Self::Bundle { .. } => None,
        }
    }
}

pub struct ToolsCommand;

impl ToolsCommand {
    pub fn execute(command: &ToolsCommands) -> Result<std::process::ExitCode, String> {
        let tools = ScipTools::global().ok_or("HOME is not set: no tools folder")?;
        match command {
            ToolsCommands::List => {
                let mut out = std::io::stdout();
                let indexers = IndexLanguage::ALL
                    .into_iter()
                    .map(|language| (language.name(), language.pinned()));
                let adapters = ADAPTERS.into_iter().map(|tool| ("adapter", tool));
                for (kind, tool) in indexers.chain(adapters) {
                    let bundled = Bundled::store().and_then(|store| tool.installed(store));
                    let fetched = tool.installed(&tools.store());
                    let state = match (bundled, fetched, tool.available()) {
                        (Some(path), _, _) => format!("{} (bundled)", path.display()),
                        (None, Some(path), _) => path.display().to_string(),
                        (None, None, true) => "not fetched".to_string(),
                        (None, None, false) => "no build for this machine".to_string(),
                    };
                    let _ = writeln!(
                        out,
                        "{kind:<11}{:<16} {:<11} {state}",
                        tool.name(),
                        tool.version()
                    );
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            ToolsCommands::Install { languages, root } => {
                let wanted: Vec<&dyn PinnedFetch> = if languages.is_empty() {
                    let root = RootHelpers::resolve(root.as_deref())?;
                    Self::needed(&root)
                        .into_iter()
                        .map(IndexLanguage::pinned)
                        .collect()
                } else {
                    languages
                        .iter()
                        .filter_map(|name| Self::named(name))
                        .collect()
                };
                Self::install(tools, &wanted)
            }
            ToolsCommands::Bundle { target, out } => Self::bundle(tools, target, out),
        }
    }

    /// The pinned indexer of a language, or the ACP adapter of that name.
    fn named(name: &str) -> Option<&'static dyn PinnedFetch> {
        IndexLanguage::parse(name)
            .map(IndexLanguage::pinned)
            .or_else(|| ADAPTERS.into_iter().find(|tool| tool.name() == name))
    }

    /// Every pinned indexer and bundled adapter that has a build for `target`, into `out`.
    fn bundle(
        tools: &ScipTools,
        target: &str,
        out: &Path,
    ) -> Result<std::process::ExitCode, String> {
        let target = PinnedTool::target_of(target)
            .ok_or_else(|| format!("unknown release target `{target}`"))?;
        std::fs::create_dir_all(out)
            .map_err(|err| format!("cannot create {}: {err}", out.display()))?;
        let store = ToolStore::new(out.to_path_buf());
        let host = tools.store();
        let place = ToolPlace {
            store: &store,
            target,
            host: &host,
        };
        let mut stdout = std::io::stdout();
        let indexers = IndexLanguage::ALL.into_iter().map(IndexLanguage::pinned);
        for tool in indexers.chain(BUNDLED_ADAPTERS) {
            if !tool.available_for(target) {
                let _ = writeln!(
                    stdout,
                    "skip  {} {}: no upstream build for {target}",
                    tool.name(),
                    tool.version()
                );
                continue;
            }
            let program = tool
                .fetch_for(&place, &HttpDownloader)
                .map_err(|err| format!("{}: {err}", tool.name()))?;
            let _ = writeln!(
                stdout,
                "ok    {} {}: {}",
                tool.name(),
                tool.version(),
                program.display()
            );
        }
        Ok(std::process::ExitCode::SUCCESS)
    }

    /// The languages whose indexer the code of `root` needs and that Connor can fetch:
    /// missing (not skipped), and for Go only when `go` is there to run scip-go.
    fn needed(root: &Path) -> Vec<IndexLanguage> {
        let mut out: Vec<IndexLanguage> = ScipTools::needs(root)
            .into_iter()
            .filter(|need| need.program.is_none() && need.fix.fetchable && !need.fix.skipped)
            .map(|need| need.language)
            .filter(|language| *language != IndexLanguage::Go || which::which("go").is_ok())
            .collect();
        out.sort();
        out.dedup();
        out
    }

    fn install(
        tools: &ScipTools,
        wanted: &[&dyn PinnedFetch],
    ) -> Result<std::process::ExitCode, String> {
        let mut out = std::io::stdout();
        if wanted.is_empty() {
            let _ = writeln!(
                out,
                "nothing to fetch: every indexer this repo needs is installed"
            );
            return Ok(std::process::ExitCode::SUCCESS);
        }
        let mut failed = false;
        for tool in wanted {
            match tools.fetch_now(*tool, &HttpDownloader) {
                Ok(path) => {
                    let _ = writeln!(
                        out,
                        "ok    {} {}: {}",
                        tool.name(),
                        tool.version(),
                        path.display()
                    );
                }
                Err(reason) => {
                    failed = true;
                    let _ = writeln!(std::io::stderr(), "error: {}: {reason}", tool.name());
                }
            }
        }
        Ok(if failed {
            std::process::ExitCode::FAILURE
        } else {
            std::process::ExitCode::SUCCESS
        })
    }
}

pub struct ToolsGate;

impl ToolsGate {
    /// Sets the tools of this process: `--fetch-tools` fetches without asking; else the
    /// user-level `tools.fetch` setting (`ask`, `on`, `off`). No `HOME`: no tools folder.
    pub fn configure(fetch_flag: bool, skip_flags: &[String]) {
        Self::configure_skip(skip_flags);
        let Some(home) = connor_backend::scope::UserHome::dir() else {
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
