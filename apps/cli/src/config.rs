//! `connor config show [--origin]`: the layered settings (see
//! `connor_backend::config::LayeredSettings`) and, with `--origin`, where each value
//! comes from and which values it hides.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Subcommand;
use connor_backend::config::LayeredSettings;
use connor_backend::llm::ProviderInstances;

use crate::RootHelpers;
use crate::chat::Out;

#[derive(Subcommand)]
pub(crate) enum ConfigCommands {
    /// Print each setting. Order, highest first: managed `~/.connor/settings.managed.jsonc`
    /// (locks its keys), `CONNOR_*` variables, `.connor/settings.local.jsonc`,
    /// `.connor.jsonc`, `~/.connor/settings.jsonc`, built-in defaults.
    Show {
        /// Also print each value's layer and file, and the values it hides with the reason.
        #[arg(long)]
        origin: bool,
        /// Repo root. Default: git top-level of the current directory.
        #[arg(long)]
        root: Option<PathBuf>,
    },
}

impl ConfigCommands {
    /// `--root`, whose settings the command reads.
    pub(crate) fn root(&self) -> Option<&Path> {
        match self {
            Self::Show { root, .. } => root.as_deref(),
        }
    }
}

pub(crate) struct ConfigCommand;

impl ConfigCommand {
    pub(crate) fn execute(command: &ConfigCommands) -> Result<ExitCode, String> {
        let ConfigCommands::Show { origin, root } = command;
        let root = RootHelpers::resolve(root.as_deref())?;
        let home = connor_backend::scope::UserHome::dir();
        let settings = LayeredSettings::load(home.as_deref(), &root)?;
        let report = settings.report(&|name| std::env::var(name).ok(), *origin);
        Out::line(report.trim_end());
        if *origin {
            Self::instance_base_urls();
        }
        Ok(ExitCode::SUCCESS)
    }

    /// The named API instances' base URLs from the providers file (never a repo file).
    fn instance_base_urls() {
        let file =
            ProviderInstances::file_path().map_or_else(String::new, |p| p.display().to_string());
        let lines = match ProviderInstances::load() {
            Ok(instances) => instances.base_url_report(&file, &|name| std::env::var(name).ok()),
            Err(err) => format!("providers file: {err}\n"),
        };
        if !lines.is_empty() {
            Out::line(&format!("\nAPI instances:\n{}", lines.trim_end()));
        }
    }

    /// Loads the settings of `root` (else the current repo) for this process. A managed,
    /// local or user file that does not parse stops the command.
    pub(crate) fn init(root: Option<&Path>) -> Result<(), String> {
        let root = RootHelpers::resolve(root)?;
        LayeredSettings::init_global(&root)
    }
}
