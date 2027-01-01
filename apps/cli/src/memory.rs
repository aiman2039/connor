//! `connor memory add|list`: the repo's memory file (`MEMORY.md` at the repo root), one line
//! per thing the agent must keep. It is in the system prompt of every thread of the repo.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Subcommand;
use connor_backend::agent::MemoryHelpers;

use crate::RootHelpers;
use crate::chat::Out;

#[derive(Subcommand)]
pub(crate) enum MemoryCommands {
    /// Append one memory line to `MEMORY.md` at the repo root (the file is made when it is
    /// missing). Every agent thread of the repo gets it in its system prompt.
    Add {
        /// The memory, one line.
        #[arg(required = true)]
        text: Vec<String>,
        /// Repo root. Default: git top-level of the current directory.
        #[arg(long)]
        root: Option<PathBuf>,
    },
    /// Print the repo's memories.
    List {
        /// Repo root. Default: git top-level of the current directory.
        #[arg(long)]
        root: Option<PathBuf>,
    },
}

impl MemoryCommands {
    /// `--root`, whose settings the command reads.
    pub(crate) fn root(&self) -> Option<&Path> {
        match self {
            Self::Add { root, .. } | Self::List { root } => root.as_deref(),
        }
    }
}

pub(crate) struct MemoryCommand;

impl MemoryCommand {
    pub(crate) fn execute(command: &MemoryCommands) -> Result<ExitCode, String> {
        match command {
            MemoryCommands::Add { text, root } => {
                let root = RootHelpers::resolve(root.as_deref())?;
                let path = MemoryHelpers::add(&root, &text.join(" "))?;
                Out::line(&format!("added to {}", path.display()));
                Ok(ExitCode::SUCCESS)
            }
            MemoryCommands::List { root } => {
                let root = RootHelpers::resolve(root.as_deref())?;
                let text = MemoryHelpers::read(&root)?;
                Out::line(text.as_deref().unwrap_or("(no memories)").trim_end());
                Ok(ExitCode::SUCCESS)
            }
        }
    }
}
